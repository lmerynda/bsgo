"""Record every HudReader / LargeHudReader call the Python tests and the fixture frames make,
for tests/hud_reader_parity.rs.

The readers only look at fixed boxes of a 2560 x 1440 frame, so each call is stored as the
crops of those boxes (deduplicated by content) and the result. Rust pastes the crops onto a
black frame and must return the same result. Wall-clock fields are left out.

Run from the repo root with the dashboard's Python environment:
    python dashboard/parity/hud_reader.py
"""
import base64
import hashlib
import importlib._bootstrap_external as external
import io
import json
import sys
import time
import unittest
from pathlib import Path

from PIL import Image

REPO = Path(__file__).resolve().parents[2]
OUT = REPO / "dashboard" / "tests" / "goldens" / "hud_reader.json"
HUD = REPO / "tools" / "hud-reader"
sys.path.insert(0, str(HUD))
sys.path.insert(0, str(REPO / "tools" / "offline-bot"))

known_frames = {}  # sha256 of RGB bytes -> repo-relative fixture path
TIME_FIELDS = ("utc", "recognition_ms", "frame_age_ms", "captured_at")
crops, calls, seen = {}, [], set()
depth = [0]


def crop_ids(image, boxes):
    ids = []
    for box in boxes:
        part = image.crop(box).convert("RGB")
        buffer = io.BytesIO()
        part.save(buffer, "PNG", optimize=True)
        key = hashlib.sha256(json.dumps(box).encode() + part.tobytes()).hexdigest()[:16]
        crops.setdefault(key, list(box) + [base64.b64encode(buffer.getvalue()).decode()])
        ids.append(key)
    return ids


def plain(value):
    if isinstance(value, dict):
        return {k: plain(v) for k, v in value.items() if k not in TIME_FIELDS}
    if isinstance(value, (list, tuple)):
        return [plain(v) for v in value]
    return value


def record(kind, method, boxes_of):
    def wrap(original):
        def call(self, image, *args, **kwargs):
            depth[0] += 1
            try:
                result = original(self, image, *args, **kwargs)
            finally:
                depth[0] -= 1
            if depth[0]:
                return result
            row = {"kind": kind, "method": method, "size": list(image.size)}
            if kind == "hud":
                row["profile"], row["speed_raster"] = self.profile, getattr(self, "speed_raster", "native")
                if self._large is None:  # tests may move a box (test_speed_box4k)
                    row["boxes"] = [list(self.distance_box), list(self.speed_box), list(self.title_box)]
            if method == "read" and args and args[0] is not None:
                row["captured_age"] = round(time.time() - args[0], 3)
            if method == "speed" and kind == "large":
                row["options"] = {"minimum_brightness": kwargs.get("minimum_brightness", 160),
                                  "raster_error": kwargs.get("raster_error", .02),
                                  "ship_variants": bool(kwargs.get("one_variants") or kwargs.get("digit_variants"))}
            if method == "current_hp":
                row["maximum_hp"] = args[0]
            frame = known_frames.get(hashlib.sha256(image.convert("RGB").tobytes()).hexdigest())
            if frame:
                row["frame"] = frame
            elif image.size == (2560, 1440):
                row["crops"] = crop_ids(image, boxes_of(self))
            elif image.width * image.height <= 250000:  # a small test image travels whole
                row["crops"] = crop_ids(image, [(0, 0, *image.size)])
            row["result"] = plain(result)
            key = json.dumps(row, sort_keys=True)
            if key not in seen:
                seen.add(key)
                calls.append(row)
            return result
        return call
    return wrap


def hud_boxes(reader):
    if reader._large is not None:
        return large_boxes(reader._large)
    return [reader.distance_box, reader.speed_box, reader.title_box, (797, 76, 945, 90), (726, 70, 789, 138)]


def large_boxes(reader):
    l, t, r, b = reader.data["speed_text_box"]
    return [tuple(reader.data[name]) for name in ("distance_box", "title_box", "hp_box", "hull_box", "portrait_box")] + [
        (l - 1, t - 1, r + 1, b + 1)]


def patch(module):
    name = Path(getattr(module, "__file__", "") or "").name
    if name == "hud_reader.py" and not getattr(module.HudReader, "_recorded", False):
        for method in ("read", "distance", "speed", "maximum_hp"):
            setattr(module.HudReader, method, record("hud", method, hud_boxes)(getattr(module.HudReader, method)))
        module.HudReader._recorded = True
    if name == "large_hud_reader.py" and not getattr(module.LargeHudReader, "_recorded", False):
        for method in ("read", "distance", "speed", "maximum_hp", "current_hp", "hull"):
            setattr(module.LargeHudReader, method, record("large", method, large_boxes)(getattr(module.LargeHudReader, method)))
        module.LargeHudReader._recorded = True


original_exec = external.SourceFileLoader.exec_module


def exec_module(self, module):
    original_exec(self, module)
    patch(module)


external.SourceFileLoader.exec_module = exec_module

import hud_reader  # noqa: E402  (loaded after the hook so it is recorded)
import large_hud_reader  # noqa: E402,F401

# Every fixture frame under every profile.
index = json.loads((REPO / "tools" / "test-fixtures" / "index.json").read_text())
frames = sorted(name for name, row in index["images"].items() if tuple(row["size"]) == (2560, 1440))
for name in frames:
    with Image.open(REPO / name) as image:
        if name.endswith(".png"):  # JPEG decoding is Python's; those frames travel as crops
            known_frames[hashlib.sha256(image.convert("RGB").tobytes()).hexdigest()] = name
readers = [hud_reader.HudReader(p) for p in ("original", "restart-20261001", "largehud-20261003")]
for name in frames:
    with Image.open(REPO / name) as image:
        image = image.convert("RGB")
        for reader in readers:
            reader.read(image)

# The Python tests' own calls, synthetic variants included.
suites = [unittest.TestLoader().discover(str(HUD), pattern="test_*.py", top_level_dir=str(HUD))]
for pattern in ("test_large_hud.py", "test_recognition.py"):
    suites.append(unittest.TestLoader().discover(str(REPO / "tools" / "offline-bot" / "tests"), pattern=pattern))
result = unittest.TextTestRunner(stream=io.StringIO()).run(unittest.TestSuite(suites))
print(f"tests run {result.testsRun}, failures {len(result.failures)}, errors {len(result.errors)}")

# The large-HUD tests sweep thousands of synthetic variants; an even sample of each method
# keeps the goldens near 1 MB. Every call on an unmodified fixture frame is kept.
LIMIT = 160
kept = []
for kind, method in dict.fromkeys((row["kind"], row["method"]) for row in calls):
    group = [row for row in calls if (row["kind"], row["method"]) == (kind, method) and "frame" not in row]
    kept += [row for row in calls if (row["kind"], row["method"]) == (kind, method) and "frame" in row]
    kept += group[::max(1, len(group) // LIMIT)]
for kind, out in (("hud", OUT), ("large", OUT.with_name("large_hud_reader.json"))):
    rows = [row for row in kept if row["kind"] == kind]
    used = {key for row in rows for key in row.get("crops", ())}
    out.write_text(json.dumps({"crops": {k: v for k, v in crops.items() if k in used}, "calls": rows},
                              separators=(",", ":")), encoding="utf-8")
    print(f"{out.name}: {len(rows)} of {sum(r['kind'] == kind for r in calls)} calls, {len(used)} crops, "
          f"{out.stat().st_size // 1024} KB")
