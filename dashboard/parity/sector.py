"""Record sector.read_sector and sector.glyphs (test_sector, the tests that read the sector, and
every fixture frame at least 640 wide) for tests/sector_parity.rs. A glyph raster is kept as
its rows of 1s and 0s.

Run from the repo root with the dashboard's Python environment:
    python dashboard/parity/sector.py
"""
import io
import unittest

from recorder import REPO, Recorder

from bsgo_offline import sector

OUT = REPO / "dashboard" / "tests" / "goldens" / "sector.json"
recorder = Recorder()
recorder.wrap_call(sector, "read_sector", "sector")
recorder.wrap_call(sector, "glyphs", "sector")

for pattern in ("test_sector.py", "test_travel.py", "test_ship_change.py"):
    suite = unittest.TestLoader().discover(str(REPO / "tools" / "offline-bot" / "tests"), pattern=pattern)
    result = unittest.TextTestRunner(stream=io.StringIO()).run(suite)
    print(f"{pattern}: run {result.testsRun}, failures {len(result.failures)}, errors {len(result.errors)}")
assert all(not call["kwargs"] and len(call["args"]) == 0 for call in recorder.calls), "a custom font"

from PIL import Image  # noqa: E402

for size, rows in sorted(recorder.frames.items()):
    if size[0] < 640:
        continue
    for name, _ in rows:
        with Image.open(REPO / name) as opened:
            image = opened.convert("RGB")
        sector.read_sector(image)
        sector.glyphs(image)
for call in recorder.calls:
    if call["method"] == "glyphs":
        call["result"] = [[gap, ["".join("1" if v else "0" for v in row) for row in raster]] for gap, raster in call["result"]]
recorder.write(OUT)
