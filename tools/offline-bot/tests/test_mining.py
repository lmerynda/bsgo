"""Auto-mine: pick scanned rocks of enabled resources, approach, mine with G, G off after."""
import itertools
import json
from threading import Lock
import threading
import time
import unittest
from unittest.mock import patch

from PIL import Image

from bsgo_offline.mining import run_mining
from bsgo_offline.state import FieldValue, Snapshot
from test_npc_fight import KeyDispatcher
from bsgo_offline.combat_log import combat_log_tab_point
from bsgo_offline.stats import ingest, rewards
from support import ChatScreen, scratch_directory


class Field:
    """Rocks at screen points; a click on one selects it, anywhere else steers.

    Ranges are scaled down (tens of metres) so the flight takes a second: the ship
    flies at 20 m/s after PageUp and stops at PageDown; G mines 2000 HP/s.
    """
    def __init__(self, rocks):
        self.rocks = {point: dict(rock, point=point) for point, rock in rocks.items()}
        self.dispatcher, self.selected, self.hull = None, None, 5005
        self.speed, self.firing, self.clock = 0., False, time.monotonic()
        self.sequence, self.lock, self.steers = itertools.count(1), Lock(), 0

    def on_click(self, point):
        rock = self.rocks.get(tuple(point))
        if rock and rock["hp"] > 0:
            self.selected = rock
        else:
            self.steers += 1

    def observe(self):
        with self.lock:
            now = time.monotonic()
            dt, self.clock = now - self.clock, now
            keys = self.dispatcher.keys if self.dispatcher else []
            throttle = [key for key in keys if key in ("PageUp", "PageDown")]
            self.speed = 20. if throttle and throttle[-1] == "PageUp" else 0.
            firing = keys.count("G") % 2 == 1
            rock = self.selected
            if rock:
                rock["distance"] = max(1., rock["distance"] - self.speed * dt)
                if firing and rock["distance"] <= rock.get("reach", 1e9):
                    rock["hp"] -= 2000 * dt
                if rock["hp"] <= 0:
                    self.selected = rock = None
            values = {"speed": self.speed, "hull_current": self.hull, "hull_max": 5005,
                      "ship_telemetry": {"energy_current": 900, "energy_max": 977},
                      "asteroid_selected": rock is not None}
            if rock:
                values.update(distance=round(rock["distance"]), target_identity=rock["identity"],
                              target_current_hp=max(0, round(rock["hp"])), target_max_hp=5000,
                              selected_scan_resource=rock.get("resource"), selection_track_id=1)
            sequence = next(self.sequence)
            return Snapshot(sequence, 1, sequence, now, now, "test", (2560, 1440),
                            {key: FieldValue(value, now) for key, value in values.items()}, window_id="42:17")


def timeline(directory):
    """Every decision a run made, in order, from its timeline.jsonl (the panel keeps only the last 12)."""
    path = next((directory / "run").rglob("timeline.jsonl"))
    return [row["decision"] for row in map(json.loads, path.read_text(encoding="utf-8").splitlines())
            if "decision" in row]


def rows(field, resources=None):
    return [{"x": p[0], "y": p[1], "area": 500, "resource": r["resource"], "box": [p[0], p[1], p[0]+20, p[1]+20]}
            for p, r in field.rocks.items() if r["hp"] > 0 and (resources is None or r["resource"] in resources)]


class LaserField(Field):
    """Mining lasers on their own keys (2-7): a key toggles its laser, which goes on only at the
    selected rock and only if that rock is in the laser's `reach`; each laser takes 300 HP/s off
    its rock, and a rock's lasers go off when it breaks."""
    def __init__(self, rocks):
        super().__init__(rocks)
        self.lasers, self.seen = {slot: None for slot in range(2, 8)}, 0

    def observe(self):
        with self.lock:
            keys = self.dispatcher.keys if self.dispatcher else []
            for key in keys[self.seen:]:
                if key in ("2", "3", "4", "5", "6", "7"):
                    slot = int(key)
                    rock = self.selected
                    self.lasers[slot] = None if self.lasers[slot] else (
                        rock if rock and slot in rock["reach"] else None)
            self.seen = len(keys)
            now = time.monotonic()
            for slot, rock in self.lasers.items():
                if rock:
                    rock["hp"] -= 300 * (now - self.clock)
            for slot, rock in self.lasers.items():
                if rock and rock["hp"] <= 0:
                    self.lasers[slot] = None
        return super().observe()

    def read_slots(self, image, scale):
        self.observe()
        rock = self.selected
        return {slot: {"active": self.lasers[slot] is not None, "reach": bool(rock and slot in rock["reach"])}
                for slot in range(2, 8)}


