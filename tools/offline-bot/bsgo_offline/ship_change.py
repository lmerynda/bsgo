"""Change ship at the sector's outpost: the first leg of the activity switcher.

The user (2026-11-24): "we should start by going to system map and jump to the same sector
where we are to its beacon. Then we will be in dock range after jump". So, from space:

  beacon_jump  galaxy map (N), the own sector, its card's Beacon row (0 Tylium); wait out the jump
  dock         the DOCK button at the top centre, then the station's button bar
  hangar       Hangar, the ship's thumbnail (its name checked against the learnt crop), COMMAND, Ok
  undock       UNDOCK once its ~29 s countdown ends; then the sector entry

With `undock=False` it stays docked after COMMAND (gear changes come next). With `ship=None` it docks (beacon jump if needed, dock) and stays docked, for the docked screens
(gear changes, ui_probe); with `ship=None, undock=True` it only undocks the ship commanded now
(after a switch's gear move, which already commanded it).

Started docked, it goes straight to the hangar. Every step has a timeout and a concrete cause
(an auto stop): beacon_jump_failed, dock_not_offered, dock_failed, ship_not_in_hangar,
command_failed, undock_failed. Frames of every step are kept in the run folder.

Docked there is no hull to read, so the hull gate of other programs is off here (the program's
own guard), and the lost-HUD watch is replaced by these timeouts.
"""
import time

from . import station
from .galaxy_map import beacon_point, card_shown, map_shown, sector_point
from .program import Program, run_program

SHIPS = ("Hel", "Jormung", "Nidhogg")
# Each ship's hull maximum on the flight HUD (live 2026-11-24): the ship flown now, without docking.
SHIP_HULL = {"Hel": 5005, "Jormung": 7147}  # the Nidhogg's not read yet: always docked for


