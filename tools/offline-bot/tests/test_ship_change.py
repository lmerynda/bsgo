"""Ship change (the activity switcher's first leg) against a game scripted from live captures.

Every frame the routine reads is a real 2026-11-24 capture in 51 Bonamist at 2560 x 1440 (packed:
only the regions read): the flight view, the galaxy map and the own sector's card, the arrival
beside the outpost, its selection, the station, and hangar thumbnails with their names.
"""
from pathlib import Path
import time
import unittest

from PIL import Image

import fixture_data  # noqa: F401  restores packed test images first
from bsgo_offline import station
from bsgo_offline.ship_change import run_ship_change
from support import scratch_directory, snapshot
from test_npc_fight import KeyDispatcher

FIXTURES = Path(__file__).parent / "fixtures"
SLOT_FRAMES = {0: "slot-00-raider", 7: "slot-07-advanced-spectre", 11: "slot-11-advanced-hel",
               12: "slot-12-advanced-jormung"}


def load(name):
    with Image.open(FIXTURES / "station" / f"{name}.png") as image:
        return image.convert("RGB")


def near(point, target, reach):
    return abs(point[0] - target[0]) <= reach and abs(point[1] - target[1]) <= reach


class Game:
    """Screens change on the clicks and keys the live game answered; anywhere else nothing happens."""
    def __init__(self, start="flight", hangar_open=False, flying=7147):
        self.state, self.slot, self.commanded, self.captures = start, (14 if hangar_open else None), None, 0
        self.clicks, self.dispatcher, self.keys_seen = [], None, 0
        self.flying = flying  # the hull maximum of the ship flown (Jormung 7147, Hel 5005)
        with Image.open(FIXTURES / "galaxy_map" / "map-bonamist-2560.png") as image:
            self.map = image.convert("RGB")
        self.card = self.map.copy()
        with Image.open(FIXTURES / "galaxy_map" / "bonamist-card-2560-at-1400-650.png") as piece:
            self.card.paste(piece.convert("RGB"), (1400, 650))
        self.blank = Image.new("RGB", (2560, 1440))
        self.slots = [station.point(self.blank, slot, "CENTRE") for slot in station.SLOTS]

    def on_click(self, point):
        self.clicks.append((self.state, tuple(point)))
        state = self.state
        if state == "map" and near(point, (1526, 784), 40):
            self.state = "card"
        elif state == "card" and 1600 <= point[0] <= 1820 and 926 <= point[1] <= 944:
            self.state, self.jumped_at = "jumping", self.captures
        elif state == "arrival" and near(point, (1771, 614), 30):
            self.state = "selected"   # the outpost's name: selected, DOCK shows
        elif state == "selected" and near(point, station.point(self.blank, station.DOCK, "TOP"), 30):
            self.state = "docked"
        elif state == "docked" and near(point, station.point(self.blank, station.HANGAR, "BOTTOM"), 40):
            self.state, self.slot = "hangar", 0
        elif state == "hangar":
            hits = [i for i, slot in enumerate(self.slots) if near(point, slot, 25)]
            if hits:
                self.slot = hits[0]
            elif near(point, station.point(self.blank, station.COMMAND, "CENTRE"), 30):
                self.state = "confirm"
            elif near(point, station.point(self.blank, station.HANGAR, "BOTTOM"), 40):
                self.state = "docked"  # the Hangar button is a toggle
        elif state == "confirm" and near(point, station.point(self.blank, station.OK, "CENTRE"), 25):
            self.state, self.commanded = "commanded", self.slot
        elif state == "commanded" and near(point, station.point(self.blank, station.UNDOCK, "TOP"), 30):
            self.state = "loading"

    def frame(self):
        self.captures += 1
        keys = self.dispatcher.keys if self.dispatcher else []
        for key in keys[self.keys_seen:]:
            if key == "N" and self.state in ("flight", "map", "card"):
                self.state = "map" if self.state == "flight" else "flight"
        self.keys_seen = len(keys)
        if self.state == "jumping" and self.captures - self.jumped_at > 2:
            self.state = "arrival"
        if self.state == "loading" and self.captures > 0:
            frame, self.state = self.blank.copy(), "space"
            return frame
        return {"flight": lambda: load("flight-start"), "map": lambda: self.map.copy(),
                "card": lambda: self.card.copy(), "arrival": lambda: load("arrival"),
                "selected": lambda: load("outpost-selected"), "docked": lambda: load("docked"),
                "hangar": lambda: load(SLOT_FRAMES.get(self.slot, "slot-00-raider")) if self.slot != 14
                else load("hangar-open-surtur"),
                "confirm": lambda: load("docked"), "commanded": lambda: load("docked"),
                "jumping": lambda: self.blank.copy(), "space": lambda: self.blank.copy()}[self.state]()

    def observe(self):
        # The flight HUD's hull reads in space only.
        space = self.state in ("flight", "map", "card", "arrival", "selected", "space")
        return snapshot(hull=self.flying if space else None, hull_max=self.flying if space else None)


