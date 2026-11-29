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
OFF_MENU = (-324, 324)                # CENTRE: an empty part of the list, clear of the Weapons submenu
REST = (-1364, -659)                  # CENTRE: outside the shop panel, where no tooltip shows
APPROACH = (-98, -32)                 # HUD units from a button: where the mouse comes in from
CONFIRM = (-110, 287)                 # CENTRE: INSTALL / UNINSTALL in their dialogs
CANCEL = (110, 287)                   # CENTRE
# The shop is told by words that never change: the STORE and LOCKER tab words and the SELL ALL
# JUNK ITEMS button. Live 2026-11-29 the whole tab bar did not do: HOLD (181/200) went onto one
# line, the shop passed for shut, and the ship change clicked its hangar thumbnails on it.
SHOP_WORDS = {"store": (-824, -545, -697, -515), "locker": (-372, -545, -229, -515),
              "junk": (-902, 457, -555, 526)}
TITLE_BOX = (-208, -381, 208, -341)   # CENTRE: a dialog's title line
# The Weapons category's submenu (it opens while the mouse rests on the icon), CENTRE.
TYPES = {"Cannons": (-732, -102), "Missile launchers": (-732, -59), "Torpedo launchers": (-732, -16),
         "Flak": (-732, 27), "Point defense": (-732, 69), "Deployable": (-732, 112), "Mining": (-732, 154)}
TYPE_LINE = (-110, -9, 110, 9)        # around a submenu line: its word (live 0.08-0.25 shown, 0.0 not)
SLOT_LABEL = (-69, 52, 69, 81)        # from a slot: the UPGRADE label a filled slot has under it
ROW_NAME = (46, -40, 671, -23)        # from a row's icon: its name line
ICON = 28                             # HUD units: half an item icon (slot hex or hold row)
ICON_SEARCH = 46                      # HUD units: half the area an icon is looked for in
ICON_MATCH = .8                       # live: the same item 0.88-0.97 slot against row, another 0.36 at most
BRIGHT = .03                          # live: a label or name 0.095-0.21 of its box over 170, an empty one 0.0
CROPS = Path(__file__).with_name("data") / "gear"   # tabs.png, install.png, uninstall.png at HUD factor 1
MATCH = .9

# Each ship's weapon slots on the diagram (CENTRE). Named by place on the diagram, not by the
# flight HUD's slot keys: W1 the left view's nose, W2/W3 its upper pair, W4/W5 its lower pair,
# W6 the right view's nose, W7/W8 its pair (the Jormung; each ship's diagram differs).
SLOTS = {"Jormung": {"W1": (188, -430), "W2": (73, -138), "W3": (313, -138), "W4": (66, 34),
                     "W5": (320, 34), "W6": (755, -425), "W7": (608, -125), "W8": (897, -125)},
         # The Hel (8 weapon slots; live 2026-11-29 mining lasers in W1-W5 and W8): the left view's
         # nose, three pairs down it, and the right view's nose.
         "Hel": {"W1": (188, -457), "W2": (96, -312), "W3": (283, -312), "W4": (96, -194),
                 "W5": (283, -194), "W6": (96, -74), "W7": (283, -74), "W8": (760, -422)},
         # The Nidhogg (8 weapon slots, all fitted live 2026-11-29): the left view's two columns of
         # three (launchers W1-W3, guns W4-W6) and the right view's pair (guns W7, W8).
         "Nidhogg": {"W1": (64, -6), "W2": (6, 127), "W3": (69, 254), "W4": (335, -6),
                     "W5": (364, 127), "W6": (330, 254), "W7": (682, -162), "W8": (821, -162)}}

# What each ship carries where, by weapon type, in fill order: the setup a gear move restores.
LOADOUTS = {"Hel": [("Mining", ["W1", "W2", "W3", "W4", "W5", "W8", "W6", "W7"])],
            "Nidhogg": [("Missile launchers", ["W1", "W2", "W3"]), ("Cannons", ["W4", "W5", "W6", "W7", "W8"])],
            # The user, 2026-11-29: three launchers all on the left side (flight HUD slots 1-3).
            "Jormung": [("Missile launchers", ["W7", "W4", "W2"]),
                        ("Cannons", ["W1", "W3", "W5", "W6", "W8"])]}

