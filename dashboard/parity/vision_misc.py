"""Record dialogs, squad_targets and galaxy_map image calls (their Python tests plus every fixture
frame) for tests/vision_misc_parity.rs.

Run from the repo root with the dashboard's Python environment:
    python dashboard/parity/vision_misc.py
"""
import io
import unittest

from recorder import REPO, Recorder

from bsgo_offline import dialogs, galaxy_map, squad_targets

OUT = REPO / "dashboard" / "tests" / "goldens" / "vision_misc.json"
recorder = Recorder()
for name in ("dialog_shown", "connection_lost"):
    recorder.wrap_function(dialogs, name, "dialogs")
for name in ("read_squad_targets",):
    recorder.wrap_function(squad_targets, name, "squad_targets")
for name in ("card_shown", "jump_rows", "beacon_point", "colonial", "map_area", "sector_point", "red_share", "map_shown"):
    recorder.wrap_function(galaxy_map, name, "galaxy_map")

for pattern in ("test_dialogs.py", "test_squad_targets.py", "test_galaxy_map.py"):
    suite = unittest.TestLoader().discover(str(REPO / "tools" / "offline-bot" / "tests"), pattern=pattern)
    result = unittest.TextTestRunner(stream=io.StringIO()).run(suite)
    print(f"{pattern}: run {result.testsRun}, failures {len(result.failures)}, errors {len(result.errors)}")

from PIL import Image  # noqa: E402

for size, rows in sorted(recorder.frames.items()):
    for index, (name, _) in enumerate(rows):
        with Image.open(REPO / name) as opened:
            image = opened.convert("RGB")
        hud = image.height / 1440
        dialogs.dialog_shown(image)
        dialogs.dialog_shown(image, hud)
        dialogs.connection_lost(image)
        squad_targets.read_squad_targets(image)
        if size != squad_targets.NATIVE_SIZE:
            squad_targets.read_squad_targets(image, round(hud, 4))
        galaxy_map.map_shown(image)
        if galaxy_map.map_area(image) is not None:
            for sector in list(galaxy_map.SECTORS)[index % 5::5]:  # a fifth of the sectors per frame, rotating
                galaxy_map.colonial(image, sector)
                point = galaxy_map.sector_point(image, sector)
                galaxy_map.card_shown(image, point, image.height / 1665)
                galaxy_map.jump_rows(image, point, image.height / 1665)
recorder.write(OUT)
