"""Record visible_scan_vision calls (test_visible_scan, test_hud_scale, and every 16:9 fixture
frame at least 2560 wide) for tests/visible_scan_parity.rs. Calls with a `choose` callback are
left out: it picks at random.

Run from the repo root with the dashboard's Python environment:
    python dashboard/parity/visible_scan.py
"""
import base64
import hashlib
import io
import unittest

from recorder import REPO, Recorder

from bsgo_offline import visible_scan_vision as vision

OUT = REPO / "dashboard" / "tests" / "goldens" / "visible_scan.json"
recorder = Recorder()
for name in ("visible_rock_candidates", "scanned_rocks", "dense_heading", "turn_point", "pitch_point",
             "view_brightness", "card_brightness", "darkest_turn_point", "view_fingerprint"):
    recorder.wrap_call(vision, name, "vision")
same_view = vision.same_view
fingerprints = {}  # sha256 -> base64 bytes: same_view arguments are stored once


def fingerprint_key(value):
    if not isinstance(value, bytes):
        return None
    key = hashlib.sha256(value).hexdigest()[:16]
    fingerprints[key] = base64.b64encode(value).decode()
    return key


def recorded_same_view(first, current):
    result = same_view(first, current)
    if recorder.depth == 0:
        recorder.calls.append({"kind": "vision", "method": "same_view", "instance": -1, "image": None,
                               "args": [fingerprint_key(first), fingerprint_key(current)],
                               "kwargs": {}, "result": result})
    return result


vision.same_view = recorded_same_view

for pattern in ("test_visible_scan.py", "test_hud_scale.py"):
    suite = unittest.TestLoader().discover(str(REPO / "tools" / "offline-bot" / "tests"), pattern=pattern)
    result = unittest.TextTestRunner(stream=io.StringIO()).run(suite)
    print(f"{pattern}: run {result.testsRun}, failures {len(result.failures)}, errors {len(result.errors)}")
recorder.calls = [call for call in recorder.calls if "choose" not in call["kwargs"] or call["kwargs"]["choose"] is None]

from PIL import Image  # noqa: E402

for size, rows in sorted(recorder.frames.items()):
    if size[0] < 2560 or size[0] * 9 != size[1] * 16:
        continue
    for index, (name, _) in enumerate(rows):
        with Image.open(REPO / name) as opened:
            image = opened.convert("RGB")
        vision.visible_rock_candidates(image)
        vision.scanned_rocks(image)
        vision.view_brightness(image)
        vision.card_brightness(image)
        vision.view_fingerprint(image)
        if index % 4 == 0:
            vision.dense_heading(image)
            vision.dense_heading(image, straight=True)
            vision.turn_point(image)
            vision.pitch_point(image, up=index % 8 == 0)
            vision.darkest_turn_point(image)
for call in recorder.calls:  # a fingerprint result as its digest
    if call["method"] == "view_fingerprint" and call["result"] is not None:
        call["result"] = hashlib.sha256(base64.b64decode(call["result"])).hexdigest()
recorder.write(OUT, fingerprints=fingerprints)