# Diagram slot -> flight HUD slot. The Jormung's, live 2026-11-29: launchers fitted in W1-W3 came up
# in HUD 3, 4, 6 and guns in W4-W8 in 1, 2, 5, 7, 8; which of each pair is left (W2 3 / W3 6, W4 2 /
# W5 7) follows the left view, and W7 1 / W8 8 is inferred from it, not yet seen on its own.
HUD_SLOTS = {"Jormung": {"W1": 4, "W2": 3, "W3": 6, "W4": 2, "W5": 7, "W6": 5, "W7": 1, "W8": 8}}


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
    """Keep `name`'s crop (a SHOP_WORDS name, install, uninstall) from a frame that shows it."""
    from PIL import Image
    box = SHOP_WORDS.get(name, TITLE_BOX)
    Path(crops).mkdir(parents=True, exist_ok=True)
    Image.fromarray(_grey(image, box, scale).astype(np.uint8)).save(Path(crops) / f"{name}.png")


def shop_open(image, scale=None, crops=CROPS):
    """Whether the Item Shop shows: two of its three fixed words (a tooltip may cover one)."""
    seen = [_score(image, box, name, scale, crops) for name, box in SHOP_WORDS.items()]
    return sum(1 for score in seen if score is not None and score >= MATCH) >= 2


def dialog(image, scale=None, crops=CROPS):
    """"install", "uninstall" or None: which confirm dialog shows."""
    scores = {name: _score(image, TITLE_BOX, name, scale, crops) for name in ("install", "uninstall")}
    best = max(scores, key=lambda name: scores[name] if scores[name] is not None else -2)
    return best if scores[best] is not None and scores[best] >= MATCH else None


def row_point(image, row, scale=None):
    return station.point(image, (FIRST_ROW[0], FIRST_ROW[1] + row * ROW_PITCH), "CENTRE", scale)


def slot_point(image, ship, slot, scale=None):
    return station.point(image, SLOTS[ship][slot], "CENTRE", scale)


def _bright(image, centre, box):
    """The share of `box` (HUD units from the pixel `centre`) whose darkest channel is over 170."""
    s = station.scale_of(image)
    left, top = round(centre[0] + box[0] * s), round(centre[1] + box[1] * s)
    right, bottom = round(centre[0] + box[2] * s), round(centre[1] + box[3] * s)
    rgb = np.asarray(image.convert("RGB").crop((left, top, right, bottom)), dtype=np.int16)
    return float((rgb.min(axis=2) > 170).mean()) if rgb.size else 0.


def slot_filled(image, ship_name, slot):
    """Whether `slot` holds an item (its UPGRADE label shows under it)."""
    return _bright(image, slot_point(image, ship_name, slot), SLOT_LABEL) >= BRIGHT


def row_present(image, row):
    """Whether the hold list has an item on `row` (its name line)."""
    return _bright(image, row_point(image, row), ROW_NAME) >= BRIGHT


def _patch(image, centre, half):
    s = station.scale_of(image)
    r = round(half * s)
    return np.asarray(image.convert("RGB").crop((centre[0] - r, centre[1] - r, centre[0] + r, centre[1] + r)),
                      dtype=np.float32)


def slot_icon(image, ship_name, slot):
    """The item icon in `slot`, as an image at HUD factor 1 (to be found again in the hold)."""
    from PIL import Image
    patch = _patch(image, slot_point(image, ship_name, slot), ICON).astype(np.uint8)
    return Image.fromarray(patch).resize((2 * ICON, 2 * ICON))


def icon_score(image, row, icon):
    """How well hold row `row`'s icon matches `icon` (slot_icon): the best aligned colour match."""
    import cv2
    s = station.scale_of(image)
    template = np.asarray(icon.convert("RGB").resize((max(1, round(2 * ICON * s)),) * 2), dtype=np.float32)
    area = _patch(image, row_point(image, row), ICON_SEARCH)
    if area.shape[0] < template.shape[0] or area.shape[1] < template.shape[1]:
        return -1.
    return float(cv2.matchTemplate(area, template, cv2.TM_CCOEFF_NORMED).max())


class GearError(RuntimeError):
    """A gear step that did not show what it should; nothing further is clicked."""


def open_hold_weapons(ship, settle=1.5, sleep=None):
    """Docked: the Item Shop and its HOLD tab (a weapon type is chosen by choose_type). `ship` is
    the program's ship."""
    import time
    sleep = sleep or time.sleep
    image = ship.capture()
    # A tooltip left by the mouse hides the bar and the tabs: off the panel first.
    ship.hover(*station.point(image, REST, "CENTRE"), reason="gear_rest")
    sleep(.8)
    image = ship.capture()
    if dialog(image) is not None:
        # One left open by a stopped run: cancelled, nothing confirmed.
        ship.click(*station.point(image, CANCEL, "CENTRE"), "gear_cancel_left_dialog")
        sleep(settle)
        image = ship.capture()
        if dialog(image) is not None:
            raise GearError("left_dialog_not_closed")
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
    return ship.capture()


