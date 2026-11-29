"""Docked gear changes in the Item Shop: open it, the hold's weapons, install and uninstall by drag.

Mapped live 2026-11-29 at the Gemino outpost (2560 x 1440, HUD factor 0.865) with a Level 1
'Blitzer' Heavy Cannon Battery from the hold, round trip, nothing spent:
- Docked -> ITEM SHOP (bottom bar; not Ship Customization, which is paint, decals and the name).
- Tabs STORE (buying: REQUISITION), HOLD, LOCKER. A column of category icons on the left;
  Weapons is the gun. The ship's slot diagram on the right (P, W, C, H, E, R hexes).
- Install: drag the item's icon from the hold row onto a slot -> "INSTALL ITEM" with
  INSTALL / CANCEL. Uninstall: drag the slot's icon onto the hold list -> "UNINSTALL ITEM" with
  UNINSTALL / CANCEL. The confirm button sits at the same place in both.
- Right-click on a hold item opens its detail window (stats, upgrades), nothing else.

Never clicked, and given no place here: SELL (on every hold row), SELL ALL JUNK ITEMS,
REQUISITION, UPGRADE (they spend or sell; the user, 2026-11-29: "be careful to not sell
equipment"). A confirm button is clicked only while its dialog is recognised.

Places are HUD units (station.point): CENTRE from the screen centre, BOTTOM from its bottom centre.
"""
from pathlib import Path

import numpy as np

from . import station

ITEM_SHOP = (0, -127)                 # BOTTOM: the station bar's Item Shop
TABS = {"store": (-761, -530), "hold": (-525, -530), "locker": (-301, -530)}  # CENTRE
WEAPONS = (-990, -149)                # CENTRE: the category column's Weapons icon
FIRST_ROW = (-880, -428)              # CENTRE: the first hold row's item icon
ROW_PITCH = 188                       # HUD units between rows
HOLD_DROP = (-555, 35)                # CENTRE: an empty part of the hold list (a slot dragged here uninstalls)
CONFIRM = (-110, 287)                 # CENTRE: INSTALL / UNINSTALL in their dialogs
CANCEL = (110, 287)                   # CENTRE
TABS_BOX = (-898, -555, -187, -505)   # CENTRE: the three tab words (the shop is open)
TITLE_BOX = (-208, -381, 208, -341)   # CENTRE: a dialog's title line
CROPS = Path(__file__).with_name("data") / "gear"   # tabs.png, install.png, uninstall.png at HUD factor 1
MATCH = .9

# Each ship's weapon slots on the diagram (CENTRE). Named by place on the diagram, not by the
# flight HUD's slot keys: W1 the left view's nose, W2/W3 its upper pair, W4/W5 its lower pair,
# W6 the right view's nose, W7/W8 its pair. Measured on the Jormung (8 heavy weapon slots).
SLOTS = {"Jormung": {"W1": (188, -430), "W2": (73, -138), "W3": (313, -138), "W4": (66, 34),
                     "W5": (320, 34), "W6": (755, -425), "W7": (608, -125), "W8": (897, -125)}}


def _grey(image, box, scale=None):
    """A box as grey at HUD factor 1, so a crop learnt at one size matches at another."""
    from PIL import Image
    rgb = station.crop(image, box, "CENTRE", scale)
    grey = Image.fromarray(rgb.mean(axis=2).astype(np.uint8))
    return np.asarray(grey.resize((box[2] - box[0], box[3] - box[1])), dtype=np.float32)


def _score(image, box, name, scale=None, crops=CROPS):
    from PIL import Image
    path = Path(crops) / f"{name}.png"
    if image is None or not path.exists():
        return None
    known = np.asarray(Image.open(path).convert("L"), dtype=np.float32)
    seen = _grey(image, box, scale)
    if known.shape != seen.shape:
        return None
    a, b = known - known.mean(), seen - seen.mean()
    norm = float(np.sqrt((a * a).sum() * (b * b).sum()))
    return float((a * b).sum() / norm) if norm else 0.


def learn(image, name, scale=None, crops=CROPS):
    """Keep `name`'s crop (tabs, install, uninstall) from a frame that shows it."""
    from PIL import Image
    box = TABS_BOX if name == "tabs" else TITLE_BOX
    Path(crops).mkdir(parents=True, exist_ok=True)
    Image.fromarray(_grey(image, box, scale).astype(np.uint8)).save(Path(crops) / f"{name}.png")


def shop_open(image, scale=None, crops=CROPS):
    """Whether the Item Shop shows (its STORE / HOLD / LOCKER tabs)."""
    score = _score(image, TABS_BOX, "tabs", scale, crops)
    return score is not None and score >= MATCH


def dialog(image, scale=None, crops=CROPS):
    """"install", "uninstall" or None: which confirm dialog shows."""
    scores = {name: _score(image, TITLE_BOX, name, scale, crops) for name in ("install", "uninstall")}
    best = max(scores, key=lambda name: scores[name] if scores[name] is not None else -2)
    return best if scores[best] is not None and scores[best] >= MATCH else None


def row_point(image, row, scale=None):
    return station.point(image, (FIRST_ROW[0], FIRST_ROW[1] + row * ROW_PITCH), "CENTRE", scale)


def slot_point(image, ship, slot, scale=None):
    return station.point(image, SLOTS[ship][slot], "CENTRE", scale)


class GearError(RuntimeError):
    """A gear step that did not show what it should; nothing further is clicked."""


