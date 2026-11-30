"""Travel to a named sector by galaxy-map jumps: the activity switcher's second leg.

In space only (docked, every other sector's card has no jump rows). Each hop: galaxy map (N), the
destination's circle, its card. With jump rows the destination is in range: the jump takes its
Beacon row (it lands at the beacon: in dock range, and where Auto-mine's transit starts). Without
rows it is out of range, and the next hop is the sector nearest the destination whose card has
rows (its Sector row, the cheaper); Colonial outposts are tried after every other sector.

The ship's jump range is not assumed (ships differ: live 2026-11-30 the Jormung reached ~10 LY,
and Hatir -> 47 Tartalon, 23 LY, ran out of its four guessed hops). It is learnt from the cards:
a card with rows proves the range reaches its distance, one without rows that it does not, so
sectors at least that far are no longer opened, on this hop or the next. The jump is waited out
until the top bar names another sector and the hull reads again; then the next hop. Tylium is paid
as the card shows (Bonamist -> Muninn 7.9 LY: 1769 Sector / 3007 Beacon).

Every failure is an auto stop with its cause: docked, sector_unread, map_not_shown, no_route,
jump_timeout, too_many_hops.
"""
from pathlib import Path
import time

from . import station
from .galaxy_map import (SECTORS, card_shown, colonial, distance_ly, hops_toward, jump_rows, known_sector,
                         map_shown, reads_as, same_sector, sector_point)
from .program import Program, run_program
from .sector import read_sector


class Travel(Program):
    name = "travel"
    initial = "where"
    hud_watch = False  # the jump and its loading screens hide the HUD: timeouts instead

    def __init__(self, sector, *, settle=1.5, jump_seconds=150., max_hops=8, max_cards=12, sleep=time.sleep,
                 clock=time.monotonic):
        super().__init__()
        self.target = (sector or "").strip().upper()
        if self.target not in SECTORS:
            raise ValueError("sector_unknown: " + str(sector))
        self.settle, self.jump_seconds, self.max_hops, self.max_cards = settle, jump_seconds, max_hops, max_cards
        self.reach = [0., float("inf")]  # the ship's range in LY: at least, under
        self.sleep, self.clock = sleep, clock
        self.folder, self.shots, self.here = None, 0, None
        self.result.update(target=self.target, hops=[])

    def loop(self):
        return {"target": self.target, "hops": list(self.result["hops"]), "here": self.here}

    def keep(self, image, label):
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

    def state_where(self, ship):
        image = ship.capture()
        self.keep(image, "where")
        if station.docked(image):
            return self.fail("docked")  # jumps start in space only
        read = read_sector(image)
        if self.result["hops"]:
            self.here = self.result["hops"][-1]["to"]  # where the last jump went: its top bar read changed
        else:
            # Live 2026-11-29 21 Tiche read "?1TIOHE": no exact match, so every sector looked like a hop.
            self.here = next((name for name in SECTORS if same_sector(read, name)), None) or known_sector(read) or read
        self.decide("where", sector=self.here, read=read, target=self.target)
        if not self.here:
            return self.fail("sector_unread")
        if self.here == self.target:
            self.result.update(state="recorded", reason="arrived", sector=self.here)
            return None
        if len(self.result["hops"]) >= self.max_hops:
            return self.fail("too_many_hops")
        return "hop"

    def open_card(self, ship, sector):
        """Click `sector` on the open map: its jump rows, or None when no card showed."""
        image = ship.capture()
        point = sector_point(image, sector)
        if point is None:
            return None
        ship.click(point[0], point[1], "galaxy_sector")
        self.sleep(self.settle)
        card = ship.capture()
        scale = station.scale_of(card)
        self.keep(card, "card-" + sector.replace(" ", "_"))
        if not card_shown(card, point, scale):
            return None
        rows = jump_rows(card, point, scale)
        if self.here in SECTORS:  # what the card says of the ship's range
            distance = distance_ly(self.here, sector)
            if rows:
                self.reach[0] = max(self.reach[0], distance)
            else:
                self.reach[1] = min(self.reach[1], distance)
        return rows

    def state_hop(self, ship):
        ship.press("N", "galaxy_map")
        self.sleep(self.settle)
        if not map_shown(ship.capture()):
            return self.fail("map_not_shown")
        rows = self.open_card(ship, self.target)
        hop, row = self.target, rows[-1] if rows else None  # in range: the destination's Beacon row
        tried, skipped = [] if row else [self.target], []
        if row is None:
            image = ship.capture()  # the map: Colonial outposts are hops of last resort
            for name in sorted(hops_toward(self.here, self.target), key=lambda name: colonial(image, name)):
                if self.here in SECTORS and distance_ly(self.here, name) >= self.reach[1]:
                    skipped.append(name)  # past a card without rows: out of range
                    continue
                if len(tried) >= self.max_cards:
                    break
                rows = self.open_card(ship, name)
                tried.append(name)
                if rows:
                    hop, row = name, rows[0]  # a hop on the way: its Sector row
                    break
        if row is None:
            self.close_map(ship)
            return self.fail("no_route", here=self.here, tried=tried, reach=list(self.reach))
        ship.click(row[0], row[1], "galaxy_jump")
        self.decide("jump", to=hop, row=row, beacon=hop == self.target, out_of_range=tried[:-1] if hop != self.target else [],
                    skipped=len(skipped), reach=list(self.reach))
        self.sleep(self.settle)
        if map_shown(ship.capture()):
            self.close_map(ship)
        return self.wait_jump(ship, hop)

    def wait_jump(self, ship, hop):
        """Until the top bar names another sector and the hull reads; frames of the way kept."""
        start, last = self.clock(), None
        while self.clock() < start + self.jump_seconds and not ship.canceled():
            self.sleep(3.)
            image = ship.capture()
            seconds = round(self.clock() - start)
            if seconds // 10 != last:
                last = seconds // 10
                self.keep(image, f"jump-{seconds:03d}s")
            self.publish("jumping", to=hop, seconds=seconds)
            read = read_sector(image)
            if reads_as(read, hop, self.here) and ship.field(ship.latest(), "hull_current") is not None:
                self.result["hops"].append({"from": self.here, "to": hop, "seconds": seconds, "read": read})
                self.decide("arrived", sector=hop, read=read, seconds=seconds)
                return "where"
        return self.fail("jump_timeout", to=hop)

    def close_map(self, ship):
        for key in ("N", "Escape"):
            ship.press(key, "galaxy_map_close")
            self.sleep(self.settle)
            if not map_shown(ship.capture()):
                return True
        raise RuntimeError("galaxy_map_left_open")


def run_travel(output, sector, **kwargs):
    options = {key: kwargs.pop(key) for key in ("settle", "jump_seconds", "max_hops", "max_cards", "sleep", "clock")
               if key in kwargs}
    program = Travel(sector, **options)
    program.folder = Path(output) / "frames"
    program.folder.mkdir(parents=True, exist_ok=True)
    # The jump has no hull to read: inputs are gated by the stop file and focus only.
    return run_program(program, output, guard=lambda record: True, **kwargs)
