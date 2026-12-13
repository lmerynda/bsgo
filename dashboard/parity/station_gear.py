"""Dump station's and gear's image readers on every station and gear fixture frame for tests/station_gear_parity.rs.

Per frame: the HUD factor's places, docked / dock_offered / command_offered / hangar_open, the
learnt-crop scores (ship names, shop words, dialog titles), every slot's and row's bright share,
the slot icons' bytes (sha256), the friendly name labels and the icon matches the carried-item fill uses. Frames are also
read shrunk to 1920 x 1080, where the HUD factor changes every place.
    PYTHONPATH=tools/offline-bot python dashboard/parity/station_gear.py
"""
import hashlib
import json
from pathlib import Path

import numpy as np
from PIL import Image

import importlib.util
_spec = importlib.util.spec_from_file_location(
    "fixture_data", Path(__file__).resolve().parents[2] / "tools" / "test-fixtures" / "restore.py")
_restore = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_restore)
_restore.ensure()

from bsgo_offline import gear, station  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = ROOT / "tools" / "offline-bot" / "tests" / "fixtures"
OUT = Path(__file__).resolve().parents[1] / "tests" / "goldens" / "station_gear.json"


def read(image):
    row = {
        "docked": station.docked(image), "dock_offered": station.dock_offered(image),
        "command_offered": station.command_offered(image), "hangar_open": station.hangar_open(image),
        "names": {ship: station.name_score(image, ship) for ship in ("Hel", "Jormung", "Nidhogg", "Surtur")},
        "name_bright": float((station.name_crop(image) > 180).mean()),
        "shop_open": gear.shop_open(image), "dialog": gear.dialog(image),
        "words": {name: gear._score(image, box, name) for name, box in gear.SHOP_WORDS.items()},
        "titles": {name: gear._score(image, gear.TITLE_BOX, name) for name in ("install", "uninstall")},
        "slots": {ship: {slot: gear._bright(image, gear.slot_point(image, ship, slot), gear.SLOT_LABEL)
                         for slot in gear.SLOTS[ship]} for ship in gear.SLOTS},
        "rows": [gear._bright(image, gear.row_point(image, row), gear.ROW_NAME) for row in range(5)],
        "icons": {ship: hashlib.sha256(gear.slot_icon(image, ship, "W4").tobytes()).hexdigest() for ship in gear.SLOTS},
        "rails": [station.red_share(station.crop(image, rail, "CENTRE")) for rail in station.RAILS],
        "bar": station.red_share(station.crop(image, station.BAR, "BOTTOM")),
        "friendly": {str(scale): [list(p) for p in station.friendly_names(image, scale)] for scale in (.865, 1.)},
        "points": [station.point(image, place, anchor) for place, anchor in
                   ((station.UNDOCK, "TOP"), (station.DOCK, "TOP"), (station.HANGAR, "BOTTOM"), (station.COMMAND, "CENTRE"),
                    (station.OK, "CENTRE"), (gear.CONFIRM, "CENTRE"), (gear.ITEM_SHOP, "BOTTOM"))]
                  + [station.point(image, slot, "CENTRE") for slot in station.SLOTS]
                  + [gear.row_point(image, row) for row in range(5)],
    }
    return row


def frames():
    for folder in ("station", "gear"):
        for path in sorted((FIXTURES / folder).glob("*.png")):
            with Image.open(path) as opened:
                yield f"{folder}/{path.stem}", opened.convert("RGB")


rows, matches = [], []
for name, image in frames():
    rows.append({"frame": name, "size": list(image.size), **read(image)})
    if image.size != (1920, 1080):
        small = image.resize((1920, 1080))
        rows.append({"frame": name, "size": [1920, 1080], **read(small)})

# The carried-item matches: each Nidhogg slot's icon against each hold row of the Cannons and launchers lists.
with Image.open(FIXTURES / "gear" / "nidhogg-fitted.png") as opened:
    fitted = opened.convert("RGB")
for listing in ("cannons-blitzer-crippler", "launchers-hounder", "hold-weapons"):
    with Image.open(FIXTURES / "gear" / f"{listing}.png") as opened:
        hold = opened.convert("RGB")
    for slot in gear.SLOTS["Nidhogg"]:
        icon = gear.slot_icon(fitted, "Nidhogg", slot)
        matches.append({"list": listing, "slot": slot, "scores": [gear.icon_score(hold, row, icon) for row in range(3)]})

synthetic = Image.new("RGB", (2560, 1440))
OUT.write_text(json.dumps({"frames": rows, "matches": matches, "slots": [list(p) for p in station.SLOTS],
                           "blank_dock_offered": station.dock_offered(synthetic)}, indent=1) + "\n", encoding="utf-8")
print(OUT, len(rows), len(matches), OUT.stat().st_size)