class ShipChangeTests(unittest.TestCase):
    def run_change(self, directory, game, ship, timeout=20.):
        def dispatcher(backend, journal):
            game.dispatcher = KeyDispatcher(backend, on_click=game.on_click)
            return game.dispatcher
        cancel = directory / "cancel"
        deadline = time.monotonic() + timeout
        def frame():
            if time.monotonic() > deadline:
                cancel.write_text("test timeout")
            return game.frame()
        return run_ship_change(directory / "run", ship, dispatcher_factory=dispatcher, observe=game.observe,
            frame=frame, configuration={}, profile="test", frame_size=(2560, 1440), cancel_file=cancel,
            scope="synthetic", settle=.01, jump_seconds=2., dock_seconds=2., undock_seconds=5.,
            sleep=lambda seconds: time.sleep(min(seconds, .01)))

    def test_the_outpost_a_lost_ship_comes_back_to_reads_docked_and_flight_does_not(self):
        # Live 2026-11-30, Hatir: chat full of outpost alerts and the daily list open over the station.
        self.assertTrue(station.docked(load("docked-after-loss")))
        # Live 2026-12-03, Hatir: destroyed by a Revenant mid-retreat, combat log open over the
        # station; Auto-mine's stop must read this as the ship lost, not a stop not observed.
        self.assertTrue(station.docked(load("docked-after-revenant")))
        for flying in ("arrival", "flight-start", "outpost-selected"):
            with self.subTest(frame=flying):
                self.assertFalse(station.docked(load(flying)))

    def test_dock_is_offered_only_by_the_white_button_not_a_bright_nebula_behind_it(self):
        # Live 2026-12-02, Hatir: the yellow nebula at the top centre passed for the DOCK button.
        self.assertTrue(station.dock_offered(load("outpost-selected")))
        for flying in ("flight-start", "arrival", "flight-hatir-nebula"):
            with self.subTest(frame=flying):
                self.assertFalse(station.dock_offered(load(flying)))

    def test_from_space_it_jumps_to_the_beacon_docks_and_commands_the_hel(self):
        with scratch_directory() as directory:
            game = Game()
            result = self.run_change(directory, game, "Hel")
            kinds = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertEqual(result["reason"], "ship_changed", kinds)
            self.assertEqual(result["sector"], "51 BONAMIST")
            self.assertEqual([k for k in kinds if k in ("beacon_jump", "outpost_selected", "dock", "ship_found",
                                                        "undocked")],
                             ["beacon_jump", "outpost_selected", "dock", "ship_found", "undocked"])
            self.assertEqual(game.commanded, 11, "the Advanced Hel's thumbnail, not the Advanced Spectre's")
            self.assertEqual(result["steps"], ["beacon_jump", "dock", "ship", "undock"])

    def test_flying_the_wanted_ship_already_it_does_not_dock(self):
        with scratch_directory() as directory:
            game = Game(flying=5005)
            result = self.run_change(directory, game, "Hel")
            self.assertEqual(result["reason"], "ship_already")
            self.assertEqual(game.clicks, [], "no outpost, no dock, no hangar")

    def test_docked_with_the_hangar_open_it_does_not_shut_it(self):
        # Live: the Hangar button is a toggle; a click on it with the hangar open shut it, and all
        # fifteen thumbnail clicks then landed on the station's empty view.
        with scratch_directory() as directory:
            game = Game(start="hangar", hangar_open=True)
            result = self.run_change(directory, game, "Jormung")
            self.assertEqual(result["reason"], "ship_changed")
            self.assertEqual(game.commanded, 12)
            hangar = station.point(game.blank, station.HANGAR, "BOTTOM")
            self.assertFalse([c for c in game.clicks if near(c[1], hangar, 40)], "the Hangar button never clicked")

    def test_a_ship_not_found_in_the_hangar_is_an_auto_stop_with_its_cause(self):
        with scratch_directory() as directory:
            game = Game(start="hangar", hangar_open=True)
            SLOT_FRAMES_BACKUP = dict(SLOT_FRAMES)
            SLOT_FRAMES.pop(11)  # the Hel's thumbnail shows a Raider: no Hel in this hangar
            try:
                result = self.run_change(directory, game, "Hel")
            finally:
                SLOT_FRAMES.update(SLOT_FRAMES_BACKUP)
            self.assertEqual(result["reason"], "ship_not_in_hangar")
            self.assertIsNone(game.commanded, "nothing commanded")
            self.assertEqual(len(game.clicks), len(station.SLOTS), "each thumbnail once, then stop")


if __name__ == "__main__":
    unittest.main()