def choose_type(ship, kind, settle=1.2, sleep=None):
    """Show only the hold's weapons of `kind` (TYPES): rest on Weapons until the submenu shows its
    line, then click it. Live 2026-11-29 a click 1 s after the hover found no menu yet, the list
    stayed on every weapon, and a fill of Cannons also installed a point-defence battery."""
    import time
    sleep = sleep or time.sleep
    image = ship.capture()
    if not shop_open(image):
        raise GearError("item_shop_not_open")
    line = station.point(image, TYPES[kind], "CENTRE")
    # A menu left open from before ignores clicks (live: the first filter of a run did nothing while
    # the second worked): off it first, until it has folded, so the click is on a fresh one.
    ship.hover(*station.point(image, OFF_MENU, "CENTRE"), reason="gear_off_menu")
    for _ in range(10):
        sleep(.5)
        if _bright(ship.capture(), line, TYPE_LINE) < BRIGHT:
            break
    else:
        raise GearError("type_menu_stays_open")
    ship.hover(*station.point(image, WEAPONS, "CENTRE"), reason="gear_weapons_menu")
    for _ in range(10):
        sleep(.5)
        if _bright(ship.capture(), line, TYPE_LINE) >= BRIGHT:
            break
    else:
        raise GearError("type_menu_not_shown")
    sleep(1.)  # the menu fades in: a click as its line first shows went unheard (live)
    ship.click(*line, "gear_type")
    # Rest before moving: live, a move 0.16 s after the click (onto the menu) left the filter unset.
    sleep(settle)
    ship.hover(*station.point(image, OFF_MENU, "CENTRE"), reason="gear_off_menu")
    sleep(settle)
    image = ship.capture()
    if _bright(image, line, TYPE_LINE) >= BRIGHT:
        raise GearError("type_not_taken")  # the menu still open: the list may hold every weapon
    return image


def clear_slots(ship, ship_name, slots, settle=1.5, sleep=None, carried=None):
    """Uninstall each of `slots` that holds an item; the slots emptied. With `carried` (a folder),
    each removed item's icon is kept there, for a later fill to put exactly those items back."""
    emptied = []
    for slot in slots:
        image = ship.capture()
        if slot_filled(image, ship_name, slot):
            icon = slot_icon(image, ship_name, slot)
            uninstall(ship, ship_name, slot, settle, sleep)
            if carried is not None:
                # Kept only once it is out (live: an unheard UNINSTALL left the icon of an item still
                # fitted, which a fill could then have taken a spare of its kind for).
                Path(carried).mkdir(parents=True, exist_ok=True)
                taken = len(list(Path(carried).glob("*.png")))
                icon.save(Path(carried) / f"{taken:02d}-{ship_name}-{slot}.png")
            if slot_filled(ship.capture(), ship_name, slot):
                raise GearError(f"{slot}_still_filled")
            emptied.append(slot)
    return emptied


def _carried_row(image, carried):
    """(row, icon file) of the best match between the hold's rows and the carried icons, or None."""
    from PIL import Image
    best = None
    for path in sorted(Path(carried).glob("*.png")):
        with Image.open(path) as opened:
            icon = opened.convert("RGB")
        for row in range(5):
            if not row_present(image, row):
                break
            score = icon_score(image, row, icon)
            if score >= ICON_MATCH and (best is None or score > best[0]):
                best = (score, row, path)
    return best and best[1:]


def fill_slots(ship, ship_name, kind, slots, settle=1.5, sleep=None, keep=None, carried=None):
    """Install the hold's `kind` weapons, first row each time (the filter applied anew), into each
    empty slot of `slots` until the list runs out; the slots filled."""
    filled = []
    for slot in slots:
        if slot_filled(ship.capture(), ship_name, slot):
            continue
        # Again for every slot: live 2026-11-29 the list fell back to every weapon after an install,
        # and the next row 0 was a point-defence battery, not a cannon.
        image = choose_type(ship, kind, sleep=sleep)
        if keep:
            keep(f"{kind}-for-{slot}")
        if carried is not None:
            # Only items a clear took out (live 2026-11-29: the hold's spare Level 1 Blitzer was row 0
            # of Cannons, above the Nidhogg's own Level 10 Crippler, and went in instead).
            found = _carried_row(image, carried)
            if found is None:
                break
            row, used = found
        else:
            if not row_present(image, 0):
                break
            row, used = 0, None
        install(ship, row, ship_name, slot, settle, sleep)
        if used is not None:
            used.unlink()
        if keep:
            keep(f"installed-{slot}")
        image = ship.capture()
        if not slot_filled(image, ship_name, slot):
            raise GearError(f"{slot}_not_filled")
        filled.append(slot)
    return filled


KEEP = None  # set by GearChange: keep(label) saves a frame, for the run's evidence


def _keep(label):
    if KEEP is not None:
        KEEP(label)


