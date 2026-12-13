"""Dump weapon_slots, ammo_plates and ammo_restock readers on the fixture frames for
tests/ammo_slots_parity.rs.

Run with the dashboard's Python environment from the repo root:
    PYTHONPATH=tools/offline-bot python dashboard/parity/ammo_slots.py
"""
import json
from pathlib import Path

from PIL import Image

import fixture_data  # noqa: F401  restores packed test images first (tools/offline-bot/tests on sys.path)
from bsgo_offline.ammo_plates import read_ammo
from bsgo_offline.ammo_restock import buy_ready, panel_open
from bsgo_offline.weapon_slots import slot_states

ROOT = Path(__file__).resolve().parents[2]
OUT = Path(__file__).resolve().parents[1] / "tests" / "goldens" / "ammo_slots.json"
FRAMES = sorted([p for p in (ROOT / "tools/offline-bot/tests/fixtures/ammo").glob("*.png")]
                + [p for p in (ROOT / "tools/offline-bot/tests/fixtures/hud_scale").glob("oct29-windowed-*.png")])
cases = []
for path in FRAMES:
    with Image.open(path) as opened:
        image = opened.convert("RGB")
    native = 1.1357 if "oct29" in path.name else .8655
    for scale in (native * .98, native, native * 1.02, .5, 1.3):
        scale = round(scale, 4)
        cases.append({"frame": path.relative_to(ROOT).as_posix(), "scale": scale,
                      "slots": {str(k): v for k, v in slot_states(image, scale).items()},
                      "ammo": [read_ammo(image, scale, slot) for slot in range(1, 9)],
                      "panel_open": panel_open(image, scale), "buy_ready": buy_ready(image, scale)})
OUT.write_text(json.dumps({"cases": cases}, indent=1), encoding="utf-8")
print(len(cases), "cases ->", OUT)
