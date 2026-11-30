"""Travel by galaxy-map hops against a game scripted from the live 2026-11-24 trip Bonamist ->
Muninn -> Hatir at 2560 x 1440: Hatir's card from Bonamist (no jump rows: out of range), Muninn's
(Sector and Beacon rows), Hatir's from Muninn, and each sector's top bar on arrival ("H?IR": at
this size Hatir's A and T read as one glyph)."""
from pathlib import Path
import time
import unittest

from PIL import Image

import fixture_data  # noqa: F401  restores packed test images first
from bsgo_offline.galaxy_map import SECTORS, distance_ly, jump_rows, sector_point
from bsgo_offline.travel import run_travel
from support import scratch_directory, snapshot
from test_npc_fight import KeyDispatcher

MAP = Path(__file__).parent / "fixtures" / "galaxy_map"
CARDS = {("51 BONAMIST", "HATIR"): ("travel-card-hatir-out-of-range", (1100, 270, 1560, 560)),
         ("51 BONAMIST", "MUNINN"): ("travel-card-muninn", (1350, 450, 1810, 740)),
         ("MUNINN", "HATIR"): ("travel-card-hatir-from-muninn", (1100, 270, 1560, 560))}
BARS = {"51 BONAMIST": "flight-bonamist-top-bar-2560", "MUNINN": "flight-muninn-top-bar-2560",
        "HATIR": "flight-hatir-top-bar-2560"}


def load(name):
    with Image.open(MAP / f"{name}.png") as image:
        return image.convert("RGB")


class Galaxy:
    """N opens the map; a click on a sector opens its card as seen from here; a click on one of its
    jump rows jumps there (two captures of tunnel, then the new sector's top bar)."""
    def __init__(self, here="51 BONAMIST", reach=CARDS, elsewhere=False):
        """`elsewhere`: every other sector's click opens Hatir's out-of-range card beside it."""
        self.here, self.reach, self.elsewhere = here, reach, elsewhere
        self.opened = []
        self.map_open, self.card, self.jumping, self.dispatcher, self.keys_seen = False, None, 0, None, 0
        self.map = load("map-bonamist-2560")
        self.jumps, self.paid_rows = [], []

    def view(self):
        frame = self.map.copy()
        if self.card in [sector for here, sector in self.reach if here == self.here]:
            name, box = self.reach[(self.here, self.card)]
            frame.paste(load(name).crop(box), box[:2])
        elif self.card:  # Hatir's out-of-range card, cut 52 x 78 px left of and above its click
            x, y = sector_point(self.map, self.card)
            frame.paste(load("travel-card-hatir-out-of-range").crop((1100, 270, 1560, 560)), (x - 52, y - 78))
        return frame

    def on_click(self, point):
        if not self.map_open:
            return
        if self.card:
            rows = jump_rows(self.view(), sector_point(self.map, self.card), 1440 / 1665)
            hit = [i for i, row in enumerate(rows) if abs(point[0] - row[0]) < 60 and abs(point[1] - row[1]) < 8]
            if hit:
                self.jumps.append((self.here, self.card, "beacon" if hit[0] == len(rows) - 1 else "sector"))
                self.here, self.jumping, self.map_open, self.card = self.card, 3, False, None
                return
        for sector in SECTORS:
            target = sector_point(self.map, sector)
            if abs(point[0] - target[0]) <= 8 and abs(point[1] - target[1]) <= 8:
                self.opened.append(sector)
                self.card = sector if (self.here, sector) in self.reach or self.elsewhere else None
                return

    def frame(self):
        keys = self.dispatcher.keys if self.dispatcher else []
        for key in keys[self.keys_seen:]:
            if key in ("N", "Escape"):
                self.map_open, self.card = (key == "N" and not self.map_open), None
        self.keys_seen = len(keys)
        if self.jumping:
            self.jumping -= 1
            return Image.new("RGB", (2560, 1440))  # the jump tunnel: no top bar
        return self.view() if self.map_open else load(BARS[self.here])

    def observe(self):
        return snapshot(hull=None if self.jumping else 5005)


