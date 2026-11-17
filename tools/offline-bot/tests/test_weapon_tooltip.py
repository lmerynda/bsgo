"""Weapon tooltips and the start-up loadout read.

Fixtures keep the tooltip panels of two 4K frames from 2026-10-29: the rockets'
(Type F1(M) 'Hounder' Heavy Missile Battery) and a gun's (Type E2(M) 'Crippler'
Heavy Cannon). Values read off by eye.
"""
import fixture_data  # noqa: F401  restores packed test images first
from pathlib import Path
import unittest
from unittest.mock import patch

from PIL import Image

from bsgo_offline.loadout import gun_optimal, laser_slots, mining_ranges, read_loadout, rocket_range, rocket_salvo
from bsgo_offline.weapon_tooltip import ranges, read_tooltip
from test_npc_fight import KeyDispatcher
from test_spectris_farm import Scene
from support import scratch_directory

ROOT = Path(__file__).resolve().parent / "fixtures" / "hud_scale"


def image(name):
    with Image.open(ROOT / name) as opened:
        return opened.convert("RGB")


class TooltipTests(unittest.TestCase):
    def test_the_rockets_tooltip_has_a_range_and_no_optimal_range(self):
        stats = read_tooltip(image("oct29-4k-tooltip-heavy-missile.png"))
        self.assertEqual(ranges(stats), (2688.89, None))
        self.assertEqual((stats["Range"], stats["Reload"], stats["Firing Arc"]), ([200., 2688.89], [9.], [180.]))

    def test_the_cannons_tooltip_has_its_optimal_range(self):
        stats = read_tooltip(image("oct29-4k-tooltip-heavy-cannon.png"))
        self.assertEqual(ranges(stats), (2000., 1271.11))
        self.assertEqual((stats["Damage"], stats["Accuracy"], stats["Reload"]), ([66.11, 132.22], [137.5], [4.8]))

    def test_no_tooltip_reads_as_none(self):
        self.assertIsNone(read_tooltip(image("oct29-4k-card-over-asteroid.png")))


class LoadoutTests(unittest.TestCase):
    def test_each_slot_is_hovered_and_read_and_nothing_is_pressed(self):
        with scratch_directory() as directory:
            scene = Scene({})
            def dispatcher(backend, journal):
                scene.dispatcher = KeyDispatcher(backend, on_click=scene.on_click)
                return scene.dispatcher
            missile = {"Range": [200., 2688.89]}
            cannon = {"Range": [0., 2000.], "Optimal Range": [1271.11]}
            reads = [missile, missile, missile, cannon, cannon, missile, missile, missile]
            with patch("bsgo_offline.loadout.read_tooltip", side_effect=reads), \
                    patch("bsgo_offline.loadout.time.sleep"):
                weapons = read_loadout(directory / "run", dispatcher_factory=dispatcher, observe=scene.observe,
                    frame=lambda: Image.new("RGB", (3840, 2160)), configuration={}, profile="test",
                    frame_size=(3840, 2160), cancel_file=directory / "cancel", scope="synthetic")
            self.assertEqual(weapons[1], {"range": 2688.89, "optimal": None, "damage": None, "reload": None})
            self.assertEqual(weapons[4], {"range": 2000., "optimal": 1271.11, "damage": None, "reload": None})
            self.assertEqual(scene.dispatcher.keys, [], "hovers only: no click, no key")
            self.assertEqual(rocket_range(weapons, 2680), 2688.89)
            self.assertEqual(gun_optimal(weapons), 1271.11)

    def test_the_rockets_minimum_damage_and_reload_come_from_their_tooltips(self):
        # Live in Gemino (rocket tooltip): Damage 55 - 150, Reload 9 s; lasers in 1 and 8 don't count.
        weapons = {1: {"range": 2000., "optimal": 1320., "damage": 30., "reload": 1.},
                   2: {"range": 2688.89, "optimal": None, "damage": 55., "reload": 9.},
                   3: {"range": 2750., "optimal": None, "damage": 60., "reload": 8.},
                   8: {"range": 2000., "optimal": 1320., "damage": 30., "reload": 1.}}
        self.assertEqual(rocket_salvo(weapons, 1., 1.), (55., 9.))
        self.assertEqual(rocket_salvo({}, 55., 9.), (55., 9.), "nothing read: the defaults")

    def test_a_tooltip_read_also_gives_damage_and_reload(self):
        stats = read_tooltip(image("oct29-4k-tooltip-heavy-missile.png"))
        self.assertEqual((stats["Damage"], stats["Reload"]), ([55., 150.], [9.]))

    def test_a_laser_whose_optimal_line_went_unread_does_not_shorten_the_rockets(self):
        # The loadout read live in Gemino: "Nothing to fire at" with targets at 2750 m.
        weapons = {1: {"range": 2000., "optimal": 1320.}, 2: {"range": 2688.89, "optimal": None},
                   3: {"range": 2750., "optimal": None}, 4: {"range": 2750., "optimal": None},
                   5: {"range": 2688.89, "optimal": None}, 6: {"range": 2750., "optimal": None},
                   7: {"range": 2688.89, "optimal": None}, 8: {"range": 2000., "optimal": None}}
        self.assertEqual(laser_slots(weapons), (1, 8))
        self.assertEqual(rocket_range(weapons, None), 2750.)

    def test_a_tooltip_read_without_its_range_is_tried_again(self):
        # Live: most slots read once with no Range line, and the rocket range fell back to its default.
        with scratch_directory() as directory:
            scene = Scene({})
            def dispatcher(backend, journal):
                scene.dispatcher = KeyDispatcher(backend, on_click=scene.on_click)
                return scene.dispatcher
            missile = {"Range": [200., 2688.89]}
            reads = [{"Reload": [9.]}] + [missile] * 8  # slot 1 twice, then slots 2-8
            with patch("bsgo_offline.loadout.read_tooltip", side_effect=reads),                     patch("bsgo_offline.loadout.time.sleep"):
                weapons = read_loadout(directory / "run", dispatcher_factory=dispatcher,
                    observe=scene.observe, frame=lambda: Image.new("RGB", (3840, 2160)), configuration={},
                    profile="test", frame_size=(3840, 2160), cancel_file=directory / "cancel", scope="synthetic")
            self.assertEqual(weapons[1], {"range": 2688.89, "optimal": None, "damage": None, "reload": None})

    def test_laser_slots_are_the_ones_with_an_optimal_range(self):
        weapons = {1: {"range": 2688.89, "optimal": None}, 2: {"range": 1595., "optimal": 816.67},
                   5: {"range": 1595., "optimal": 816.67}, 3: {"range": None, "optimal": None}}
        self.assertEqual(laser_slots(weapons), (2, 5))

    def test_mining_fires_from_most_of_the_reach_and_flies_only_past_it(self):
        self.assertEqual(mining_ranges({}), {"fire_from": 1200., "fire_on": 1000., "stop_at": 700.})
        # Fire from 85% of the reach (never less than the optimal range); fly in only past it.
        self.assertEqual(mining_ranges({4: {"range": 1595., "optimal": 817.}}),
                         {"fire_from": 1355.8, "fire_on": 694.4, "stop_at": 490.2})
        self.assertEqual(mining_ranges({4: {"range": 900., "optimal": 880.}}),
                         {"fire_from": 880., "fire_on": 748., "stop_at": 528.})
        self.assertEqual(mining_ranges({4: {"range": 3000., "optimal": 2500.}, 1: {"range": 2700., "optimal": None}}),
                         {"fire_from": 1900., "fire_on": 1000., "stop_at": 700.})


if __name__ == "__main__":
    unittest.main()