class ShipChange(Program):
    name = "ship_change"
    initial = "start"
    hud_watch = False

    def __init__(self, ship, *, undock=True, jump_seconds=60., dock_seconds=30., undock_seconds=75., settle=1.5, outpost_range=1500,
                 slots=None, names=station.NAMES, sleep=time.sleep, clock=time.monotonic):
        super().__init__()
        if ship is not None and ship not in SHIPS:
            raise ValueError("unknown ship: " + str(ship))
        self.ship_name, self.undock = ship, undock
        self.jump_seconds, self.dock_seconds, self.undock_seconds = jump_seconds, dock_seconds, undock_seconds
        self.settle, self.slots, self.names = settle, slots, names
        self.outpost_range = outpost_range  # m: the beacon jump lands ~450 m from the outpost
        self.sleep, self.clock = sleep, clock
        self.folder = None
        self.shots = 0
        self.result.update(ship=ship, steps=[])

    def loop(self):
        return {"ship": self.ship_name, "steps": list(self.result["steps"])}

    def keep(self, image, label):
        """Evidence: every step's frame in the run folder."""
        if image is None or self.folder is None:
            return
        try:
            image.save(self.folder / f"{self.shots:02d}-{label}.png")
            self.shots += 1
        except OSError:
            pass

    def fail(self, cause, **detail):
        self.decide(cause, **detail)
        self.result.update(state="recorded", reason=cause)
        return None

    def done(self, step):
        self.result["steps"].append(step)

    def stay_docked(self):
        self.result.update(state="recorded", reason="docked")
        return None

    # States.
    def state_start(self, ship):
        image = ship.capture()
        # A tooltip left by the mouse (live 2026-11-29: a hold row's, over the station bar after a
        # stopped gear run) hides what is read: off to an empty corner of the view first.
        from .gear import REST
        ship.hover(*station.point(image, REST, "CENTRE"), reason="ship_change_rest")
        self.sleep(.8)
        image = ship.capture()
        self.keep(image, "start")
        if station.docked(image):
            self.decide("where", docked=True)
            if self.ship_name is None:
                return "undock" if self.undock else self.stay_docked()
            return "hangar"
        hull_max = ship.field(ship.latest(), "hull_max")
        if self.ship_name is not None and hull_max is not None and hull_max == SHIP_HULL.get(self.ship_name):
            self.decide("where", docked=False, hull_max=hull_max, already=True)
            self.result.update(state="recorded", reason="ship_already")
            return None
        if station.dock_offered(image) or self.select_outpost(ship, image) is not None:
            self.decide("where", docked=False, dock_offered=True)
            return "dock"  # already beside the outpost: no jump needed
        self.decide("where", docked=False, sector=self.result.get("sector"))
        return "beacon_jump"

    def state_beacon_jump(self, ship):
        sector = self.result.get("sector")
        ship.press("N", "galaxy_map")
        self.sleep(self.settle)
        image = ship.capture()
        scale = station.scale_of(image) if image is not None else None
        point = sector_point(image, sector) if map_shown(image) else None
        self.keep(image, "map")
        if point is None:
            self.close_map(ship)
            return self.fail("beacon_jump_failed", map=image is not None and map_shown(image), sector=sector)
        ship.click(point[0], point[1], "galaxy_own_sector")
        self.sleep(self.settle)
        card = ship.capture()
        self.keep(card, "card")
        if not card_shown(card, point, scale):
            self.close_map(ship)
            return self.fail("beacon_jump_failed", sector=sector, card=False, point=point)
        row = beacon_point(card, point, scale)
        if row is None:
            self.close_map(ship)
            return self.fail("beacon_jump_failed", sector=sector, card=True, row=None)
        ship.click(row[0], row[1], "galaxy_jump_beacon")
        self.decide("beacon_jump", sector=sector, row=row)
        self.sleep(self.settle)
        if map_shown(ship.capture()):
            self.close_map(ship)
        # The jump charges, moves the ship, then enters the sector by itself (10 s).
        until = self.clock() + self.jump_seconds
        while self.clock() < until and not ship.canceled():
            self.publish("jumping", seconds=round(until - self.clock()))
            self.sleep(3.)
            image = ship.capture()
            if station.dock_offered(image):
                self.keep(image, "arrived")
                break
        self.done("beacon_jump")
        return "dock"

    def close_map(self, ship):
        for key in ("N", "Escape"):
            ship.press(key, "galaxy_map_close")
            self.sleep(self.settle)
            if not map_shown(ship.capture()):
                return True
        raise RuntimeError("galaxy_map_left_open")

    def select_outpost(self, ship, image):
        """DOCK shows once the outpost is selected (live: a click on its label). Friendly (red)
        labels nearest first, within `outpost_range`, until DOCK shows: the frame, or None."""
        from .spectris_vision import all_labels
        scale = ship.scale(ship.latest()) or 1.
        # Names first (a click on the outpost's name selects it), then near distance labels.
        points = station.friendly_names(image, scale)[:6] + [
            (label["x"], label["y"]) for label in all_labels(image, scale, "red")
            if label["distance"] <= self.outpost_range][:3]
        tried = []
        for x, y in points:
            if ship.canceled():
                break
            ship.click(x, y, "select_outpost")
            self.sleep(self.settle)
            image = ship.capture()
            tried.append((x, y))
            if station.dock_offered(image):
                self.keep(image, "outpost-selected")
                self.decide("outpost_selected", point=(x, y), tried=len(tried))
                return image
        self.decide("outpost_not_found", tried=tried)
        return None

    def state_dock(self, ship):
        until = self.clock() + self.dock_seconds
        image = ship.capture()
        while not station.dock_offered(image):
            if self.clock() >= until or ship.canceled():
                self.keep(image, "no-dock")
                return self.fail("dock_not_offered")
            image = self.select_outpost(ship, image) or ship.capture()
            if not station.dock_offered(image):
                self.sleep(1.)
                image = ship.capture()
        x, y = station.point(image, station.DOCK, "TOP")
        ship.click(x, y, "dock")
        self.decide("dock", point=(x, y))
        until = self.clock() + self.dock_seconds
        while self.clock() < until and not ship.canceled():
            self.sleep(1.)
            image = ship.capture()
            if station.docked(image):
                self.keep(image, "docked")
                self.done("dock")
                return self.stay_docked() if self.ship_name is None else "hangar"
        self.keep(image, "dock-failed")
        return self.fail("dock_failed")

    def state_hangar(self, ship):
        from .gear import ITEM_SHOP, shop_open
        image = ship.capture()
        if shop_open(image):
            # Its own bar button shuts it (a toggle); the hangar is not looked for under it.
            ship.click(*station.point(image, ITEM_SHOP, "BOTTOM"), "close_item_shop")
            self.sleep(self.settle)
            image = ship.capture()
            if shop_open(image):
                self.keep(image, "shop-open")
                return self.fail("item_shop_not_closed")
        if not station.hangar_open(image):
            x, y = station.point(image, station.HANGAR, "BOTTOM")
            ship.click(x, y, "hangar")  # a toggle: it would shut an open hangar
            self.sleep(self.settle)
            image = ship.capture()
            if not station.hangar_open(image):
                self.keep(image, "no-hangar")
                return self.fail("hangar_not_opened")
        slots = self.slots or station.SLOTS
        found, scores = None, []
        for index, slot in enumerate(slots):
            if not station.hangar_open(ship.capture()):
                # Each click only on the hangar: a thumbnail's place is an UPGRADE button elsewhere.
                self.keep(ship.capture(), "hangar-gone")
                return self.fail("hangar_not_open", slot=index)
            x, y = station.point(image, slot, "CENTRE")
            ship.click(x, y, "hangar_ship")
            self.sleep(self.settle)
            shown = ship.capture()
            score = station.name_score(shown, self.ship_name, names=self.names)
            scores.append(None if score is None else round(score, 2))
            self.keep(shown, f"slot-{index:02d}")
            if score is not None and score >= station.NAME_MATCH:
                found = (index, shown)
                break
        if found is None:
            return self.fail("ship_not_in_hangar", scores=scores)
        index, shown = found
        self.decide("ship_found", slot=index, score=scores[-1])
        if not station.command_offered(shown):
            # The ship flown now: DONE where COMMAND would be, and no confirm. Nothing to click.
            self.decide("ship_flown_now")
            self.done("ship")
            if not self.undock:
                self.result.update(state="recorded", reason="ship_changed_docked")
                return None
            return "undock"
        x, y = station.point(shown, station.COMMAND, "CENTRE")
        ship.click(x, y, "command_ship")
        self.sleep(self.settle)
        self.keep(ship.capture(), "confirm")
        x, y = station.point(shown, station.OK, "CENTRE")
        ship.click(x, y, "command_ok")
        self.sleep(self.settle)
        self.keep(ship.capture(), "commanded")
        self.done("ship")
        if not self.undock:
            self.result.update(state="recorded", reason="ship_changed_docked")
            return None
        return "undock"

    def state_undock(self, ship):
        until = self.clock() + self.undock_seconds
        image = ship.capture()
        while self.clock() < until and not ship.canceled():
            x, y = station.point(image, station.UNDOCK, "TOP")
            ship.click(x, y, "undock")  # refused by the game while it counts down
            self.sleep(3.)
            image = ship.capture()
            self.publish("undocking", seconds=round(until - self.clock()))
            if image is not None and not station.docked(image):
                # A loading screen first, then the sector entry: done once the flight HUD's hull reads.
                snapshot = ship.hull_read(time.monotonic())
                in_space = ship.field(snapshot, "hull_current") is not None
                self.keep(ship.capture(), "undocked")
                self.done("undock")
                if self.result.get("sector") is None:
                    # Started docked there is no top bar: read it in space, so a switch does not
                    # travel to the sector it is in.
                    from .sector import read_sector
                    try:
                        self.result["sector"] = read_sector(ship.capture())
                    except Exception:
                        pass
                self.decide("undocked", hull=ship.field(snapshot, "hull_current"), in_space=in_space)
                if not in_space:
                    return self.fail("undock_unconfirmed")
                self.result.update(state="recorded", reason="ship_changed")
                return None
        self.keep(image, "undock-failed")
        return self.fail("undock_failed")


def run_ship_change(output, ship, **kwargs):
    options = {key: kwargs.pop(key) for key in ("undock", "jump_seconds", "dock_seconds", "undock_seconds", "settle", "outpost_range",
                                                 "slots", "names", "sleep", "clock") if key in kwargs}
    program = ShipChange(ship, **options)
    from pathlib import Path
    program.folder = Path(output) / "frames"  # beside, not inside, the run's own (empty) folder
    program.folder.mkdir(parents=True, exist_ok=True)
    # Docked there is no hull: inputs are gated by the stop file and focus only.
    return run_program(program, output, guard=lambda record: True, **kwargs)