class TravelTests(unittest.TestCase):
    def travel(self, directory, galaxy, sector, timeout=20.):
        def dispatcher(backend, journal):
            galaxy.dispatcher = KeyDispatcher(backend, on_click=galaxy.on_click)
            return galaxy.dispatcher
        cancel = directory / "cancel"
        deadline = time.monotonic() + timeout
        def frame():
            if time.monotonic() > deadline:
                cancel.write_text("test timeout")
            return galaxy.frame()
        return run_travel(directory / "run", sector, dispatcher_factory=dispatcher, observe=galaxy.observe,
            frame=frame, configuration={}, profile="test", frame_size=(2560, 1440), cancel_file=cancel,
            scope="synthetic", settle=.01, jump_seconds=3., sleep=lambda seconds: time.sleep(min(seconds, .01)))

    def test_hatir_out_of_range_is_reached_through_muninn_and_its_beacon(self):
        with scratch_directory() as directory:
            galaxy = Galaxy()
            result = self.travel(directory, galaxy, "HATIR")
            self.assertEqual(result["reason"], "arrived", [d["kind"] for d in result["loop"]["decisions"]])
            # A hop on the way takes the cheaper Sector row; the destination its Beacon row.
            self.assertEqual(galaxy.jumps, [("51 BONAMIST", "MUNINN", "sector"), ("MUNINN", "HATIR", "beacon")])
            self.assertEqual([hop["to"] for hop in result["hops"]], ["MUNINN", "HATIR"])
            self.assertEqual(result["hops"][-1]["read"], "H?IR")
            self.assertFalse(galaxy.map_open, "the map closed behind each jump")

    def test_already_there_it_jumps_nowhere(self):
        with scratch_directory() as directory:
            galaxy = Galaxy(here="MUNINN")
            result = self.travel(directory, galaxy, "MUNINN")
            self.assertEqual(result["reason"], "arrived")
            self.assertEqual(galaxy.jumps, [])

    def test_no_sector_in_range_is_an_auto_stop_with_no_route(self):
        with scratch_directory() as directory:
            reach = {("51 BONAMIST", "HATIR"): CARDS[("51 BONAMIST", "HATIR")]}  # only out-of-range cards
            galaxy = Galaxy(reach=reach)
            result = self.travel(directory, galaxy, "HATIR")
            self.assertEqual(result["reason"], "no_route")
            self.assertEqual(galaxy.jumps, [])
            self.assertFalse(galaxy.map_open)

    def test_a_short_range_ship_never_opens_a_sector_as_far_as_one_out_of_range(self):
        # Live 2026-11-30 a Jormung (~10 LY) failed Hatir -> 47 Tartalon: four guessed hops, all out
        # of range. Now every sector on the way may be tried, nearest the target first, but a card
        # without jump rows rules out every sector at least as far from here.
        with scratch_directory() as directory:
            galaxy = Galaxy(reach={("51 BONAMIST", "HATIR"): CARDS[("51 BONAMIST", "HATIR")]}, elsewhere=True)
            result = self.travel(directory, galaxy, "HATIR")
            self.assertEqual(result["reason"], "no_route")
            self.assertEqual(galaxy.jumps, [])
            self.assertEqual(galaxy.opened[0], "HATIR")
            far = [distance_ly("51 BONAMIST", name) for name in galaxy.opened[1:]]
            self.assertGreaterEqual(len(far), 2, galaxy.opened)
            self.assertEqual(far, sorted(far, reverse=True), "each card opened is nearer than every one before")
            self.assertEqual(len(far), len(set(far)), galaxy.opened)
            self.assertLessEqual(len(galaxy.opened), 13, "a card budget per hop")
            self.assertFalse(galaxy.map_open)

    def test_a_sector_never_measured_is_refused_before_any_input(self):
        with scratch_directory() as directory, self.assertRaises(ValueError):
            self.travel(directory, Galaxy(), "NOWHERE")


if __name__ == "__main__":
    unittest.main()
