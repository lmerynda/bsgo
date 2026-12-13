"""Record calls into the Python vision code with their input images, for Rust replay tests.

An image is stored as a fixture path when it is a restored fixture frame, as a fixture path
plus the changed rectangle when a test drew on one, or else as a whole PNG (test canvases
are mostly black and compress to a few KB). Calls keep their instance, so stateful readers
replay in order.
"""
import base64
from collections.abc import Mapping
import hashlib
import io
import json
import sys
from pathlib import Path

import numpy as np
from PIL import Image

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "offline-bot"))
sys.path.insert(0, str(REPO / "tools" / "offline-bot" / "tests"))
sys.path.insert(0, str(REPO / "tools" / "hud-reader"))
TIME_FIELDS = {"utc", "recognition_ms", "frame_age_ms", "captured_at", "stage_age_real_seconds"}


def png(image):
    buffer = io.BytesIO()
    image.save(buffer, "PNG", optimize=True)
    return base64.b64encode(buffer.getvalue()).decode()


def plain(value):
    if isinstance(value, Mapping):
        return {str(k): plain(v) for k, v in value.items() if k not in TIME_FIELDS}
    if isinstance(value, (list, tuple, set, frozenset)):
        return [plain(v) for v in value]
    if isinstance(value, np.generic):
        return value.item()
    if isinstance(value, bytes):
        return base64.b64encode(value).decode()
    if hasattr(value, "__dataclass_fields__"):
        return {name: plain(getattr(value, name)) for name in value.__dataclass_fields__}
    if isinstance(value, np.ndarray):
        return value.tolist()
    if value is None or isinstance(value, (str, int, float, bool)):
        return value
    return f"<{type(value).__name__}>"


class Recorder:
    def __init__(self, frame_sizes=None):
        index = json.loads((REPO / "tools" / "test-fixtures" / "index.json").read_text())
        self.frames = {}   # size -> [(name, rgb array)]
        self.known = {}    # sha -> name
        for name, row in sorted(index["images"].items()):
            if not name.endswith(".png") or (frame_sizes and tuple(row["size"]) not in frame_sizes):
                continue
            with Image.open(REPO / name) as image:
                array = np.asarray(image.convert("RGB"))
            self.known[hashlib.sha256(array.tobytes()).hexdigest()] = name
            self.frames.setdefault(tuple(row["size"]), []).append((name, array))
        self.images, self.calls, self.instances = {}, [], {}
        self.depth = 0

    def fixture_names(self, size=None):
        return [name for s, rows in self.frames.items() if size in (None, s) for name, _ in rows]

    def image(self, image):
        """A key into self.images for `image` (stored once)."""
        rgb = image.convert("RGB")
        array = np.asarray(rgb)
        digest = hashlib.sha256(array.tobytes()).hexdigest()
        key = digest[:16]
        if key in self.images:
            return key
        if digest in self.known:
            self.images[key] = {"frame": self.known[digest]}
            return key
        best = None
        for name, base in self.frames.get(rgb.size, ()):
            differ = np.argwhere((base != array).any(2))
            if len(differ) and len(differ) < 200000:
                (y0, x0), (y1, x1) = differ.min(0), differ.max(0) + 1
                area = (x1 - x0) * (y1 - y0)
                if best is None or area < best[0]:
                    best = (area, name, (int(x0), int(y0), int(x1), int(y1)))
        if best is not None and best[0] < 400000:
            _, name, box = best
            self.images[key] = {"frame": name, "patch": [*box, png(rgb.crop(box))]}
        else:
            self.images[key] = {"size": list(rgb.size), "png": png(rgb)}
        return key

    def instance(self, obj, kind):
        if id(obj) not in self.instances:
            self.instances[id(obj)] = (len(self.instances), obj)
        return self.instances[id(obj)][0]

    def wrap(self, cls, method, kind, encode=lambda *a, **k: {}):
        """Record outermost calls of cls.method(image, ...) as {kind, method, instance, image, args, result}."""
        original = getattr(cls, method)
        recorder = self

        def call(obj, image, *args, **kwargs):
            recorder.depth += 1
            try:
                result = original(obj, image, *args, **kwargs)
            finally:
                recorder.depth -= 1
            if recorder.depth == 0:
                recorder.calls.append({"kind": kind, "method": method, "instance": recorder.instance(obj, kind),
                                       "image": recorder.image(image) if image is not None else None,
                                       "args": plain(encode(*args, **kwargs)), "result": plain(result)})
            return result
        setattr(cls, method, call)

    def write(self, path, **extra):
        used = {call["image"] for call in self.calls}
        data = {"images": {k: v for k, v in self.images.items() if k in used}, "calls": self.calls, **extra}
        Path(path).write_text(json.dumps(data, separators=(",", ":")), encoding="utf-8")
        print(f"{Path(path).name}: {len(self.calls)} calls, {len(data['images'])} images, {Path(path).stat().st_size // 1024} KB")

    def wrap_function(self, module, name, kind):
        """Record outermost calls of module.name(image, *args) as {kind, method, image, args, result}."""
        original = getattr(module, name)
        recorder = self

        def call(image, *args, **kwargs):
            recorder.depth += 1
            try:
                result = original(image, *args, **kwargs)
            finally:
                recorder.depth -= 1
            if recorder.depth == 0:
                recorder.calls.append({"kind": kind, "method": name, "instance": -1,
                                       "image": recorder.image(image) if image is not None else None,
                                       "args": plain(list(args) + [kwargs[k] for k in sorted(kwargs)]),
                                       "result": plain(result)})
            return result
        setattr(module, name, call)

    def wrap_call(self, owner, name, kind, method=False):
        """Record outermost calls of owner.name([self,] image, *args, **kwargs) with args and kwargs apart."""
        original = getattr(owner, name)
        recorder = self

        def call(*args, **kwargs):
            recorder.depth += 1
            try:
                result = original(*args, **kwargs)
            finally:
                recorder.depth -= 1
            if recorder.depth == 0:
                obj, rest = (args[0], args[1:]) if method else (None, args)
                image, rest = rest[0], rest[1:]
                recorder.calls.append({"kind": kind, "method": name,
                                       "instance": recorder.instance(obj, kind) if method else -1,
                                       "image": recorder.image(image) if image is not None else None,
                                       "args": plain(list(rest)), "kwargs": plain(kwargs), "result": plain(result)})
            return result
        setattr(owner, name, call)