def _confirm(ship, expected, settle, sleep):
    """Click INSTALL / UNINSTALL in the shown dialog, in the ui_probe's rhythm: each move, then
    1.2 s and a capture, then a plain click. Live 2026-11-29 that rhythm took 8 confirms out of 8,
    while faster ones (polling the dialog every 0.3 s, 0.2-0.6 s on the button) and a slow
    press-hold-release were ignored again and again within a run. Clicked again (3 at most) only
    while the dialog still shows."""
    pace = lambda: (sleep(1.2), ship.capture())[1]
    image = pace()
    for _ in range(8):
        if dialog(image) == expected:
            break
        image = pace()
    shown = dialog(image)
    if shown != expected:
        if shown is not None:
            ship.click(*station.point(image, CANCEL, "CENTRE"), "gear_cancel")
        raise GearError(f"{expected}_dialog_not_shown")
    button = station.point(image, CONFIRM, "CENTRE")
    s = station.scale_of(image)
    for attempt in range(3):
        _keep(f"{expected}-dialog-{attempt}")
        ship.hover(round(button[0] + APPROACH[0] * s), round(button[1] + APPROACH[1] * s), reason="gear_near_confirm")
        pace()
        ship.hover(*button, reason="gear_on_confirm")
        pace()
        ship.click(*button, "gear_" + expected)
        pace()
        # Off the panel: live 2026-11-29 the mouse left on a hold row showed its tooltip over the ship
        # diagram, and an emptied slot read as still filled.
        ship.hover(*station.point(image, REST, "CENTRE"), reason="gear_rest")
        if dialog(pace()) is None:
            return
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
        kinds = [kind for kind in ("install", "uninstall", "clear", "fill", "forget") if isinstance(op, dict) and kind in op]
        if len(kinds) != 1 or not isinstance(op[kinds[0]], dict):
            raise ValueError(f"op {index}: install, uninstall, clear, fill or forget")
        detail = op[kinds[0]]
        if kinds[0] == "forget":
            continue
        if kinds[0] in ("clear", "fill"):
            slots = detail.get("slots")
            if not isinstance(slots, list) or not slots or any(slot not in SLOTS[ship_name] for slot in slots):
                raise ValueError(f"op {index}: slots")
            if kinds[0] == "fill" and detail.get("type") not in TYPES:
                raise ValueError(f"op {index}: type")
            if detail.get("carry") not in (None, "new", "add") or detail.get("carried") not in (None, True):
                raise ValueError(f"op {index}: carry new|add, carried true")
            continue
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
        self.carried = None  # the folder of icons cleared items left (run_gear_change sets it)
        self.shots = 0
        self.result.update(done=[])

    def keep(self, ship, label):
        image = ship.capture()
        if image is not None and self.folder is not None:
            image.save(self.folder / f"{self.shots:02d}-{label}.png")
            self.shots += 1

    def state_run(self, ship):
        global KEEP
        KEEP = lambda label: self.keep(ship, label)
        try:
            open_hold_weapons(ship)
            self.keep(ship, "hold-weapons")
            for index, op in enumerate(self.ops):
                if "forget" in op:
                    # The carried set is done with (a switch's fill took what fitted).
                    for old in self.carried.glob("*.png") if self.carried.exists() else ():
                        old.unlink()
                    label = "forget-carried"
                elif "clear" in op:
                    carry = op["clear"].get("carry")
                    if carry == "new" and self.carried.exists():
                        for old in self.carried.glob("*.png"):
                            old.unlink()
                    emptied = clear_slots(ship, self.ship_name, op["clear"]["slots"],
                                          carried=self.carried if carry else None)
                    label = "clear-" + ("-".join(emptied) or "none")
                elif "fill" in op:
                    filled = fill_slots(ship, self.ship_name, op["fill"]["type"], op["fill"]["slots"],
                                        keep=lambda label: self.keep(ship, label),
                                        carried=self.carried if op["fill"].get("carried") else None)
                    label = "fill-" + ("-".join(filled) or "none")
                elif "install" in op:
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
        finally:
            KEEP = None
        self.result.update(state="recorded", reason="gear_changed")
        return None


def run_gear_change(output, ship_name, ops, **kwargs):
    program = GearChange(ship_name, ops)
    program.folder = Path(output) / "frames"
    program.folder.mkdir(parents=True, exist_ok=True)
    # Above the runs folder, so a fill in a later run (on another ship) finds what a clear took out:
    # in it, log_retention took the folder for an old run and deleted the icons (live 2026-11-29).
    program.carried = Path(output).parent.parent / "gear-carried"
    # Docked there is no hull: inputs are gated by the stop file and focus only (as ship_change).
    return run_program(program, output, guard=lambda record: True, **kwargs)
