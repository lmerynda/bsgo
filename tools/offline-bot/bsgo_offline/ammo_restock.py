"""Ammo restock: one rocket-ammo rule for every farm, behind one on/off setting (like auto-repair).

With the shared rocket pool (ammo_plates) below `below` rounds, rockets are bought in
one batch of `batch` rounds. Measured live in Gemino (2026-11-14, HUD 0.8655):
- a right-click on a rocket slot opens the SWITCH AMMO panel (Total Damage, Standard,
  Nuclear Damage), its red X at the top right;
- the square button left of Standard expands it: "Heavy HE Warhead xN, installed", an
  "All" button (switch all weapons to the type) and a gold "x20";
- each click on x20 buys 20 rounds for 2000 Tylium (its tooltip: "Price: 2000 Tylium";
  646 -> 666), so 2000 rounds are 100 clicks and 200 000 Tylium;
- Escape does not close the panel (still open 3 s later), and a click on its X also lands on
  the quest tracker under it (live, it expanded the Weekly list); a second right-click on the
  same slot closes it, so that is how it is closed.
The buy clicks come at about 6-7 a second with human jitter in time and place. Nothing
is clicked unless the image shows what that click needs: the panel (its red X and the
Standard button's blue edge) before the expand click, the gold x20 before every buy
click (a click on empty space would steer the ship).
The count is read off the plates as it goes: rounds that stop coming (no Tylium left)
end the batch early. At most one batch per `wait` seconds.
"""
import math
import random
import time

import numpy as np

from .ammo_plates import read_ammo
from .auto_repair import RepairSetting
from .weapon_slots import slot_centre

SETTING_FILE = "ammo-restock.json"
# Native HUD px from the client's bottom-right corner (2560 x 1440 at HUD 0.8655).
EXPAND = (517.6, 816.9)   # the square button left of "Standard"
BUY = (158.3, 759.1)      # the gold "x20" in the expanded Standard row
CLOSE = (92.4, 929.0)     # the panel's red X: seen to tell the panel is open, never clicked
ROUNDS_PER_CLICK = 20


class RestockSetting(RepairSetting):
    """Ammo restock on or off (default on), one state for the panel, the CLI and the farms."""


def _patch(image, point, scale, radius=8):
    width, height = image.size
    x, y = int(round(width - point[0] * scale)), int(round(height - point[1] * scale))
    r = max(3, int(round(radius * scale)))
    rgb = np.asarray(image.convert("RGB").crop((x - r, y - r, x + r + 1, y + r + 1)), dtype=int)
    return rgb.reshape(-1, 3)


def panel_open(image, scale):
    """The SWITCH AMMO panel shows: its red X and the Standard button's blue edge."""
    # Measured on live frames at HUD 0.855-0.875: red .12-.24 with the panel, .05 at most
    # without; blue .26-.42 with it, 0 without.
    close, expand = _patch(image, CLOSE, scale, 10), _patch(image, EXPAND, scale, 10)
    red = np.mean((close[:, 0] > 150) & (close[:, 1] < 60) & (close[:, 2] < 80))
    blue = np.mean((expand[:, 2] > 120) & (expand[:, 2] > expand[:, 0] + 40))
    return bool(red > .08 and blue > .15)


def buy_ready(image, scale):
    """The gold x20 of the expanded Standard row shows."""
    buy = _patch(image, BUY, scale)
    gold = (buy[:, 0] > 120) & (buy[:, 1] > 100) & (buy[:, 2] < 110) & (buy[:, 0] - buy[:, 2] > 40)
    return bool(np.mean(gold) > .2)  # live: .28-.62 expanded, 0 collapsed or closed


class AmmoRestock:
    def __init__(self, *, enabled=lambda: True, below=300, batch=2000, rate=6.5, wait=120., settle=.8,
                 read_every=10, sleep=time.sleep, rng=None):
        self.enabled, self.below, self.batch, self.rate = enabled, below, batch, rate
        self.wait, self.settle, self.read_every, self.sleep = wait, settle, read_every, sleep
        self.rng = rng or random.Random()
        self.last = None  # time of the last attempt
        self.count = 0    # batches bought

    def point(self, size, offset, scale, jitter=0):
        x, y = size[0] - offset[0] * scale, size[1] - offset[1] * scale
        return (int(round(x + self.rng.uniform(-jitter, jitter) * scale)),
                int(round(y + self.rng.uniform(-jitter, jitter) * scale)))

    def check(self, *, ammo, scale, slot, capture, click, decide, now):
        """Buy a batch when the pool is low. `capture()` is a fresh client image, `click(x, y,
        button)` delivers one click and `decide(kind, **detail)` journals. True when it tried."""
        if type(ammo) is not int or ammo >= self.below or not scale or not self.enabled():
            return False
        if self.last is not None and now - self.last < self.wait:
            return False
        self.last = now
        size = capture().size
        click(*(int(round(v)) for v in slot_centre(slot, size, scale)), "right")
        self.sleep(self.settle)
        image = capture()
        if not panel_open(image, scale):
            decide("restock_no_panel", ammo=ammo)
            return True
        click(*self.point(size, EXPAND, scale), "left")
        self.sleep(self.settle)
        image = capture()
        start = read_ammo(image, scale, slot)
        if not buy_ready(image, scale) or start is None:
            decide("restock_no_buy_button", ammo=ammo, read=start)
            self.close(capture, click, scale, slot, decide)
            return True
        clicks, wanted, last_read, stalled = 0, math.ceil(self.batch / ROUNDS_PER_CLICK), start, 0
        reason = "bought"
        while clicks < wanted:
            if not buy_ready(image, scale):
                reason = "buy_button_gone"
                break
            click(*self.point(size, BUY, scale, jitter=4), "left")
            clicks += 1
            # About 6-7 clicks a second, no two gaps alike.
            self.sleep(max(.09, self.rng.gauss(1 / self.rate, .035)))
            if clicks % self.read_every == 0 or clicks == wanted:
                self.sleep(.25)  # the plates catch up
                image = capture()
                now_read = read_ammo(image, scale, slot)
                if now_read is not None:
                    stalled = stalled + 1 if now_read <= last_read else 0
                    last_read = max(last_read, now_read)
                if stalled >= 2:
                    reason = "rounds_stopped"  # no Tylium left, or the button no longer buys
                    break
        image = capture()
        final = read_ammo(image, scale, slot)
        bought = (final if final is not None else last_read) - start
        self.count += 1
        decide("restock_" + reason, ammo=final, start=start, bought=bought, clicks=clicks,
               tylium=clicks * 2000)
        self.close(capture, click, scale, slot, decide)
        return True

    def close(self, capture, click, scale, slot, decide):
        """A second right-click on the slot that opened the panel closes it."""
        image = capture()
        if panel_open(image, scale):
            click(*(int(round(v)) for v in slot_centre(slot, image.size, scale)), "right")
            self.sleep(self.settle)
            if panel_open(capture(), scale):
                decide("restock_panel_left_open")