class MiningTests(unittest.TestCase):
    def test_idle_lasers_get_a_rock_a_scan_finds_while_the_others_burn(self):
        # Live in Hatir: passes between rocks took 262 of 820 s while every laser sat idle.
        with scratch_directory() as directory:
            field = LaserField({(500, 500): {"identity": "asteroid:hp:5000", "distance": 100, "hp": 4000,
                                             "resource": "Water", "reach": {2, 3}},
                                (900, 300): {"identity": "asteroid:hp:4000", "distance": 90, "hp": 900,
                                             "resource": "Water", "reach": {4, 5, 6, 7}}})
            scanned, lit_when_scanned = {(500, 500)}, []
            def tinted(image, wanted):
                return [row for row in rows(field, wanted) if (row["x"], row["y"]) in scanned]
            def scan(path, stop_when=None, skip=(), **options):
                # The pass finds the second rock; the first, under fire, is left to the lasers.
                lit_when_scanned.append(sorted(slot for slot, rock in field.lasers.items() if rock))
                self.assertIn((500, 500), [tuple(point) for point in skip])
                scanned.add((900, 300))
                row = {"point": [900, 300], "status": "scan_color_observed", "resource": "Water", "distance": 90}
                self.assertTrue(stop_when(row))
                return {"reason": "wanted_rock_scanned", "visible_scan": {"rows": [row]}}
            def dispatcher(backend, journal):
                field.dispatcher = KeyDispatcher(backend, on_click=field.on_click)
                return field.dispatcher
            with patch("bsgo_offline.mining.scanned_rocks", side_effect=tinted):
                result = run_mining(directory / "run", resources=("Water",), dispatcher_factory=dispatcher,
                    observe=field.observe, frame=lambda: Image.new("RGB", (2560, 1440)), pass_runner=scan,
                    configuration={}, profile="test", frame_size=(2560, 1440), cancel_file=directory / "cancel",
                    scope="synthetic", fire_from=120, fire_on=100, stop_at=70, max_target_distance=250,
                    stall_seconds=1, turn_seconds=.05, deceleration=10, roam_distance=170, yield_delay=0,
                    turn_settle=.4, targets=2, laser_slots=(2, 3, 4, 5, 6, 7), read_slots=field.read_slots,
                    scan_every=.5)
            self.assertEqual(result["mined"], {"Water": 2})
            self.assertEqual(lit_when_scanned[0], [2, 3], "the scan ran while the first rock's lasers burned")
            on = [row["slots"] for row in result["loop"]["decisions"] if row["kind"] == "lasers_on"]
            self.assertEqual(on, [[2, 3], [4, 5, 6, 7]])
            mined_at = [row.get("mined_at") for row in result["targets"]]
            self.assertTrue(all(mined_at))

    def test_each_laser_goes_on_a_rock_it_reaches_and_two_rocks_break_together(self):
        # Live in Hatir: G put all six lasers on one rock and only the 2 whose arc held it fired.
        with scratch_directory() as directory:
            field = LaserField({(500, 500): {"identity": "asteroid:hp:5000", "distance": 100, "hp": 900,
                                             "resource": "Tylium", "reach": {2, 3}},
                                (900, 300): {"identity": "asteroid:hp:4000", "distance": 90, "hp": 1800,
                                             "resource": "Water", "reach": {4, 5, 6, 7}}})
            started = time.monotonic()
            result, _ = self.run_mining(directory, field, resources=("Tylium", "Water"), targets=2,
                                        laser_slots=(2, 3, 4, 5, 6, 7), read_slots=field.read_slots)
            self.assertEqual(result["mined"], {"Tylium": 1, "Water": 1})
            # Each laser key once, to turn it on; they went off by themselves as the rocks broke.
            keys = sorted(key for key in field.dispatcher.keys if key != "click")
            self.assertEqual(keys, ["2", "3", "4", "5", "6", "7"])
            self.assertNotIn("G", field.dispatcher.keys)
            on = [row for row in result["loop"]["decisions"] if row["kind"] == "lasers_on"]
            self.assertEqual([sorted(row["slots"]) for row in on], [[2, 3], [4, 5, 6, 7]])
            # Together: 900 HP at 600/s and 1800 HP at 1200/s break within about 1.5 s of each other.
            self.assertLess(time.monotonic() - started, 6)
            self.assertFalse(result["weapons_left_on"])
            # For the stats: when each rock broke, and the sector (no top bar on this blank frame).
            self.assertTrue(all(type(entry.get("mined_at")) is float for entry in result["targets"]))
            self.assertIsNone(result["sector"])

    def test_yields_are_read_later_in_the_volley_not_waited_for(self):
        # Live: reading each yield held the loop 6 s (12 rocks: 69 s) while idle lasers waited.
        with scratch_directory() as directory:
            field = LaserField({(500, 500): {"identity": "asteroid:hp:5000", "distance": 100, "hp": 300,
                                             "resource": "Water", "reach": {2, 3}},
                                (900, 300): {"identity": "asteroid:hp:4000", "distance": 90, "hp": 3000,
                                             "resource": "Water", "reach": {4, 5, 6, 7}}})
            result, _ = self.run_mining(directory, field, resources=("Water",), targets=2, yield_delay=.6,
                                        laser_slots=(2, 3, 4, 5, 6, 7), read_slots=field.read_slots)
            kinds = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertEqual(kinds.count("mined"), 2, "both rocks recorded, each with its yield read")
            self.assertEqual(result["mined"], {"Water": 2})

    def test_a_rock_no_laser_reaches_is_given_up_without_turning_the_ship(self):
        # Live in Hatir: turning in place by big rocks twice cost about 2500 hull.
        with scratch_directory() as directory:
            field = LaserField({(500, 500): {"identity": "asteroid:hp:5000", "distance": 100, "hp": 900,
                                             "resource": "Tylium", "reach": set()}})
            result, _ = self.run_mining(directory, field, targets=1, laser_slots=(2, 3, 4, 5, 6, 7),
                                        read_slots=field.read_slots)
            self.assertEqual(result["targets"][0]["outcome"], "out_of_arcs")
            self.assertNotIn("right", [button for _, button in field.dispatcher.buttons])
            self.assertEqual([key for key in field.dispatcher.keys if key != "click"], [])

    def test_a_rock_is_mined_when_the_slots_stripes_follow_its_selection_late(self):
        # Live 2026-11-27 in Hatir: slots read 0.4 s after the click still showed the last
        # selection's stripes, and five Water rocks laser 5 reached were dropped as out_of_arcs.
        with scratch_directory() as directory:
            field = LaserField({(500, 500): {"identity": "asteroid:hp:5000", "distance": 100, "hp": 600,
                                             "resource": "Water", "reach": {5}}})
            changed = {"rock": None, "at": 0.}
            plain = field.read_slots
            def late_read_slots(image, scale):
                if field.selected is not changed["rock"]:
                    changed.update(rock=field.selected, at=time.monotonic())
                slots = plain(image, scale)
                if time.monotonic() - changed["at"] < .6:  # the last selection's stripes: none reach
                    slots = {slot: dict(state, reach=False) for slot, state in slots.items()}
                return slots
            result, _ = self.run_mining(directory, field, resources=("Water",), targets=1,
                                        laser_slots=(2, 3, 4, 5, 6, 7), read_slots=late_read_slots)
            self.assertEqual(result["mined"], {"Water": 1})
            self.assertEqual(result["targets"][0]["outcome"], "mined")
            self.assertEqual(result["skipped"].get("out_of_arcs", 0), 0)

    def test_the_next_pass_from_this_spot_leaves_the_points_the_last_one_learnt(self):
        # Live: each pass from one spot re-clicked the same empty points and far rocks.
        with scratch_directory() as directory:
            # The pass's Water rock is mined, then the next pass looks from the same spot.
            field = Field({(400, 400): {"identity": "asteroid:hp:4000", "distance": 100, "hp": 900, "resource": "Water"}})
            calls = []
            def scan(path, stop_when=None, **options):
                calls.append(options)
                return {"reason": "visible_pass_complete", "visible_scan": {"rows": [
                    {"point": [100, 100], "status": "selection_unverified"},
                    {"point": [200, 200], "status": "beyond_reach", "distance": 1800},
                    {"point": [300, 300], "status": "already_scanned", "resource": "Tylium", "distance": 500},
                    {"point": [400, 400], "status": "already_scanned", "resource": "Water", "distance": 500}]}}
            def dispatcher(backend, journal):
                field.dispatcher = KeyDispatcher(backend, on_click=field.on_click)
                return field.dispatcher
            with patch("bsgo_offline.mining.scanned_rocks", side_effect=lambda image, wanted: []):
                run_mining(directory / "run", resources=("Water",), dispatcher_factory=dispatcher,
                    observe=field.observe, frame=lambda: Image.new("RGB", (2560, 1440)), pass_runner=scan,
                    configuration={}, profile="test", frame_size=(2560, 1440), cancel_file=directory / "cancel",
                    scope="synthetic", fire_from=120, fire_on=100, stop_at=70, max_target_distance=250,
                    turn_seconds=.05, turn_settle=.4, yield_delay=0, roam_moves=0)
            self.assertEqual(calls[0]["skip"], [])
            self.assertEqual(calls[0]["scan_within"], 4000, "Z out to the scanner reach")
            # The wanted Water rock is not learnt away; the rest are.
            self.assertEqual(calls[1]["skip"], [(100, 100), (200, 200), (300, 300)])

    def test_a_rock_in_firing_range_is_preferred_over_a_farther_one_seen_first(self):
        # Fewer and shorter flights: live in Hatir, flights 1.7-2 km long rammed rocks on the way.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 220, "hp": 900, "resource": "Water"},
                           (900, 500): {"identity": "asteroid:hp:4000", "distance": 90, "hp": 900, "resource": "Water"}})
            result, _ = self.run_mining(directory, field, resources=("Water",), targets=1)
            self.assertEqual(result["targets"][0]["identity"], "asteroid:hp:4000")
            self.assertNotIn("PageUp", field.dispatcher.keys, "no flight: one was in range")

    def test_with_none_in_range_the_nearest_farther_rock_is_flown_to(self):
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 240, "hp": 900, "resource": "Water"},
                           (900, 500): {"identity": "asteroid:hp:4000", "distance": 160, "hp": 1500, "resource": "Water",
                                        "reach": 100}})
            result, _ = self.run_mining(directory, field, resources=("Water",), targets=1)
            entry = result["targets"][0]
            self.assertEqual((entry["identity"], entry["approach"]), ("asteroid:hp:4000", "in_range"))
            self.assertIn("PageUp", field.dispatcher.keys)

    def test_an_approach_brakes_at_brake_at_whatever_the_coast_estimate_says(self):
        # The user: brake at 1 km; live in Hatir, braking by the estimate rammed rocks.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 240, "hp": 1500,
                                        "resource": "Water", "reach": 240}})
            result, _ = self.run_mining(directory, field, resources=("Water",), targets=1, brake_at=200)
            braking = [row for row in result["loop"]["decisions"] if row["kind"] == "braking"]
            self.assertGreaterEqual(braking[0]["distance"], 180, "PageDown at about 200, not at the estimate's 70")
            self.assertEqual(result["targets"][0]["approach"], "in_range")

    def test_a_stop_mid_volley_turns_the_lasers_off_by_their_keys_never_g(self):
        # Live: the off press was refused after a stop, G went instead and four lasers kept firing.
        with scratch_directory() as directory:
            field = LaserField({(500, 500): {"identity": "asteroid:hp:5000", "distance": 100, "hp": 1e9,
                                             "resource": "Tylium", "reach": {2, 3, 6, 7}}})
            original = field.observe
            def stop_once_firing():
                if any(field.lasers.values()):
                    (directory / "cancel").touch()
                return original()
            field.observe = stop_once_firing
            result, _ = self.run_mining(directory, field, laser_slots=(2, 3, 4, 5, 6, 7), read_slots=field.read_slots)
            self.assertEqual(result["reason"], "stopped")
            self.assertNotIn("G", field.dispatcher.keys)
            original()  # the field takes in the last key presses
            self.assertFalse(any(field.lasers.values()), "every laser off")
            self.assertFalse(result["weapons_left_on"])

    def test_a_hull_drop_between_readings_far_apart_still_counts_as_a_hit(self):
        # Live: a collision during a 4 s turn wait fell between two readings 5 s apart.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 1e9,
                                        "resource": "Tylium"}})
            original, reads = field.observe, [0]
            def hit_after_a_pause():
                reads[0] += 1
                if field.dispatcher and "G" in field.dispatcher.keys and reads[0] > 20:
                    time.sleep(.3)
                    field.hull = 2600
                return original()
            field.observe = hit_after_a_pause
            result, _ = self.run_mining(directory, field, hull_window=.2)
            self.assertEqual(result["reason"], "under_attack")

    def test_a_ram_stops_the_flight_and_mining_goes_on(self):
        # Live in Hatir: an approach braked at 998 m at 30 m/s, hit a rock for 2462 ("Asteroid deals
        # 2462 damage to you") and the run retreated at full throttle through the field.
        from test_combat_log import ram_frame
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 60, "hp": 900, "resource": "Tylium"},
                           (900, 500): {"identity": "asteroid:hp:4000", "distance": 240, "hp": 900, "resource": "Tylium"}})
            original, hit = field.observe, [False]
            def ram_on_the_way():
                if field.speed > 0 and not hit[0]:
                    hit[0], field.hull = True, 2600
                return original()
            field.observe = ram_on_the_way
            result, _ = self.run_mining(directory, field, targets=2,
                                        frame=lambda: ram_frame() if hit[0] else Image.new("RGB", (2560, 1440)))
            self.assertTrue(hit[0])
            self.assertEqual(result["reason"], "target_limit_reached")
            self.assertEqual(result["mined"], {"Tylium": 1})
            self.assertEqual(result["skipped"], {"rammed": 1})
            self.assertEqual(result["targets"][1]["approach"], "rammed")
            self.assertTrue(result["final_stop_observed"], "the ship stopped after the ram")
            self.assertIn("rammed", [row["kind"] for row in result["loop"]["decisions"]])

    def test_no_flight_starts_before_the_hull_is_full(self):
        # The user: mine on while the hull regenerates, but do not move until it is full.
        with scratch_directory() as directory:
            field = LaserField({(900, 500): {"identity": "asteroid:hp:4000", "distance": 240, "hp": 900,
                                             "resource": "Tylium", "reach": {2, 3}}})
            field.hull, original, started, full_at, thrust_at = 4000, field.observe, time.monotonic(), [None], [None]
            def regenerating():
                if time.monotonic() - started > 1.5 and field.hull < 5005:
                    field.hull, full_at[0] = 5005, time.monotonic()
                if thrust_at[0] is None and field.dispatcher and "PageUp" in field.dispatcher.keys:
                    thrust_at[0] = time.monotonic()
                return original()
            field.observe = regenerating
            result, _ = self.run_mining(directory, field, targets=1, laser_slots=(2, 3), read_slots=field.read_slots)
            self.assertEqual(result["mined"], {"Tylium": 1})
            self.assertIsNotNone(thrust_at[0])
            self.assertGreaterEqual(thrust_at[0], full_at[0], "thrust only once the hull was full")

    def test_a_field_run_dry_opens_the_galaxy_map_keeps_it_and_closes_it(self):
        # The user resets a mined-out field by a beacon jump from the galaxy map (N).
        from pathlib import Path
        fixtures = Path(__file__).parent / "fixtures" / "galaxy_map"
        with Image.open(fixtures / "map-open-4k.png") as image:
            galaxy = image.convert("RGB")
        with scratch_directory() as directory:
            field = Field({})
            def frame():
                keys = field.dispatcher.keys if field.dispatcher else []
                return galaxy.copy() if keys.count("N") % 2 == 1 else Image.new("RGB", (2560, 1440))
            result, _ = self.run_mining(directory, field, frame=frame, roam_moves=0, map_settle=.05)
            self.assertEqual(result["reason"], "no_targets_in_reach")
            self.assertEqual(field.dispatcher.keys.count("N"), 2, "opened, then closed")
            self.assertTrue((directory / "run" / "mining" / "galaxy-map.png").exists())
            last = [row for row in result["loop"]["decisions"] if row["kind"] == "galaxy_map"]
            self.assertEqual(last[-1]["shown"], True)
            self.assertEqual(last[-1]["closed"], True)

    def test_an_approach_that_keeps_flying_away_is_given_up_after_two_reaims(self):
        # Live in Hatir: five re-aims flew from 1384 m out to 2163 m in 140 s.
        with scratch_directory() as directory:
            field = Field({(900, 500): {"identity": "asteroid:hp:4000", "distance": 240, "hp": 900, "resource": "Tylium"}})
            original = field.observe
            def away():
                snapshot = original()
                rock = field.rocks[(900, 500)]
                rock["distance"] += 3 * field.speed * .05  # the ship's heading never comes round
                return snapshot
            field.observe = away
            result, _ = self.run_mining(directory, field, targets=1, approach_seconds=30)
            reaims = [row for row in result["loop"]["decisions"] if row["kind"] == "reaim"]
            self.assertEqual(len(reaims), 3)
            self.assertEqual(result["targets"][0]["approach"], "not_closing")
            self.assertEqual(result["skipped"], {"not_closing": 1})

    def test_no_rock_for_dry_seconds_ends_the_run_as_a_dry_field(self):
        # Live in Hatir: a spot mined for 75 min gave 0.5 rocks a minute and the run never ended.
        with scratch_directory() as directory:
            field = Field({})
            result, _ = self.run_mining(directory, field, dry_seconds=.5)
            self.assertEqual(result["reason"], "field_dry")
            kinds = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertEqual(kinds[-4:], ["field_dry", "move_on", "galaxy_map", "ended"])

    def test_below_half_the_hull_the_run_waits_for_it_rather_than_ending(self):
        # Live in Hatir: a ram left 2411 of 5005 and the next click ended the run.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 60, "hp": 900, "resource": "Tylium"}})
            field.hull, original, started = 2400, field.observe, time.monotonic()
            def regenerating():
                if time.monotonic() - started > 1.:
                    field.hull = 5005
                return original()
            field.observe = regenerating
            result, _ = self.run_mining(directory, field, targets=1)
            self.assertEqual(result["mined"], {"Tylium": 1})
            self.assertIn("mending", [row["kind"] for row in result["loop"]["decisions"]])

    def test_a_dry_field_without_a_beacon_moves_on_and_mines_on(self):
        # Live in Hatir 2026-11-24..27: 9 of 11 runs that had mined ended field_dry after the beacon
        # jump found no card (Colonial-held, then outpost gone). The user, 2026-11-28: move on in the
        # sector and keep mining.
        with scratch_directory() as directory:
            field = Field({})
            def on_click(point):
                if tuple(point) == (1280, 300) and not field.rocks:  # the move's heading: rocks there
                    field.rocks[(500, 500)] = {"identity": "asteroid:hp:5000", "distance": 60, "hp": 900,
                                               "resource": "Tylium", "point": (500, 500)}
                Field.on_click(field, point)
            result, _ = self.run_mining(directory, field, targets=1, roam_moves=0, move_on_distance=200, move_ons=3,
                                        dispatcher_hook=lambda d: setattr(d, "on_click", on_click))
            kinds = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertEqual(result["mined"], {"Tylium": 1}, kinds)
            moves = [row for row in result["loop"]["decisions"] if row["kind"] == "move_on"]
            self.assertEqual(moves[0]["done"], True)

    def test_moves_on_in_a_row_without_a_rock_end_the_run(self):
        with scratch_directory() as directory:
            field = Field({})
            result, _ = self.run_mining(directory, field, roam_moves=0, move_on_distance=200, move_ons=2)
            moves = [(row["done"], row.get("reason")) for row in result["loop"]["decisions"] if row["kind"] == "move_on"]
            self.assertEqual(moves, [(True, None), (True, None), (False, "moves_without_rock")])
            self.assertEqual(result["reason"], "no_targets_in_reach")

    def test_a_slow_spot_that_still_gives_rocks_is_not_dry(self):
        # The user, 2026-11-28: a run ended 2.3 min after its last rock under the old rule
        # (fewer than 5 rocks in 10 minutes). Only `dry_seconds` with nothing to pick is dry.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 60, "hp": 900, "resource": "Tylium"},
                           (700, 500): {"identity": "asteroid:hp:5001", "distance": 60, "hp": 900, "resource": "Tylium"}})
            result, _ = self.run_mining(directory, field, targets=2, dry_seconds=60)
            self.assertEqual(result["mined"], {"Tylium": 2})
            self.assertNotIn("field_dry", [row["kind"] for row in result["loop"]["decisions"]])

    def test_a_ram_noticed_after_the_approach_waits_for_the_hull_before_the_lasers(self):
        # Live in Hatir: the approach braked "in range", the ram came during the stop, and the
        # first laser key, refused below half the hull, ended the run.
        from test_combat_log import ram_frame
        with scratch_directory() as directory:
            field = LaserField({(900, 300): {"identity": "asteroid:hp:4000", "distance": 240, "hp": 900,
                                             "resource": "Water", "reach": {2, 3}}})
            original, hit, started = field.observe, [None], time.monotonic()
            def ram_while_stopping():
                keys = field.dispatcher.keys if field.dispatcher else []
                if hit[0] is None and "PageDown" in keys:
                    hit[0], field.hull = time.monotonic(), 2300
                elif hit[0] is not None and time.monotonic() - hit[0] > 1.:
                    field.hull = 5005
                return original()
            field.observe = ram_while_stopping
            result, _ = self.run_mining(directory, field, resources=("Water",), targets=1,
                                        laser_slots=(2, 3), read_slots=field.read_slots,
                                        frame=lambda: ram_frame() if hit[0] else Image.new("RGB", (2560, 1440)))
            self.assertEqual(result["mined"], {"Water": 1}, result["reason"])
            kinds = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertLess(kinds.index("mending"), kinds.index("lasers_on"))

    def test_an_approach_at_cruise_speed_pulses_the_throttle(self):
        # Live in Hatir: about one approach in four at full throttle (30 m/s) rammed a rock.
        with scratch_directory() as directory:
            field = LaserField({(900, 500): {"identity": "asteroid:hp:4000", "distance": 240, "hp": 900,
                                             "resource": "Tylium", "reach": {2, 3}}})
            result, _ = self.run_mining(directory, field, targets=1, cruise_speed=15, laser_slots=(2, 3),
                                        read_slots=field.read_slots)
            self.assertEqual(result["mined"], {"Tylium": 1})
            keys = [key for key in field.dispatcher.keys if key in ("PageUp", "PageDown")]
            self.assertGreaterEqual(keys.count("PageUp"), 2, "thrust again after each coast")
            self.assertEqual(result["targets"][0]["approach"], "in_range")

    def test_at_cruise_speed_the_approach_brakes_just_inside_firing_range(self):
        # Live: braked at 999 m at 13.9 m/s and settled at 953 m; at 15 m/s the ship coasts ~45 m,
        # so braking at 1 km cost 300 m of slow flight (78 s an approach).
        with scratch_directory() as directory:
            field = LaserField({(900, 500): {"identity": "asteroid:hp:4000", "distance": 350, "hp": 900,
                                             "resource": "Tylium", "reach": {2, 3}}})
            result, _ = self.run_mining(directory, field, targets=1, cruise_speed=15, laser_slots=(2, 3),
                                        read_slots=field.read_slots, fire_from=240, fire_on=230, stop_at=10,
                                        max_target_distance=400)
            braking = [row for row in result["loop"]["decisions"] if row["kind"] == "braking"]
            self.assertTrue(120 <= braking[0]["distance"] <= 140, braking)

    def test_a_map_left_open_is_closed_at_the_start_though_the_hull_does_not_read(self):
        # Live: the closing N was refused (no hull reading under the map) and the map stayed up.
        from pathlib import Path
        with Image.open(Path(__file__).parent / "fixtures" / "galaxy_map" / "map-open-4k.png") as image:
            galaxy = image.convert("RGB")
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 60, "hp": 900, "resource": "Tylium"}})
            original = field.observe
            def hidden():
                keys = field.dispatcher.keys if field.dispatcher else []
                if keys.count("N") % 2 == 0 and "Escape" not in keys:
                    field.hull = None  # the map covers the HUD
                else:
                    field.hull = 5005
                return original()
            field.observe = hidden
            def frame():
                keys = field.dispatcher.keys if field.dispatcher else []
                closed = keys.count("N") % 2 == 1 or "Escape" in keys
                return Image.new("RGB", (2560, 1440)) if closed else galaxy.copy()
            result, _ = self.run_mining(directory, field, frame=frame, targets=1)
            self.assertEqual(result["mined"], {"Tylium": 1}, result["reason"])
            self.assertEqual(field.dispatcher.keys[0], "N")

    def test_a_dry_field_jumps_to_the_own_sectors_beacon_and_mines_on(self):
        # The user: "when we run out of asteroids we should jump back to the same sector or beacon,
        # that way they reset". The map, the own sector's card and its Beacon row, then new rocks.
        from pathlib import Path
        from bsgo_offline.galaxy_map import beacon_point, sector_point
        fixtures = Path(__file__).parent / "fixtures" / "galaxy_map"
        live = Image.open(fixtures / "map-bonamist-2560.png").convert("RGB")
        hatir = sector_point(live, "HATIR")
        def frame_with(name):
            frame = live.copy()
            with Image.open(fixtures / name) as piece:
                frame.paste(piece.convert("RGB"), (hatir[0] - 70, hatir[1] - 67))
            return frame
        card, bare = frame_with("hatir-card-2560-at-1100-330.png"), frame_with("hatir-no-card-2560-at-1100-330.png")
        scale = 1440 / 1665
        row = beacon_point(card, hatir, scale)
        with scratch_directory() as directory:
            field = Field({})
            state = {"map": False, "card": False, "jumped": False}
            def on_click(point):
                if state["map"] and tuple(point) == hatir:
                    state["card"] = True
                elif state["card"] and tuple(point) == row:
                    state.update(jumped=True, map=False, card=False)
                    field.rocks[(500, 500)] = {"identity": "asteroid:hp:5000", "distance": 60, "hp": 900,
                                               "resource": "Tylium", "point": (500, 500)}
                else:
                    Field.on_click(field, point)
            def frame():
                keys = field.dispatcher.keys if field.dispatcher else []
                state["map"] = not state["jumped"] and keys.count("N") % 2 == 1
                if not state["map"]:
                    return Image.new("RGB", (2560, 1440))
                return card.copy() if state["card"] else bare.copy()
            original = field.observe
            def observe():
                return original()
            field.observe = observe
            from test_npc_fight import KeyDispatcher
            # Live 2026-11-27 the start's read took Hatir for "H?I? ? ??"; the jump reads it again.
            reads = iter(["H?I? ? ??"])
            with patch("bsgo_offline.mining.read_sector", side_effect=lambda image: next(reads, "HATIR")):
                result, _ = self.run_mining(directory, field, frame=frame, targets=1, dry_seconds=.5,
                                            jump_seconds=.1, roam_moves=0,
                                            dispatcher_hook=lambda d: setattr(d, "on_click", on_click))
            self.assertTrue(state["jumped"], [row["kind"] for row in result["loop"]["decisions"]])
            self.assertEqual(result["mined"], {"Tylium": 1})
            jump = [row for row in result["loop"]["decisions"] if row["kind"] == "beacon_jump"]
            self.assertEqual(jump[0]["done"], True)

    def test_after_a_jump_that_gave_no_rock_the_run_does_not_jump_again(self):
        # Live in Hatir: the beacon sat in open space 7 km from the belt; each jump lands there.
        from pathlib import Path
        from bsgo_offline.galaxy_map import beacon_point, sector_point
        fixtures = Path(__file__).parent / "fixtures" / "galaxy_map"
        live = Image.open(fixtures / "map-bonamist-2560.png").convert("RGB")
        hatir = sector_point(live, "HATIR")
        def frame_with(name):
            frame = live.copy()
            with Image.open(fixtures / name) as piece:
                frame.paste(piece.convert("RGB"), (hatir[0] - 70, hatir[1] - 67))
            return frame
        card, bare = frame_with("hatir-card-2560-at-1100-330.png"), frame_with("hatir-no-card-2560-at-1100-330.png")
        scale = 1440 / 1665
        row = beacon_point(card, hatir, scale)
        with scratch_directory() as directory:
            field = Field({})
            state = {"card": False, "jumps": 0, "closed_n": 0}
            def on_click(point):
                if tuple(point) == hatir:
                    state["card"] = True
                elif state["card"] and tuple(point) == row:
                    state.update(card=False, jumps=state["jumps"] + 1)
                else:
                    Field.on_click(field, point)
            def frame():
                keys = field.dispatcher.keys if field.dispatcher else []
                if keys.count("N") % 2 == 0:
                    state["card"] = False
                    return Image.new("RGB", (2560, 1440))
                return card.copy() if state["card"] else bare.copy()
            with patch("bsgo_offline.mining.read_sector", return_value="HATIR"):
                result, _ = self.run_mining(directory, field, frame=frame, dry_seconds=.5, jump_seconds=.1,
                                            roam_moves=0,
                                            dispatcher_hook=lambda d: setattr(d, "on_click", on_click))
            self.assertEqual(state["jumps"], 1, "one jump, then none: the jump gave no rock")
            jumps = [row for row in result["loop"]["decisions"] if row["kind"] == "beacon_jump"]
            self.assertEqual(jumps[-1].get("reason"), "last_jump_gave_no_rock")

    def test_a_map_closed_by_the_sector_click_is_not_opened_again_to_close_it(self):
        # Live 2026-11-27 in Hatir after its outpost retreated: no sector circle, only the ship's arrow
        # there; the click on it closed the map, the close's N opened it again, Escape left it open,
        # and the run ended galaxy_map_left_open.
        from pathlib import Path
        from bsgo_offline.galaxy_map import sector_point
        live = Image.open(Path(__file__).parent / "fixtures" / "galaxy_map" / "map-bonamist-2560.png").convert("RGB")
        hatir = sector_point(live, "HATIR")
        with scratch_directory() as directory:
            field = Field({})
            state = {"clicked_shut": 0}
            def is_open():
                keys = field.dispatcher.keys if field.dispatcher else []
                return (keys.count("N") + state["clicked_shut"]) % 2 == 1
            def on_click(point):
                if is_open() and tuple(point) == hatir:
                    state["clicked_shut"] += 1
                else:
                    Field.on_click(field, point)
            def frame():
                return live.copy() if is_open() else Image.new("RGB", (2560, 1440))
            with patch("bsgo_offline.mining.read_sector", return_value="HATIR"):
                result, _ = self.run_mining(directory, field, frame=frame, dry_seconds=.5, roam_moves=0,
                                            dispatcher_hook=lambda d: setattr(d, "on_click", on_click))
            self.assertIn(result["reason"], ("field_dry", "no_targets_in_reach"), result["reason"])
            self.assertFalse(is_open(), "the map is left closed")
            self.assertEqual(state["clicked_shut"], 2, "the jump's click, then the kept map's click")
            self.assertEqual(field.dispatcher.keys.count("N"), 2, "one N for each look, none to close")

    def test_no_click_goes_while_a_game_dialog_shows(self):
        # Live at the Hatir beacon: a squadron invitation (No / Yes) came up under the clicks.
        from test_dialogs import frame as dialog_frame
        invitation = dialog_frame("squadron-invitation-2560-at-940-560.png")
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 60, "hp": 900, "resource": "Tylium"}})
            started, clicks_while_shown = time.monotonic(), []
            def frame():
                shown = time.monotonic() - started < 1.5
                if shown and field.dispatcher and field.dispatcher.keys.count("click"):
                    clicks_while_shown.append(field.dispatcher.keys.count("click"))
                return invitation.copy() if shown else Image.new("RGB", (2560, 1440))
            result, _ = self.run_mining(directory, field, frame=frame, targets=1)
            self.assertEqual(result["mined"], {"Tylium": 1})
            kinds = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertLess(kinds.index("dialog_open"), kinds.index("picked"))
            self.assertIn("dialog_gone", kinds)
            self.assertTrue((directory / "run" / "mining" / "dialog.png").exists())
            self.assertEqual(clicks_while_shown, [], "no click while the dialog showed")

    def test_with_nothing_in_reach_the_run_flies_to_a_far_rock_a_pass_saw_and_mines_on(self):
        # Live in Hatir: the beacon sat in open space 7 km from the belt; a pass saw rocks out there.
        with scratch_directory() as directory:
            field = LaserField({(900, 300): {"identity": "asteroid:hp:4000", "distance": 400, "hp": 900,
                                             "resource": "Tylium", "reach": {2, 3}}})
            far = {"reason": "visible_pass_complete", "visible_scan": {"rows": [
                {"point": [900, 300], "status": "outside_scanner_range", "distance": 400}]}}
            result, _ = self.run_mining(directory, field, scans=lambda: far, targets=1, roam_moves=0,
                                        laser_slots=(2, 3), read_slots=field.read_slots)
            kinds = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertIn("transit", kinds)
            self.assertEqual(result["mined"], {"Tylium": 1}, kinds)
            end = next(row for row in result["loop"]["decisions"] if row["kind"] == "transit_end")
            self.assertEqual(end["outcome"], "in_range")

    def test_a_scanned_wanted_rock_past_the_pick_range_is_flown_to_before_the_run_ends(self):
        # Live 2026-11-27 in Hatir: three scanned Tylium rocks stood in view at 2.6 km, past the 2 km
        # pick range; transit flew only to unscanned rocks past the scanner, and the run ended
        # no_rocks_in_view with them in sight.
        with scratch_directory() as directory:
            field = LaserField({(900, 300): {"identity": "asteroid:hp:4000", "distance": 400, "hp": 900,
                                             "resource": "Tylium", "reach": {2, 3}}})
            result, _ = self.run_mining(directory, field, targets=1, roam_moves=0,
                                        laser_slots=(2, 3), read_slots=field.read_slots)
            kinds = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertEqual(result["mined"], {"Tylium": 1}, kinds)
            self.assertLess(kinds.index("transit"), kinds.index("lasers_on"))

    def test_after_a_pass_the_far_wanted_rock_with_most_wanted_rocks_around_it_is_flown_to_at_once(self):
        # The user, 2026-11-28: scan more first, then move slightly where there is most to mine. Over
        # 21 runs, 347 rocks at 2-4 km were left unscanned and the ship turned away from them.
        with scratch_directory() as directory:
            field = LaserField({
                (300, 300): {"identity": "asteroid:hp:4100", "distance": 400, "hp": 900, "resource": "Tylium",
                             "reach": {2, 3}},
                (1500, 700): {"identity": "asteroid:hp:4200", "distance": 420, "hp": 900, "resource": "Tylium",
                              "reach": {2, 3}},
                (1520, 710): {"identity": "asteroid:hp:4300", "distance": 430, "hp": 900, "resource": "Tylium",
                              "reach": {2, 3}}})
            result, passes = self.run_mining(directory, field, targets=1, laser_slots=(2, 3),
                                             read_slots=field.read_slots)
            kinds = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertEqual(result["targets"][0]["identity"], "asteroid:hp:4200", "the one with a neighbour, not the nearest")
            self.assertEqual(result["mined"], {"Tylium": 1}, kinds)
            self.assertNotIn("turned", kinds[:kinds.index("transit")])
            self.assertEqual(len(passes), 1, "flown to from the view the pass scanned, long before the field is dry")

    def test_a_wanted_rock_past_the_scanner_reach_is_not_flown_to_at_once(self):
        # A slight move only: tint stays on rocks scanned before, up to the 10 km transit range.
        with scratch_directory() as directory:
            field = LaserField({(300, 300): {"identity": "asteroid:hp:4100", "distance": 400, "hp": 900,
                                             "resource": "Tylium", "reach": {2, 3}}})
            result, _ = self.run_mining(directory, field, targets=1, scan_reach=300,
                                        laser_slots=(2, 3), read_slots=field.read_slots)
            kinds = timeline(directory)
            self.assertNotEqual(kinds[kinds.index("scanned") + 1], "transit", kinds)

    def test_far_rocks_one_view_saw_are_flown_to_before_the_view_turns_away(self):
        # Live in Hatir: views with far rocks came early; the last ones before the dry end had none,
        # and a turned view's points no longer match.
        with scratch_directory() as directory:
            field = LaserField({(900, 300): {"identity": "asteroid:hp:4000", "distance": 400, "hp": 900,
                                             "resource": "Tylium", "reach": {2, 3}}})
            passes = []
            def scans():
                passes.append(1)
                time.sleep(1.1)
                rows = [{"point": [900, 300], "status": "outside_scanner_range", "distance": 400}] if len(passes) == 1 else []
                return {"reason": "visible_pass_complete", "visible_scan": {"rows": rows}}
            result, _ = self.run_mining(directory, field, scans=scans, targets=1, dry_seconds=2.,
                                        laser_slots=(2, 3), read_slots=field.read_slots)
            kinds = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertEqual(result["mined"], {"Tylium": 1}, kinds)
            self.assertLess(kinds.index("transit"), kinds.index("lasers_on"))
            self.assertEqual(len(passes), 1, "flown to from the view that saw it")

    def test_a_window_briefly_over_the_game_is_waited_out(self):
        # Live: RustDesk's window over the game's corner made a capture fail and ended the run.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 60, "hp": 900, "resource": "Tylium"}})
            started = time.monotonic()
            def frame():
                if time.monotonic() - started < 1.:
                    raise RuntimeError("Target client rectangle is occluded at a sampled point (2559, 0)")
                return Image.new("RGB", (2560, 1440))
            result, _ = self.run_mining(directory, field, frame=frame, targets=1, clear_wait=5.)
            self.assertEqual(result["mined"], {"Tylium": 1}, result["reason"])

    def test_a_hull_drop_with_no_ram_line_is_still_an_attack(self):
        with scratch_directory() as directory:
            field = Field({(900, 500): {"identity": "asteroid:hp:4000", "distance": 240, "hp": 900, "resource": "Tylium"}})
            original = field.observe
            def hit_on_the_way():
                if field.speed > 0:
                    field.hull = 2600
                return original()
            field.observe = hit_on_the_way
            result, _ = self.run_mining(directory, field)
            self.assertEqual(result["reason"], "under_attack")

    def run_mining(self, directory, field, *, resources=("Tylium",), scans=None, frame=None, rocks_in_view=True,
                   **kwargs):
        """`rocks_in_view`: a blank fixture frame has no rock cluster to fly to; stand one in
        (the real heading where the frame has one), or None to keep the frame's own."""
        from bsgo_offline.visible_scan_vision import dense_heading
        def heading(image, **options):
            return dense_heading(image, **options) or ({"x": 1280, "y": 300} if rocks_in_view else None)
        with patch("bsgo_offline.mining.dense_heading", side_effect=heading):
            return self._run_mining(directory, field, resources=resources, scans=scans, frame=frame, **kwargs)

    def _run_mining(self, directory, field, *, resources=("Tylium",), scans=None, frame=None, tinted=True,
                    dispatcher_hook=None, **kwargs):
        """Ranges scaled down to tens of metres. A run with nothing left in reach ends there
        (`move_ons` 0) unless a test gives the moves on it is about."""
        passes = []
        def scan(path, stop_when=None, **options):
            passes.append(path)
            return scans() if scans else {"reason": "visible_pass_complete"}
        def dispatcher(backend, journal):
            field.dispatcher = KeyDispatcher(backend, on_click=field.on_click)
            if dispatcher_hook:
                dispatcher_hook(field.dispatcher)
            return field.dispatcher
        with patch("bsgo_offline.mining.scanned_rocks",
                   side_effect=lambda image, wanted: rows(field, wanted) if tinted else []):
            result = run_mining(directory / "run", resources=resources, dispatcher_factory=dispatcher,
                observe=field.observe, frame=frame or (lambda: Image.new("RGB", (2560, 1440))), pass_runner=scan,
                configuration={}, profile="test", cancel_file=directory / "cancel",
                scope="synthetic", stall_seconds=1, turn_seconds=.05, deceleration=10, roam_distance=170,
                **{"fire_from": 120, "fire_on": 100, "stop_at": 70, "max_target_distance": 250,
                   "move_on_distance": 250, "move_ons": 0, "frame_size": (2560, 1440), "yield_delay": 0, "turn_settle": .4, "retreat_seconds": 2, "map_settle": .05,
                   "retreat_calm": .5, **kwargs})
        return result, passes

    def test_the_nearest_wanted_rock_the_scan_found_is_picked_first(self):
        # Live: a Water rock at 477 m ended the pass and the run flew to one at 947 m.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 900, "resource": "Water"},
                           (900, 500): {"identity": "asteroid:hp:4000", "distance": 60, "hp": 900, "resource": "Water"}})
            scanned = [False]
            def scans():
                scanned[0] = True
                return {"reason": "wanted_rock_scanned", "visible_scan": {"rows": [
                    {"point": [500, 500], "status": "scan_color_observed", "resource": "Water", "distance": 110},
                    {"point": [900, 500], "status": "scan_color_observed", "resource": "Water", "distance": 60}]}}
            with patch("bsgo_offline.mining.scanned_rocks",
                       side_effect=lambda image, wanted: rows(field, wanted) if scanned[0] else []):
                passes = []
                def scan(path, stop_when=None, **options):
                    passes.append(path)
                    return scans()
                def dispatcher(backend, journal):
                    field.dispatcher = KeyDispatcher(backend, on_click=field.on_click)
                    return field.dispatcher
                result = run_mining(directory / "run", resources=("Water",), dispatcher_factory=dispatcher,
                    observe=field.observe, frame=lambda: Image.new("RGB", (2560, 1440)), pass_runner=scan,
                    configuration={}, profile="test", frame_size=(2560, 1440), cancel_file=directory / "cancel",
                    scope="synthetic", fire_from=120, fire_on=100, stop_at=70, max_target_distance=250,
                    stall_seconds=1, turn_seconds=.05, deceleration=10, roam_distance=170, yield_delay=0,
                    turn_settle=.4, targets=1)
            self.assertEqual(result["targets"][0]["identity"], "asteroid:hp:4000")

    def test_a_wanted_rock_the_pass_read_is_clicked_where_it_was_though_no_tint_shows(self):
        # Live: a Water rock scanned in range was dropped for a turn, its blue tint unseen.
        with scratch_directory() as directory:
            field = Field({(900, 500): {"identity": "asteroid:hp:4000", "distance": 60, "hp": 900, "resource": "Water"}})
            def scans():
                return {"reason": "wanted_rock_scanned", "visible_scan": {"rows": [
                    {"point": [900, 500], "status": "scan_color_observed", "resource": "Water", "distance": 60}]}}
            result, _ = self._run_mining(directory, field, resources=("Water",), scans=scans, targets=1, tinted=False)
            self.assertEqual(result["targets"][0]["identity"], "asteroid:hp:4000")
            self.assertEqual(result["mined"], {"Water": 1})

    def test_the_wanted_rock_the_pass_left_selected_is_mined_at_once(self):
        with scratch_directory() as directory:
            field = Field({(900, 500): {"identity": "asteroid:hp:4000", "distance": 60, "hp": 900, "resource": "Water"}})
            field.selected = field.rocks[(900, 500)]  # scanned and still selected
            with patch("bsgo_offline.mining.read_selected_marker", return_value=((880, 480, 920, 520), None, "")):
                result, passes = self._run_mining(directory, field, resources=("Water",), targets=1, tinted=False)
            self.assertEqual(passes, [], "no scan pass: the selected rock was enough")
            self.assertEqual(result["mined"], {"Water": 1})

    def test_a_rock_in_range_is_mined_in_place_and_g_goes_off_after(self):
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 900,
                                        "resource": "Tylium"}})
            result, passes = self.run_mining(directory, field, roam_moves=0)
            keys = [key for key in field.dispatcher.keys if key != "click"]
            self.assertEqual(keys, ["G", "G", "N"])  # no thrust: within 1.2 km (scaled) it just fires; N: the galaxy map once dry
            self.assertEqual(result["mined"], {"Tylium": 1})
            self.assertEqual(result["reason"], "no_targets_in_reach")
            self.assertIsNone(result["targets"][0]["yield"], "no combat log line in a blank frame")

    def test_a_run_switches_the_chat_to_combat_log_and_records_what_each_rock_paid(self):
        # Live: the chat sat on Wing and 79 rocks went unread.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 900, "resource": "Water"}})
            chat = ChatScreen("wing", paid=lambda: ("line-water-2834.png",) if field.rocks[(500, 500)]["hp"] <= 0 else ())
            field.on_click = chat.on_click(field.on_click)
            result, _ = self.run_mining(directory, field, frame=chat.frame, frame_size=(3840, 2160),
                                        resources=("Water",), roam_moves=0)
            self.assertEqual(chat.tab_clicks, 1)
            self.assertEqual(result["targets"][0]["yield"], 2834)
            self.assertEqual(result["yield"], {"Water": 2834})
            self.assertEqual(result["rewards"]["tab_at_start"], "wing")
            self.assertEqual(result["rewards"]["tab_after_switch"], "combat_log")
            self.assertEqual(result["rewards"]["totals"], {"Water": 2834})
            ingest(directory, directory / "stats.sqlite")
            self.assertEqual([(row["item"], row["amount"]) for row in rewards(directory / "stats.sqlite")], [("Water", 2834)])

    def test_with_no_chat_row_to_read_nothing_is_clicked_for_it(self):
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 900, "resource": "Tylium"}})
            result, _ = self.run_mining(directory, field, roam_moves=0)
            self.assertNotIn(combat_log_tab_point(Image.new("RGB", (2560, 1440))), [point for point, _ in field.dispatcher.buttons])
            self.assertIsNone(result["rewards"]["tab_at_start"])
            self.assertFalse(result["rewards"]["switched"])
            self.assertFalse(result["weapons_left_on"])
            self.assertTrue(all(result["shutdown"].values()))

    def test_readings_lost_mid_approach_brake_at_once(self):
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 240, "hp": 1500,
                                        "resource": "Tylium"}})
            observe, calls = field.observe, [0]
            def failing():
                calls[0] += 1
                # Healthy until thrust, then nothing readable (live: out of memory).
                return observe() if "PageUp" not in (field.dispatcher.keys if field.dispatcher else []) else None
            field.observe = failing
            started = time.monotonic()
            result, _ = self.run_mining(directory, field, targets=1, approach_seconds=60, stop_timeout=1)
            keys = [key for key in field.dispatcher.keys if key != "click"]
            self.assertEqual(keys[:2], ["PageUp", "PageDown"])
            self.assertEqual(result["targets"][0]["approach"], "readings_lost")
            self.assertLess(time.monotonic() - started, 20, "braked within seconds, not at the deadline")

    def test_a_far_rock_is_approached_firing_from_1k_and_stopped_short(self):
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 200, "hp": 1500,
                                        "resource": "Tylium", "reach": 100}})
            result, _ = self.run_mining(directory, field, targets=1)
            keys = [key for key in field.dispatcher.keys if key != "click"]
            self.assertEqual(keys[:3], ["PageUp", "G", "PageDown"])  # G on while still closing in
            self.assertEqual(keys[-1], "G")
            self.assertIn(((500, 500), "right"), field.dispatcher.buttons, "a right-click on the rock turns to it")
            entry = result["targets"][0]
            self.assertEqual((entry["approach"], entry["outcome"]), ("in_range", "mined"))
            self.assertTrue(result["final_stop_observed"])

    def test_a_steering_click_that_selects_a_station_reselects_the_rock(self):
        # Live: the click beside the rock selected the Cylon Outpost behind it.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 200, "hp": 1500,
                                        "resource": "Tylium", "reach": 100}})
            original = field.on_click
            def station_behind(point):
                original(point)
                if tuple(point) not in field.rocks:
                    field.selected = None  # the station is selected: no asteroid
            field.on_click = station_behind
            result, _ = self.run_mining(directory, field, targets=1)
            entry = result["targets"][0]
            self.assertEqual((entry["approach"], entry["outcome"]), ("in_range", "mined"))

    def test_a_near_pass_is_mined_where_the_ship_stops(self):
        # Live: a rock 1217 m out was passed at 1135 m, and it was dropped.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 140, "hp": 1500,
                                        "resource": "Tylium", "reach": 200, "closest": 125}})
            clicks, original_click, original_observe = [], field.on_click, field.observe
            def record(point):
                clicks.append(tuple(point))
                original_click(point)
            def floor():
                snapshot = original_observe()
                rock = field.rocks[(500, 500)]
                rock["distance"] = max(rock["distance"], rock["closest"])  # it flies past, not into it
                return snapshot
            field.on_click, field.observe = record, floor
            result, _ = self.run_mining(directory, field, targets=1)
            entry = result["targets"][0]
            self.assertEqual((entry["approach"], entry["outcome"]), ("in_range", "mined"))

    def test_a_click_refused_by_the_gate_once_is_sent_again(self):
        # Live: one selecting click was refused (no readable half hull at that
        # instant) and ended a run after five rocks.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 900,
                                        "resource": "Tylium"}})
            original, blanked = field.observe, {"n": 0}
            def unreadable_hull_at_first_click():
                snapshot = original()
                if field.dispatcher and not field.dispatcher.keys and blanked["n"] < 3:
                    blanked["n"] += 1
                    now = snapshot.acquired_at
                    return Snapshot(snapshot.sequence, 1, snapshot.sequence, now, now, "test", (2560, 1440),
                                    {**snapshot.fields, "hull_current": FieldValue(None, now)}, window_id="42:17")
                return snapshot
            field.observe = unreadable_hull_at_first_click
            result, _ = self.run_mining(directory, field, roam_moves=0)
            self.assertEqual(result["mined"], {"Tylium": 1}, result["reason"])

    def test_a_click_refused_with_the_hull_under_half_ends_naming_the_hull(self):
        # Live 2026-11-26 in Hatir: a Colonial player wore the hull to half under the lasers; all
        # three selecting clicks were refused and the run ended 'mining_select_not_delivered',
        # handed over as a code fault.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 900,
                                        "resource": "Tylium"}})
            original, main = field.observe, threading.current_thread()
            def worn_down_when_a_click_goes():
                # The gate reads on the input thread: from its first look, the hull is under half.
                if threading.current_thread() is not main and field.dispatcher:
                    field.hull = 2400
                return original()
            field.observe = worn_down_when_a_click_goes
            result, _ = self.run_mining(directory, field, roam_moves=0, hull_drop=10000, hull_drain=10000)
            self.assertIn("hull_below_half", result["reason"])
            self.assertIn("not_delivered: skipped_dependency", result["reason"])
            self.assertEqual(result["mined"], {})

    def test_a_run_started_before_the_hull_reads_waits_for_it(self):
        # Live 2026-11-22: right after a game restart the hull read nothing until the new
        # window's HUD factor was confirmed, longer than three quick retries.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 900,
                                        "resource": "Tylium"}})
            original, until = field.observe, time.monotonic() + 1.5
            def unread_hull_at_start():
                snapshot = original()
                if time.monotonic() < until:
                    now = snapshot.acquired_at
                    return Snapshot(snapshot.sequence, 1, snapshot.sequence, now, now, "test", (2560, 1440),
                                    {**snapshot.fields, "hull_current": FieldValue(None, now)}, window_id="42:17")
                return snapshot
            field.observe = unread_hull_at_start
            result, _ = self.run_mining(directory, field, roam_moves=0)
            self.assertEqual(result["mined"], {"Tylium": 1}, result["reason"])

    def test_a_ship_moving_at_the_start_brakes_first_and_mines(self):
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 900,
                                        "resource": "Tylium"}})
            original = field.observe
            def coasting():
                # Moving at 14 m/s until the first PageDown.
                snapshot = original()
                if field.dispatcher and "PageDown" in field.dispatcher.keys:
                    return snapshot
                now = snapshot.acquired_at
                return Snapshot(snapshot.sequence, 1, snapshot.sequence, now, now, "test", (2560, 1440),
                                {**snapshot.fields, "speed": FieldValue(14., now)}, window_id="42:17")
            field.observe = coasting
            result, _ = self.run_mining(directory, field, roam_moves=0)
            self.assertEqual(result["mined"], {"Tylium": 1}, result["reason"])
            self.assertEqual(field.dispatcher.keys[0], "PageDown")

    def test_a_start_with_the_speed_unread_presses_page_down_once_and_mines(self):
        # Live 2026-11-26: right after a dashboard restart the speed did not read on a stopped
        # ship; waiting for a 0 ended the run as stop_not_observed.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 900,
                                        "resource": "Tylium"}})
            original, until = field.observe, time.monotonic() + 1.
            def unread_speed_at_start():
                snapshot = original()
                if time.monotonic() < until:
                    now = snapshot.acquired_at
                    return Snapshot(snapshot.sequence, 1, snapshot.sequence, now, now, "test", (2560, 1440),
                                    {**snapshot.fields, "speed": FieldValue(None, now)}, window_id="42:17")
                return snapshot
            field.observe = unread_speed_at_start
            result, _ = self.run_mining(directory, field, roam_moves=0)
            self.assertEqual(result["mined"], {"Tylium": 1}, result["reason"])
            self.assertEqual(field.dispatcher.keys[0], "PageDown")

    def test_one_unreadable_frame_does_not_lose_the_target(self):
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 200, "hp": 1500,
                                        "resource": "Tylium", "reach": 100}})
            original, blinked = field.observe, {"done": False}
            def blink():
                snapshot = original()
                if field.dispatcher and "PageUp" in field.dispatcher.keys and not blinked["done"]:
                    blinked["done"] = True
                    now = snapshot.acquired_at
                    return Snapshot(snapshot.sequence, 1, snapshot.sequence, now, now, "test", (2560, 1440),
                                    {**snapshot.fields, "asteroid_selected": FieldValue(None, now)}, window_id="42:17")
                return snapshot
            field.observe = blink
            result, _ = self.run_mining(directory, field, targets=1, lost_seconds=.3)
            self.assertTrue(blinked["done"])
            self.assertEqual(result["targets"][0]["approach"], "in_range")

    def test_only_enabled_resources_and_a_readable_other_colour_is_skipped(self):
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 900, "resource": "Water"},
                           (900, 500): {"identity": "asteroid:hp:4000", "distance": 110, "hp": 900, "resource": "Tylium"}})
            result, _ = self.run_mining(directory, field, resources=("Water",))
            self.assertEqual(result["mined"], {"Water": 1})
            self.assertGreater(field.rocks[(900, 500)]["hp"], 0, "Tylium left alone")

    def test_hp_not_falling_gives_the_target_up_with_g_off(self):
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 900,
                                        "resource": "Tylium", "reach": 50}})
            result, _ = self.run_mining(directory, field, roam_moves=0)
            self.assertEqual(result["targets"][0]["outcome"], "hp_not_falling")
            self.assertEqual([key for key in field.dispatcher.keys if key == "G"], ["G", "G"])
            self.assertFalse(result["weapons_left_on"])
            skip = next(row for row in result["loop"]["decisions"] if row["kind"] == "skipped")
            self.assertEqual((skip["step"], skip["outcome"]), ("mining", "hp_not_falling"))

    def test_a_hull_below_half_turns_the_weapons_off_and_ends(self):
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 1e9,
                                        "resource": "Tylium"}})
            original = field.observe
            def hit():
                snapshot = original()
                if field.dispatcher and field.dispatcher.keys.count("G"):
                    field.hull = 2400
                return snapshot
            field.observe = hit
            # Both fall watches quiet: the half-hull floor ends the run.
            result, _ = self.run_mining(directory, field, hull_drop=10000, hull_drain=10000)
            self.assertIn("hull_below_half_while_mining", result["reason"])
            self.assertEqual(field.dispatcher.keys.count("G"), 2)
            self.assertFalse(result["weapons_left_on"])

    def test_hull_falling_fast_ends_the_run_as_an_attack(self):
        # Live: a player took the hull from 5005 to 0 in 40 s while the run flew on.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 1e9,
                                        "resource": "Tylium"}})
            original = field.observe
            def hit():
                if field.dispatcher and field.dispatcher.keys.count("G"):
                    field.hull = max(3000, field.hull - 60)
                return original()
            field.observe = hit
            result, _ = self.run_mining(directory, field)
            self.assertEqual(result["reason"], "under_attack")
            self.assertEqual(field.dispatcher.keys.count("G"), 2, "lasers off")
            self.assertGreater(field.hull, 2502, "ended before the half-hull floor")
            # The user: retreat, not sit still. No enemy marker seen, so no turn: full throttle on.
            keys = [key for key in field.dispatcher.keys if key != "click"]
            self.assertEqual(keys[keys.index("PageUp"):], ["PageUp", "PageDown"], "thrust, then the cleanup brakes")
            self.assertIn("retreated", [row["kind"] for row in result["loop"]["decisions"]])
            self.assertTrue(result["final_stop_observed"])
            # What the ship was doing: its latest clicks and speed readings ride on the threat.
            threat = next(row for row in result["loop"]["decisions"] if row["kind"] == "threat")
            self.assertEqual(threat["speeds"][-1]["speed"], 0.)
            self.assertIn("mining_select", [row["reason"] for row in threat["clicks"]])

    def test_a_slow_hull_fall_counts_as_an_attack_too(self):
        # Live in Hatir: a Phantom Maul's 12-40 per hit never made 200 in 4 s; the run mined on
        # to half the hull and the retreat came too late.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 1e9,
                                        "resource": "Tylium"}})
            original = field.observe
            def hit():
                if field.dispatcher and field.dispatcher.keys.count("G"):
                    field.hull = max(3000, field.hull - 4)
                return original()
            field.observe = hit
            result, _ = self.run_mining(directory, field)
            self.assertEqual(result["reason"], "under_attack")
            self.assertGreater(field.hull, 4400, "at about 400 lost, long before half")

    def test_the_retreat_turns_toward_the_edge_away_from_the_enemy(self):
        from bsgo_offline.mining import turn_edge
        self.assertEqual(turn_edge((2560, 1440), {"x": 900, "y": 500}), (1997, 533))
        self.assertEqual(turn_edge((2560, 1440), {"x": 1900, "y": 1300}), (563, 533))
        self.assertEqual(turn_edge((2560, 1440), None), (1997, 533), "no enemy seen: the right side")

    def test_a_retreat_turns_until_the_label_is_out_of_view_and_as_far_again_then_flies_clear(self):
        # Live in Hatir: retreats that flew toward a mirror point closed on a platform from
        # 3183 m to 1416 m, where it fired. Away means turned round, and far enough.
        with scratch_directory() as directory:
            field = Field({})
            seen = {"looks": 0}
            def marker(image, scale):
                turns = [b for b in field.dispatcher.buttons if b[1] == "right"] if field.dispatcher else []
                # In view (and in range) until two turn clicks; never seen again behind the ship.
                return [{"x": 1500, "y": 900, "distance": 1950, "colour": "yellow"}] if len(turns) < 2 else []
            with patch("bsgo_offline.mining.enemy_markers", side_effect=marker):
                result, _ = self.run_mining(directory, field, roam_moves=1, retreat_seconds=60, yellow_resumes=0)
            self.assertEqual(result["reason"], "hostile_near: yellow enemy at 1950 m")
            turns = [point for point, button in field.dispatcher.buttons if button == "right"]
            self.assertEqual(turns, [(563, 533)] * 4, "out of view after 2, then 2 more, all on the far side")
            retreated = next(row for row in result["loop"]["decisions"] if row["kind"] == "retreated")
            # Out of view is not out of reach: on until 2000 + 500 - 1950 = 550 m flown (20 m/s here).
            self.assertGreaterEqual(retreated["travelled_m"], 550)
            self.assertLess(retreated["seconds"], 60)

    def test_a_player_label_in_range_ends_the_run(self):
        from PIL import ImageDraw
        with scratch_directory() as directory:
            field = Field({})
            def frame():
                image = Image.new("RGB", (2560, 1440))
                return image
            with patch("bsgo_offline.mining.enemy_markers",
                       return_value=[{"x": 900, "y": 500, "distance": 449, "colour": "blue"}]):
                result, _ = self.run_mining(directory, field, frame=frame, roam_moves=1)
            self.assertEqual(result["reason"], "hostile_near: blue enemy at 449 m")
            # The user: retreat. Right-clicks near the edge away from the enemy, then full
            # throttle until it is out of range and the hull holds; then brake.
            self.assertIn(((1997, 533), "right"), field.dispatcher.buttons)
            keys = [key for key in field.dispatcher.keys if key != "click"]
            self.assertEqual(keys[-2:], ["PageUp", "PageDown"])
            self.assertIn("retreated", [row["kind"] for row in result["loop"]["decisions"]])
            # The frame the stop was judged on is kept beside the report, with the labels found.
            kept = directory / "run" / "mining"
            with Image.open(kept / "threat.png") as threat:
                self.assertEqual(threat.size, (2560, 1440))
            self.assertEqual(json.loads((kept / "threat.json").read_text())["markers"][0]["distance"], 449)

    def test_a_player_sitting_still_beyond_close_range_does_not_stop_the_run(self):
        with scratch_directory() as directory:
            field = Field({})
            still = [{"x": 56, "y": 878, "distance": 2849, "colour": "blue"}]
            with patch("bsgo_offline.mining.enemy_markers", return_value=still):
                result, _ = self.run_mining(directory, field, roam_moves=1)
            self.assertNotIn("hostile_near", result["reason"])

    def test_a_yellow_enemy_within_platform_range_stops_the_run_sitting_still(self):
        # The user: "We should not move closer than 2k to the platform or we will be attacked".
        with scratch_directory() as directory:
            field = Field({})
            still = [{"x": 56, "y": 878, "distance": 1949, "colour": "yellow"}]
            with patch("bsgo_offline.mining.enemy_markers", return_value=still):
                result, _ = self.run_mining(directory, field, roam_moves=1)
            self.assertEqual(result["reason"], "hostile_near: yellow enemy at 1949 m")
            self.assertIn("retreated", [row["kind"] for row in result["loop"]["decisions"]])

    def test_after_retreating_from_a_yellow_label_the_run_mines_on(self):
        # Live in Hatir: a stationary interdiction platform's label ended a run that was mining 1
        # rock a minute.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 60, "hp": 900, "resource": "Tylium"}})
            started = time.monotonic()
            def labels(image, scale):
                return [{"x": 56, "y": 878, "distance": 1892, "colour": "yellow"}] \
                    if time.monotonic() - started < 1.5 else []
            with patch("bsgo_offline.mining.enemy_markers", side_effect=labels):
                result, _ = self.run_mining(directory, field, targets=1, threat_every=.05)
            self.assertEqual(result["mined"], {"Tylium": 1})
            kinds = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertLess(kinds.index("retreated"), kinds.index("picked"))
            self.assertEqual([row.get("resumed") for row in result["loop"]["decisions"] if row["kind"] == "threat"], [1])
            self.assertTrue(result["final_stop_observed"])

    def test_the_selected_rocks_gold_label_is_not_a_yellow_enemy(self):
        # Live in Hatir: the game draws the selected rock's bracket and distance in gold; the
        # run mining it ended as "yellow enemy at 3066 m" with "ASTEROID 3065" on the card.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 6000,
                                        "resource": "Tylium"}})
            seen = []
            def marker(image, scale):
                rock = field.selected
                seen.append(rock is not None)
                return [{"x": 500, "y": 520, "distance": round(rock["distance"]) + 1, "colour": "yellow"}] if rock else []
            with patch("bsgo_offline.mining.enemy_markers", side_effect=marker):
                result, _ = self.run_mining(directory, field, roam_moves=1, threat_every=.1)
            self.assertGreaterEqual(seen.count(True), 2, "the watch looked while the rock was selected")
            self.assertNotIn("hostile_near", result["reason"])

    def test_a_yellow_enemy_beyond_platform_range_does_not_stop_the_run(self):
        # Live in Hatir: platforms at 2.8-3.5 km never fired; the user puts the line at 2 km.
        with scratch_directory() as directory:
            field = Field({})
            far = [{"x": 56, "y": 878, "distance": 3463, "colour": "yellow"}]
            with patch("bsgo_offline.mining.enemy_markers", return_value=far):
                result, _ = self.run_mining(directory, field, roam_moves=1)
            self.assertNotIn("hostile_near", result["reason"])

    def test_the_gap_to_a_label_follows_the_angle_between_them(self):
        from bsgo_offline.mining import gap
        marker = {"x": 1280, "y": 700, "distance": 3600}
        self.assertAlmostEqual(gap((2560, 1440), (1280, 700), 1000, marker), 2600, "straight at it")
        # A quarter of a 60-degree view apart: 15 degrees.
        self.assertAlmostEqual(gap((2560, 1440), (1920, 700), 1000, marker), 2646.8, places=1)

    def test_a_far_rock_toward_a_platform_is_not_flown_to(self):
        with scratch_directory() as directory:
            field = Field({(900, 500): {"identity": "asteroid:hp:4000", "distance": 160, "hp": 1500,
                                        "resource": "Water", "reach": 100}})
            # Beyond platform_range, so no stop; but the rock lies under 2 km from it.
            platform = [{"x": 950, "y": 500, "distance": 2100, "colour": "yellow"}]
            with patch("bsgo_offline.mining.enemy_markers", return_value=platform):
                result, _ = self.run_mining(directory, field, resources=("Water",), roam_moves=1)
            self.assertNotIn("hostile_near", result["reason"])
            self.assertGreaterEqual(result["skipped"]["by_platform"], 1)
            self.assertEqual(result["targets"], [])
            self.assertNotIn("PageUp", field.dispatcher.keys, "no flight toward the platform")
            self.assertIn("platform_ahead", [row["kind"] for row in result["loop"]["decisions"]])

    def test_a_far_rock_away_from_a_platform_is_flown_to(self):
        with scratch_directory() as directory:
            field = Field({(900, 500): {"identity": "asteroid:hp:4000", "distance": 160, "hp": 1500,
                                        "resource": "Water", "reach": 100}})
            platform = [{"x": 950, "y": 500, "distance": 5000, "colour": "yellow"}]
            with patch("bsgo_offline.mining.enemy_markers", return_value=platform):
                result, _ = self.run_mining(directory, field, resources=("Water",), targets=1)
            self.assertEqual(result["targets"][0]["approach"], "in_range")

    def test_a_still_player_the_ship_flies_toward_does_not_stop_the_run(self):
        # Live: a run flying to a rock past a parked enemy retreated at 1196 m.
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 200, "hp": 1500,
                                        "resource": "Tylium", "reach": 100}})
            looks = iter([[{"x": 56, "y": 878, "distance": d, "colour": "blue"}] for d in range(1400, 800, -40)])
            def marker(image, scale):
                # Nearer only while the ship flies; the same while it is stopped.
                return next(looks, [{"x": 56, "y": 878, "distance": 820, "colour": "blue"}]) if field.speed else \
                    [{"x": 56, "y": 878, "distance": 1400, "colour": "blue"}]
            with patch("bsgo_offline.mining.enemy_markers", side_effect=marker):
                result, _ = self.run_mining(directory, field, targets=1)
            self.assertNotIn("hostile_near", result["reason"])

    def test_an_enemy_closing_in_stops_the_run_even_beyond_close_range(self):
        with scratch_directory() as directory:
            field = Field({})
            looks = iter([[{"x": 56, "y": 878, "distance": d, "colour": "blue"}] for d in (2900, 2700, 2500)])
            with patch("bsgo_offline.mining.enemy_markers",
                       side_effect=lambda image, scale: next(looks, [])):
                result, _ = self.run_mining(directory, field, roam_moves=1)
            self.assertEqual(result["reason"], "hostile_near: blue enemy at 2700 m")

    def test_an_enemy_on_one_look_only_does_not_stop_the_run(self):
        # Live: one misread label (a yellow "3915" read as 391 m) stopped a run.
        with scratch_directory() as directory:
            field = Field({})
            looks = iter([[{"x": 900, "y": 500, "distance": 391, "colour": "yellow"}]])
            with patch("bsgo_offline.mining.enemy_markers", side_effect=lambda image, scale: next(looks, [])):
                result, _ = self.run_mining(directory, field, roam_moves=1)
            self.assertNotIn("hostile_near", result["reason"])
            self.assertFalse((directory / "run" / "mining" / "threat.png").exists())

    def test_a_stop_while_mining_still_turns_g_off(self):
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 1e9,
                                        "resource": "Tylium"}})
            original = field.observe
            def stop_once_firing():
                if field.dispatcher and field.dispatcher.keys.count("G") == 1:
                    (directory / "cancel").touch()
                return original()
            field.observe = stop_once_firing
            result, _ = self.run_mining(directory, field)
            self.assertEqual(field.dispatcher.keys.count("G"), 2)
            self.assertTrue(result["cancel_requested"])
            self.assertFalse(result["weapons_left_on"])


