"""Record hud_scale and selected_scan_vision calls (test_hud_scale, test_selected_scan_vision, and
every fixture frame) for tests/scale_marker_parity.rs. read_selected_marker keeps state between
calls (_PHASE): its explicit updates by tests are recorded as calls too.

Run from the repo root with the dashboard's Python environment:
    python dashboard/parity/scale_marker.py
"""
import io
import unittest

from recorder import REPO, Recorder, plain

from bsgo_offline import hud_scale, selected_scan_vision

OUT = REPO / "dashboard" / "tests" / "goldens" / "scale_marker.json"
recorder = Recorder()
for name in ("detect_scale", "read_speed", "bar_fill", "inside_bar"):
    recorder.wrap_call(hud_scale, name, "hud_scale")
recorder.wrap_call(hud_scale.ScaledFont, "text", "font", method=True)
recorder.wrap_call(hud_scale.ScaledCardReader, "read", "card", method=True)
recorder.wrap_call(hud_scale.ScaledHudReader, "read", "scaled", method=True)
recorder.wrap_call(hud_scale.ScaledHudReader, "target", "scaled", method=True)
recorder.wrap_call(hud_scale.HudScaleTracker, "update", "tracker", method=True)
for name in ("locate_selected_marker", "read_selected_marker", "classify_selected_marker", "read_label_distance"):
    recorder.wrap_call(selected_scan_vision, name, "marker")


class Phase(dict):
    """_PHASE, recording updates made from outside read_selected_marker."""
    def update(self, *args, **kwargs):
        super().update(*args, **kwargs)
        if recorder.depth == 0:
            recorder.calls.append({"kind": "phase", "method": "update", "instance": -1, "image": None,
                                   "args": [], "kwargs": plain(dict(self)), "result": None})


selected_scan_vision._PHASE = Phase(selected_scan_vision._PHASE)

for pattern in ("test_hud_scale.py", "test_selected_scan_vision.py"):
    suite = unittest.TestLoader().discover(str(REPO / "tools" / "offline-bot" / "tests"), pattern=pattern)
    result = unittest.TextTestRunner(stream=io.StringIO()).run(suite)
    print(f"{pattern}: run {result.testsRun}, failures {len(result.failures)}, errors {len(result.errors)}")

from PIL import Image  # noqa: E402

reader = hud_scale.ScaledHudReader()
selected_scan_vision._PHASE.update(last=1., size=None, box=None, missed=0)
for size, rows in sorted(recorder.frames.items()):
    if size[0] < 1000:
        continue
    for index, (name, _) in enumerate(rows):
        with Image.open(REPO / name) as opened:
            image = opened.convert("RGB")
        scale, _ = hud_scale.detect_scale(image)
        if size != (2560, 1440) and scale is not None:
            reader.read(image, scale)
            selected_scan_vision.read_selected_marker(image, selected_asteroid_verified=True, hud_scale=scale)
        elif size == (2560, 1440):
            selected_scan_vision.read_selected_marker(image, selected_asteroid_verified=True)
            if index % 4 == 0:
                reader.read(image, 1.)
recorder.write(OUT)