def open_hold_weapons(ship, settle=1.5, sleep=None):
    """Docked: the Item Shop, its HOLD tab, the Weapons category. `ship` is the program's ship."""
    import time
    sleep = sleep or time.sleep
    image = ship.capture()
    if not station.docked(image):
        raise GearError("not_docked")
    if not shop_open(image):
        ship.click(*station.point(image, ITEM_SHOP, "BOTTOM"), "gear_item_shop")
        sleep(settle)
        image = ship.capture()
        if not shop_open(image):
            raise GearError("item_shop_not_open")
    ship.click(*station.point(image, TABS["hold"], "CENTRE"), "gear_hold_tab")
    sleep(settle)
    ship.click(*station.point(image, WEAPONS, "CENTRE"), "gear_weapons")
    sleep(settle)
    ship.hover(*row_point(image, 2), reason="gear_off_menu")  # the category's submenu folds away
    sleep(.5)
    return ship.capture()


def _confirm(ship, expected, settle, sleep):
    image = ship.capture()
    shown = dialog(image)
    if shown != expected:
        if shown is not None:
            ship.click(*station.point(image, CANCEL, "CENTRE"), "gear_cancel")
        raise GearError(f"{expected}_dialog_not_shown")
    ship.click(*station.point(image, CONFIRM, "CENTRE"), "gear_" + expected)
    sleep(settle)
    if dialog(ship.capture()) is not None:
        raise GearError(f"{expected}_dialog_still_open")


def install(ship, row, ship_name, slot, settle=1.5, sleep=None):
    """Drag hold row `row`'s item onto `slot` and confirm INSTALL."""
    import time
    sleep = sleep or time.sleep
    image = ship.capture()
    if not shop_open(image):
        raise GearError("item_shop_not_open")
    ship.drag(*row_point(image, row), *slot_point(image, ship_name, slot), "gear_drag_install")
    sleep(settle)
    _confirm(ship, "install", settle, sleep)


def uninstall(ship, ship_name, slot, settle=1.5, sleep=None):
    """Drag `slot`'s item onto the hold list and confirm UNINSTALL."""
    import time
    sleep = sleep or time.sleep
    image = ship.capture()
    if not shop_open(image):
        raise GearError("item_shop_not_open")
    ship.drag(*slot_point(image, ship_name, slot), *station.point(image, HOLD_DROP, "CENTRE"),
              "gear_drag_uninstall")
    sleep(settle)
    _confirm(ship, "uninstall", settle, sleep)


def parse_ops(ship_name, ops):
    """`ops` as given, or ValueError: [{"install": {"row": 0, "slot": "W2"}}, {"uninstall": {"slot": "W2"}}]."""
    if ship_name not in SLOTS:
        raise ValueError("ship: no slot diagram measured")
    if not isinstance(ops, list) or not 0 < len(ops) <= 16:
        raise ValueError("ops")
    for index, op in enumerate(ops):
        kinds = [kind for kind in ("install", "uninstall") if isinstance(op, dict) and kind in op]
        if len(kinds) != 1 or not isinstance(op[kinds[0]], dict):
            raise ValueError(f"op {index}: install or uninstall")
        detail = op[kinds[0]]
        if detail.get("slot") not in SLOTS[ship_name]:
            raise ValueError(f"op {index}: slot")
        if kinds[0] == "install" and (type(detail.get("row")) is not int or not 0 <= detail["row"] < 5):
            raise ValueError(f"op {index}: row 0-4")
    return ops


from .program import Program, run_program  # noqa: E402  (after the helpers the program uses)


class GearChange(Program):
    """Docked: open the hold's weapons, then each install / uninstall in turn, a frame after each.
    Stops at the first step that does not show what it should (GearError), clicking nothing more."""
    name = "gear_change"
    initial = "run"
    hud_watch = False  # docked: no flight HUD

    def __init__(self, ship_name, ops):
        super().__init__()
        self.ship_name, self.ops = ship_name, parse_ops(ship_name, ops)
        self.folder = None
        self.shots = 0
        self.result.update(done=[])

    def keep(self, ship, label):
        image = ship.capture()
        if image is not None and self.folder is not None:
            image.save(self.folder / f"{self.shots:02d}-{label}.png")
            self.shots += 1

    def state_run(self, ship):
        try:
            open_hold_weapons(ship)
            self.keep(ship, "hold-weapons")
            for index, op in enumerate(self.ops):
                if "install" in op:
                    install(ship, op["install"]["row"], self.ship_name, op["install"]["slot"])
                    label = f"install-{op['install']['slot']}"
                else:
                    uninstall(ship, self.ship_name, op["uninstall"]["slot"])
                    label = f"uninstall-{op['uninstall']['slot']}"
                self.decide("gear_step", index=index, step=label)
                self.result["done"].append(label)
                self.keep(ship, label)
        except GearError as exc:
            self.keep(ship, "failed")
            self.decide("gear_failed", cause=str(exc))
            self.result.update(state="recorded", reason=str(exc))
            return None
        self.result.update(state="recorded", reason="gear_changed")
        return None


def run_gear_change(output, ship_name, ops, **kwargs):
    program = GearChange(ship_name, ops)
    program.folder = Path(output) / "frames"
    program.folder.mkdir(parents=True, exist_ok=True)
    # Docked there is no hull: inputs are gated by the stop file and focus only (as ship_change).
    return run_program(program, output, guard=lambda record: True, **kwargs)