class MiningRoamTests(unittest.TestCase):
    run_mining = MiningTests.run_mining
    _run_mining = MiningTests._run_mining

    def test_nothing_in_reach_flies_toward_the_rocks_and_mines_what_it_finds(self):
        with scratch_directory() as directory:
            field = Field({})
            arrivals = {"count": 0}
            def scan():
                # The second view, after one move, has a scanned Tylium rock in range.
                if field.dispatcher and "PageUp" in field.dispatcher.keys and not field.rocks:
                    field.rocks[(500, 500)] = {"identity": "asteroid:hp:5000", "distance": 110, "hp": 900,
                                               "resource": "Tylium", "point": (500, 500)}
                return {"reason": "visible_pass_complete"}
            result, passes = self.run_mining(directory, field, scans=scan, targets=1, roam_moves=2)
            keys = [key for key in field.dispatcher.keys if key != "click"]
            self.assertEqual(keys, ["PageUp", "PageDown", "G", "G"])
            self.assertEqual((result["moves"], result["mined"]), (1, {"Tylium": 1}))
            self.assertTrue(result["final_stop_observed"])
            # The panel's decision graph replays the same story, ending on the reason.
            decisions = result["loop"]["decisions"]
            self.assertEqual([row["kind"] for row in decisions],
                             ["no_scanned_rock", "scanned", "turn_failed", "none_after_scan", "roamed", "no_scanned_rock",
                              "scanned", "picked", "mined", "ended"])
            self.assertEqual(decisions[2]["reason"], "view_did_not_change", "a blank view never changes: move instead")
            self.assertEqual(decisions[7]["resource"], "Tylium")
            self.assertEqual(decisions[-1]["reason"], "target_limit_reached")
            self.assertEqual((result["loop"]["step"], result["loop"]["target"]), ("ended", None))

    def test_no_rock_cluster_in_view_ends_the_run_instead_of_flying_ahead(self):
        # Live: three blind moves took the ship from 4 to 5.2 km off the nearest rock.
        with scratch_directory() as directory:
            field = Field({})
            result, _ = self.run_mining(directory, field, roam_moves=3, rocks_in_view=False)
            self.assertEqual(result["reason"], "no_rocks_in_view")
            self.assertNotIn("PageUp", field.dispatcher.keys)
            self.assertEqual(result["moves"], 0)
            # Before giving up it tried to pitch up (live: the rocks sat above the view):
            # a right-click near the top centre, which in this still view changed nothing.
            (x, y), button = field.dispatcher.buttons[-1]
            self.assertEqual((button, x), ("right", 1280))
            self.assertLess(y, 400)
            kinds = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertEqual(kinds[-3:], ["turn_failed", "galaxy_map", "ended"])
            self.assertIn("none_after_scan", kinds)

    def test_pitch_point_is_empty_space_above_or_below_the_ship(self):
        from bsgo_offline.visible_scan_vision import pitch_point
        dark = Image.new("RGB", (3840, 2160))
        self.assertEqual(pitch_point(dark), {"x": 1920, "y": 360})
        self.assertEqual(pitch_point(dark, up=False), {"x": 1920, "y": 1440})
        bright = Image.effect_noise((3840, 2160), 120).convert("RGB")
        self.assertIsNone(pitch_point(bright), "no empty space to click: no pitch")

    def test_a_bright_view_turns_toward_darker_sky_before_scanning(self):
        # Live: before a white-blue nebula the rock card's range went unreadable mid-approach.
        from PIL import ImageDraw
        with scratch_directory() as directory:
            field = Field({})
            def frame():
                image = Image.new("RGB", (2560, 1440), (150, 160, 180))
                if field.steers:  # turned: dark space now
                    image = Image.new("RGB", (2560, 1440), (10, 10, 14))
                ImageDraw.Draw(image).rectangle((0, 0, 900, 1440), fill=(40, 42, 50))  # darker sky on the left
                return image
            result, passes = self.run_mining(directory, field, frame=frame, roam_moves=0)
            kinds = timeline(directory)
            self.assertEqual(kinds[:3], ["no_scanned_rock", "darker_view", "turned"])
            self.assertLess(field.dispatcher.buttons[0][0][0], 900, "the click turns toward the darker side")
            self.assertEqual(field.dispatcher.buttons[0][1], "right", "a right-click sets the stopped ship's heading")
            self.assertTrue(passes, "then it scans")

    def test_a_bright_card_area_alone_turns_toward_darker_sky(self):
        # Live: the view read 36 while the card's text sat on a bright rock (103) and failed.
        from PIL import ImageDraw
        with scratch_directory() as directory:
            field = Field({})
            def frame():
                image = Image.new("RGB", (2560, 1440), (10, 10, 14))
                if not field.steers:
                    ImageDraw.Draw(image).rectangle((600, 0, 1100, 220), fill=(200, 205, 210))  # rock behind the card
                ImageDraw.Draw(image).rectangle((1900, 300, 2000, 400), fill=(22, 22, 26))
                return image
            result, _ = self.run_mining(directory, field, frame=frame, roam_moves=0)
            self.assertIn("darker_view", timeline(directory))

    def test_a_turn_held_by_the_target_camera_drops_the_selection_and_turns_again(self):
        # Live, in empty sky the turn left the view as it was, twice, and the run ended.
        from PIL import ImageDraw
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 9000, "hp": 900,
                                        "resource": "Tylium"}})
            field.selected = field.rocks[(500, 500)]  # far, unscanned: only holds the camera
            def frame():
                keys = field.dispatcher.keys if field.dispatcher else []
                freed = "C" in keys
                image = Image.new("RGB", (2560, 1440))
                if freed and field.steers >= 2:  # the camera moves once the selection is gone
                    ImageDraw.Draw(image).rectangle((300, 600, 700, 800), fill=(200, 200, 200))
                return image
            original = field.observe
            def observe():
                if field.dispatcher and "C" in field.dispatcher.keys:
                    field.selected = None
                return original()
            field.observe = observe
            result, _ = self._run_mining(directory, field, frame=frame, roam_moves=0, tinted=False)
            kinds = [d["kind"] for d in result["loop"]["decisions"]]
            self.assertIn("selection_dropped", kinds)
            self.assertIn("turned", kinds)

    def test_looks_all_around_before_moving(self):
        # The user: rocks are everywhere, so moving costs more than turning to the next view.
        from PIL import ImageDraw
        with scratch_directory() as directory:
            field = Field({})
            def frame():
                # Each turn click shows another view; the third turn brings the first one back.
                image = Image.new("RGB", (2560, 1440))
                ImageDraw.Draw(image).rectangle((200 + 500 * (field.steers % 3), 500, 500 + 500 * (field.steers % 3), 700),
                                                fill=(200, 200, 200))
                return image
            scanned = {"reason": "visible_pass_complete", "visible_scan": {"rows": [
                {"status": "scan_color_observed"}, {"status": "already_scanned"}, {"status": "outside_scanner_range",
                                                                                  "distance": 4500}]}}
            result, passes = self.run_mining(directory, field, frame=frame, scans=lambda: scanned, roam_moves=0,
                                             turn_settle=2.)
            self.assertEqual([row["kind"] for row in result["loop"]["decisions"]],
                             ["no_scanned_rock", "scanned", "turned"] * 3 + ["move_on", "galaxy_map", "ended"])
            turns = [row for row in result["loop"]["decisions"] if row["kind"] == "turned"]
            self.assertEqual([row["around"] for row in turns], [False, False, True], "the first view came back")
            self.assertEqual(result["loop"]["spot"], {"turns": 3, "scanned": 6}, "two scanned rocks in each view")
            self.assertEqual((len(passes), result["moves"], field.steers), (3, 0, 3))
            self.assertNotIn("PageUp", field.dispatcher.keys, "no thrust while looking around")

    def test_a_move_heads_for_a_cluster_picked_by_the_given_choice(self):
        with scratch_directory() as directory:
            field, seen = Field({}), {}
            def heading(image, choose):
                seen["choose"] = choose
                return {"x": 900, "y": 400, "rocks": 4}
            pick = lambda clusters: clusters[0]
            with patch("bsgo_offline.mining.dense_heading", side_effect=heading):
                result, _ = self._run_mining(directory, field, roam_moves=1, choose=pick)
            self.assertIs(seen["choose"], pick)
            self.assertEqual(result["roams"][0]["heading"], {"x": 900, "y": 400, "rocks": 4, "kind": "random_rocks"})

    def test_the_stop_after_a_move_waits_for_the_game_to_be_in_front(self):
        # Live: focus left during a roam; PageDown went at once and the dispatcher refused it.
        with scratch_directory() as directory:
            field, away = Field({}), {"polls": 0, "stop_sent_while_away": False}
            def focused():
                if field.dispatcher and "PageUp" in field.dispatcher.keys and away["polls"] < 3:
                    away["polls"] += 1
                    away["stop_sent_while_away"] |= "PageDown" in field.dispatcher.keys
                    return False
                return True
            result, _ = self.run_mining(directory, field, roam_moves=1, focused=focused)
            self.assertEqual(away["polls"], 3)
            self.assertFalse(away["stop_sent_while_away"], "PageDown waited until the game was back")
            self.assertIn("PageDown", field.dispatcher.keys)
            self.assertTrue(result["final_stop_observed"])

    def test_g_off_after_a_stop_waits_for_the_game_to_be_in_front(self):
        with scratch_directory() as directory:
            field = Field({(500, 500): {"identity": "asteroid:hp:5000", "distance": 110, "hp": 1e9,
                                        "resource": "Tylium"}})
            original, away = field.observe, {"polls": 0}
            def stop_once_firing():
                if field.dispatcher and field.dispatcher.keys.count("G") == 1:
                    (directory / "cancel").touch()  # the stop click on the panel takes the focus
                return original()
            field.observe = stop_once_firing
            def focused():
                if (directory / "cancel").exists() and away["polls"] < 2:
                    away["polls"] += 1
                    return False
                return True
            result, _ = self.run_mining(directory, field, focused=focused)
            self.assertEqual(field.dispatcher.keys.count("G"), 2)
            self.assertEqual(away["polls"], 2)
            self.assertFalse(result["weapons_left_on"])

    def test_a_pass_cut_short_by_a_view_change_scans_again_before_roaming(self):
        with scratch_directory() as directory:
            field, reasons = Field({}), iter(["view_changed_restart_scan", "visible_pass_complete"])
            result, passes = self.run_mining(directory, field, roam_moves=0,
                                             scans=lambda: {"reason": next(reasons)})
            self.assertEqual((len(passes), result["moves"]), (2, 0))
            self.assertEqual(result["reason"], "no_targets_in_reach")

    def test_a_refused_pass_is_retried_not_taken_as_an_empty_view(self):
        with scratch_directory() as directory:
            field = Field({})
            reasons = iter(["fresh_stopped_scene_with_half_hull_required", "visible_pass_complete"])
            result, passes = self.run_mining(directory, field, roam_moves=0,
                                             scans=lambda: {"reason": next(reasons)})
            self.assertEqual((len(passes), result["moves"]), (2, 0))

    def test_empty_moves_in_a_row_move_on_and_moves_on_without_a_rock_end_the_run(self):
        # The user, 2026-11-28: keep mining in the sector; stop only after moves on in a row found no rock.
        with scratch_directory() as directory:
            field = Field({})
            result, passes = self.run_mining(directory, field, roam_moves=2, move_ons=1)
            # Two empty moves, a move on, two more empty moves, and the second move on is refused.
            self.assertEqual((result["reason"], result["moves"], len(passes)), ("no_targets_in_reach", 5, 6))
            moves_on = [row for row in map(json.loads, next((directory / "run").rglob("timeline.jsonl"))
                        .read_text(encoding="utf-8").splitlines()) if row.get("decision") == "move_on"]
            self.assertEqual([(row["done"], row.get("reason")) for row in moves_on],
                             [(True, None), (False, "moves_without_rock")])
            self.assertTrue(result["final_stop_observed"])


