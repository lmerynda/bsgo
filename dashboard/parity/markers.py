"""Record spectris_vision and factions calls (test_spectris_vision, test_factions, test_spectris_farm,
test_npc_fight, test_auto_scan_ui and every fixture frame at least 1280 wide) for
tests/markers_parity.rs. hostile_markers always gets a diagnostics dict, recorded with its result.

Run from the repo root with the dashboard's Python environment:
    python dashboard/parity/markers.py
"""
import io
import unittest

from recorder import REPO, Recorder, plain

from bsgo_offline import spectris_vision as vision

OUT = REPO / "dashboard" / "tests" / "goldens" / "markers.json"
recorder = Recorder()
for name in ("colour_markers", "all_labels"):
    recorder.wrap_call(vision, name, "vision")
hostile = vision.hostile_markers


def recorded_hostile(image, scale, font=None, colour="yellow", *, diagnostics=None):
    counts = {} if diagnostics is None else diagnostics
    recorder.depth += 1
    try:
        result = hostile(image, scale, font, colour, diagnostics=counts)
    finally:
        recorder.depth -= 1
    if recorder.depth == 0:
        recorder.calls.append({"kind": "vision", "method": "hostile_markers", "instance": -1,
                               "image": recorder.image(image), "args": [scale], "kwargs": {"colour": colour},
                               "result": plain(result), "diagnostics": dict(counts)})
    return result


vision.hostile_markers = recorded_hostile
from bsgo_offline import factions  # noqa: E402  binds the recorded colour_markers

recorder.wrap_call(factions, "enemy_markers", "factions")

for pattern in ("test_spectris_vision.py", "test_factions.py", "test_spectris_farm.py", "test_npc_fight.py",
                "test_auto_scan_ui.py"):
    suite = unittest.TestLoader().discover(str(REPO / "tools" / "offline-bot" / "tests"), pattern=pattern)
    result = unittest.TextTestRunner(stream=io.StringIO()).run(suite)
    print(f"{pattern}: run {result.testsRun}, failures {len(result.failures)}, errors {len(result.errors)}")
assert all(call["kwargs"].get("font") is None for call in recorder.calls if "kwargs" in call), "a custom font"

from PIL import Image  # noqa: E402

for size, rows in sorted(recorder.frames.items()):
    if size[0] < 1280:
        continue
    for name, _ in rows:
        with Image.open(REPO / name) as opened:
            image = opened.convert("RGB")
        scale = image.height / 1665
        for colour in ("yellow", "blue"):
            vision.hostile_markers(image, scale, colour=colour)
        for colour in ("yellow", "blue", "red"):
            vision.colour_markers(image, scale, colour)
            vision.all_labels(image, scale, colour)
        factions.enemy_markers(image, scale)
recorder.write(OUT)