class MiningControllerTests(unittest.TestCase):
    def test_start_needs_only_a_resource_not_a_still_scene(self):
        # The user: starting should be dead simple. A moving ship at half hull starts: the run
        # brakes and mends itself.
        from bsgo_offline.manual_assist import ManualAssistController
        from support import drained, snapshot
        from test_manual_scan_toggle import wait_for
        with scratch_directory() as directory:
            row, calls = snapshot(speed=14, hull=2600), []
            def runner(name, **kwargs):
                calls.append((name, kwargs["assessment"].get("resources")))
                return drained()
            runner.supports_auto_mine = True
            controller = ManualAssistController(directory, snapshot_provider=lambda: row,
                                                runner=runner, clock=lambda: row.acquired_at + .1)
            self.assertIs(controller.actions_snapshot()["routines"]["auto_mine"]["ready"], True)
            for chosen in (None, [], ["Gold"]):
                refused = controller.start_action("auto_mine", {"resources": chosen})
                self.assertEqual(refused["reason"], "mining_resources_required")
            self.assertTrue(controller.start_action("auto_mine", {"resources": ["Water", "Water"]})["accepted"])
            wait_for(lambda: calls)
            self.assertEqual(calls, [("auto_mine", ["Water"])])
            self.assertTrue(controller.close())


if __name__ == "__main__":
    unittest.main()
