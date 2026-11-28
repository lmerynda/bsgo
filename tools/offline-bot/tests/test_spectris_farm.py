"""Spectris farm: platforms on both sides get their side's rockets, then small drones."""
import itertools
import json
from threading import Lock
import time
import unittest
from unittest.mock import patch

from PIL import Image

from bsgo_offline.spectris_farm import SpectrisFarm, run_spectris_farm
from bsgo_offline.state import FieldValue, Snapshot
from bsgo_offline.trace import iter_trace_events
from test_npc_fight import KeyDispatcher
from test_spectris_vision import image
from support import ChatScreen, scratch_directory

SIDE_OF_SLOT = {**dict.fromkeys("1234", "left"), **dict.fromkeys("5678", "right")}


def result_seen(directory):
    """Whether the run has written a reward line yet."""
    path = directory / "run" / "rewards.jsonl"
    return path.exists() and '"amount"' in path.read_text(encoding="utf-8")


class Scene:
    """Targets at screen points, each on one side of the parked ship.

    A click on a target's marker selects it; anywhere else steers (counted).
    A slot key locks that slot on the selected target if it is on the slot's
    side; each locked slot does `dps` damage per second; dead targets free their
    slots. A second press of a slot key toggles it off. F locks every rocket slot on the
    selection; with `flight` set, rockets already in flight at the old target keep landing
    on it for that long. With `f_toggles`, F while rockets fire turns them all off instead.
    """
    def __init__(self, targets, *, dps=600., hull=5005):
        self.targets = {point: dict(t, point=point, hp=t["max_hp"]) for point, t in targets.items()}
        self.dispatcher, self.selected, self.hull, self.steers = None, None, hull, 0
        self.slots = {}          # slot key -> target
        self.landing = []        # (slot key, target, until): rockets still flying at a target left behind
        self.seen_keys, self.clock = 0, time.monotonic()
        self.hud_scale = 1.0
        self.sequence, self.lock = itertools.count(1), Lock()

    def on_click(self, point):
        if tuple(point) == getattr(self, "repair_point", None):
            self.repairs = getattr(self, "repairs", 0) + 1
            self.hull = getattr(self, "repair_to", self.hull)
            return
        target = self.targets.get(tuple(point))
        if target and target["hp"] > 0:
            self.selected = target
        else:
            self.steers += 1

    def tick(self):
        now = time.monotonic()
        dt, self.clock = now - self.clock, now
        keys = self.dispatcher.keys if self.dispatcher else []
        for key in keys[self.seen_keys:]:
            if key == "C":
                self.selected = None
            elif key == "F" and self.selected:
                # Fire All Missiles: every rocket slot locks on the selected target.
                rockets = getattr(self, "rocket_keys", "123678")
                if getattr(self, "f_toggles", False) and any(slot in self.slots for slot in rockets):
                    for slot in rockets:
                        self.slots.pop(slot, None)
                    continue
                for slot in rockets:
                    old = self.slots.get(slot)
                    if old is not None and old is not self.selected and getattr(self, "flight", 0):
                        self.landing.append((slot, old, now + self.flight))
                    self.slots[slot] = self.selected
            elif key in SIDE_OF_SLOT:
                if key in self.slots:
                    del self.slots[key]
                elif self.selected and self.selected["side"] == SIDE_OF_SLOT[key]:
                    self.slots[key] = self.selected
        self.seen_keys = len(keys)
        for key, target in list(self.slots.items()):
            if target.get("crosses_at") and now >= target["crosses_at"]:
                target["side"] = "right"
            if target["side"] == SIDE_OF_SLOT[key]:  # a slot hits only what is on its side
                target["hp"] -= target.get("dps", 600.) * dt / 3
                target["hit"] = True
            if target["hp"] <= 0:
                target["hp"] = 0
                del self.slots[key]
        for landing in list(self.landing):
            key, target, until = landing
            if now >= until or target["hp"] <= 0:
                self.landing.remove(landing)
            elif target["side"] == SIDE_OF_SLOT[key]:
                target["hp"] = max(0, target["hp"] - target.get("dps", 600.) * dt / 3)
        for target in self.targets.values():
            if target.get("hit") and target["hp"] > 0 and target.get("fires_back"):
                self.hull -= target["fires_back"] * dt  # hit, it shoots back until it dies
        if self.selected and self.selected["hp"] <= 0:
            self.selected = None
        self.hull -= getattr(self, "hull_loss", 0.) * dt  # an attacker the farm has not hit yet

    def observe(self):
        with self.lock:
            self.tick()
            now = time.monotonic()
            target = self.selected
            card = ({"present": True, "kind": None, "current_hp": round(target["hp"]), "max_hp": target["max_hp"],
                     "distance": None if target.get("range_unread") else target.get("distance", 2500)}
                    if target else {"present": None})
            # Before `hull_unread_until` (monotonic) the hull reads nothing, as before the HUD factor is confirmed.
            # From `hull_gone_at` on the HUD is gone (the game lost its server, say).
            unread = now < getattr(self, "hull_unread_until", 0) or now >= getattr(self, "hull_gone_at", float("inf"))
            values = {"hull_current": None if unread else self.hull, "hull_max": None if unread else 5005,
                      "selected_target": card,
                      "hud_scale": {"scale": self.hud_scale}}
            sequence = next(self.sequence)
            return Snapshot(sequence, 1, sequence, now, now, "test", (2650, 1883),
                            {key: FieldValue(value, now) for key, value in values.items()}, window_id="42:17")

    def markers(self, image, scale, colour="yellow", *, diagnostics=None):
        with self.lock:
            return [{"x": p[0], "y": p[1], "distance": t.get("label_distance", t.get("distance", 2500)), "label": None}
                    for p, t in self.targets.items()
                    if t["hp"] > 0 and not t.get("hidden") and t.get("colour", "yellow") == colour]

    def squad(self, image, scale=None):
        """Squadmates' target buttons: a target with `squad_slot` shows one at its point."""
        with self.lock:
            return {"buttons": [{"slot": t["squad_slot"], "point": list(p)} for p, t in self.targets.items()
                                if t.get("squad_slot") and t["hp"] > 0], "reason": None}

    def slot_states(self, image, scale):
        with self.lock:
            self.tick()
            side = self.selected["side"] if self.selected else None
            lit = getattr(self, "lit", set())  # slots another weapon keeps outlined (the lasers)
            tinted = getattr(self, "tinted", False)  # the red damage tint: no slot reads gold
            return {slot: {"active": str(slot) in self.slots or slot in lit,
                           "in_arc": not tinted and side is not None and (slot in (4, 5) or SIDE_OF_SLOT[str(slot)] == side)}
                    for slot in range(1, 9)}


class SpectrisFarmTests(unittest.TestCase):
    def farm(self, directory, scene, *, stop_when=None, timeout=8., view=None, **kwargs):
        def dispatcher(backend, journal):
            scene.dispatcher = KeyDispatcher(backend, on_click=scene.on_click)
            return scene.dispatcher
        cancel = directory / "cancel"
        def check():
            if stop_when and stop_when(scene) or time.monotonic() > deadline:
                cancel.write_text("stop")
        chat = kwargs.pop("chat", None)
        if chat:
            scene.on_click = chat.on_click(scene.on_click)
        def frame():
            check()
            if chat:
                return chat.frame()
            return view if view is not None else Image.new("RGB", (2650, 1883))
        def observe():
            check()  # a state that captures nothing still ends on time
            return scene.observe()
        deadline = time.monotonic() + timeout
        with patch("bsgo_offline.spectris_farm.hostile_markers", side_effect=scene.markers), \
                patch("bsgo_offline.spectris_farm.slot_states", side_effect=scene.slot_states),                 patch("bsgo_offline.spectris_farm.read_squad_targets", side_effect=scene.squad):
            return run_spectris_farm(directory / "run", dispatcher_factory=dispatcher, observe=observe,
                frame=frame, configuration={}, profile="test", frame_size=view.size if view is not None else (3840, 2160) if chat else (2650, 1883),
                cancel_file=cancel,
                scope="synthetic", **{"look_interval": .1, "relook": .2, "poll": .1, "settle": .05, "stall_seconds": 1., **kwargs})

    def test_a_farm_switches_the_chat_to_combat_log_and_records_what_a_kill_paid(self):
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 800, "side": "left"}})
            chat = ChatScreen("wing", paid=lambda: ("line-titanium-8826.png",) if scene.targets[(900, 1300)]["hp"] <= 0 else ())
            result = self.farm(directory, scene, chat=chat, platforms=False,
                               stop_when=lambda s: s.targets[(900, 1300)]["hp"] <= 0 and result_seen(directory))
            self.assertEqual(chat.tab_clicks, 1)
            self.assertEqual(scene.steers, 0)
            self.assertEqual(result["rewards"]["totals"], {"Titanium": 8826})

    def test_platforms_get_only_launcher_four_left_and_five_right(self):
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250, "side": "left", "distance": 2990, "dps": 6000.},
                           (1700, 1400): {"max_hp": 1250, "side": "right", "distance": 2930, "dps": 6000.}})
            result = self.farm(directory, scene, drones=False, rocket_range=2750.,
                               platform_ranges={4: 2750., 5: 2688.89}, timeout=2.5)
            keys = [key for key in scene.dispatcher.keys if key != "click"]
            self.assertEqual(sorted(keys), ["4", "5"])
            self.assertNotIn("F", keys)
            self.assertEqual(scene.steers, 0)
            self.assertTrue(all(result["shutdown"].values()))
            journal = directory / "run" / "spectris_farm" / "timeline.jsonl"
            decisions = [json.loads(line) for line in journal.read_text(encoding="utf-8").splitlines()]
            self.assertEqual([(row["side"], row["slot"]) for row in decisions
                              if row["decision"] == "platform_fired"], [("left", 4), ("right", 5)])
            self.assertEqual(result["counts"]["platforms"], 2)

    def test_each_platform_uses_its_launchers_range_with_the_ship_bonus(self):
        with scratch_directory() as directory:
            left, right = (900, 1300), (1700, 1400)
            scene = Scene({left: {"max_hp": 1250, "side": "left", "distance": 3000, "dps": 6000.},
                           right: {"max_hp": 1250, "side": "right", "distance": 2960}})
            result = self.farm(directory, scene, drones=False, rocket_range=2750.,
                               platform_ranges={4: 2750., 5: 2688.89}, timeout=2.)
            self.assertEqual(result["loop"]["limits"]["rocket_range"], 3025.)
            self.assertEqual(result["loop"]["limits"]["platform_ranges"], {"left": 3025., "right": 2957.78})
            keys = [key for key in scene.dispatcher.keys if key != "click"]
            self.assertEqual(keys, ["4"])
            self.assertEqual(scene.targets[left]["hp"], 0)
            self.assertEqual(scene.targets[right]["hp"], 1250)

    def test_a_drone_past_tooltip_range_is_eligible_with_the_ship_bonus(self):
        with scratch_directory() as directory:
            drone = (1500, 1100)
            scene = Scene({drone: {"max_hp": 800, "side": "right", "distance": 3000}})
            result = self.farm(directory, scene, platforms=False, rocket_range=2750.,
                               stop_when=lambda s: s.targets[drone]["hp"] <= 0)
            self.assertIn("F", scene.dispatcher.keys)
            self.assertEqual(result["counts"]["drones"], 1)

    def test_platforms_down_are_counted_and_a_small_drone_comes_next_not_a_strong_one(self):
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250, "side": "left", "dps": 6000., "distance": 2295},
                           (1300, 1000): {"max_hp": 3000, "side": "right", "distance": 2461},
                           (1500, 1100): {"max_hp": 800, "side": "right", "distance": 2380}})
            result = self.farm(directory, scene, stop_when=lambda s: s.targets[(1500, 1100)]["hp"] <= 0)
            self.assertEqual(scene.targets[(1300, 1000)]["hp"], 3000, "the strong drone is never fired at")
            strong = [d for d in result["loop"]["decisions"] if d["kind"] == "drone_too_strong"]
            self.assertTrue(strong and strong[0]["max_hp"] == 3000 and strong[0]["limit"] == 1000)
            self.assertEqual(result["counts"]["platforms"], 1)
            kinds = [d["kind"] for d in result["loop"]["decisions"]]
            self.assertIn("drone_fired", kinds)
            self.assertEqual(scene.steers, 0)

    def test_a_drone_that_takes_no_damage_is_noted_but_never_toggled_off(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "dps": 0.}})
            result = self.farm(directory, scene, timeout=2.5, platforms=False)
            keys = [key for key in scene.dispatcher.keys if key != "click"]
            self.assertEqual(keys, ["F"], "on once; never pressed again")
            self.assertEqual(result["counts"]["stalled"], 1)

    def test_only_the_spots_own_two_platforms_are_fired_at(self):
        # Live: a third platform at 3409 m on the right got rockets once the right one was down.
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250, "side": "left", "distance": 2295, "dps": 6000.},
                           (1700, 1400): {"max_hp": 1250, "side": "right", "distance": 2532, "dps": 6000.},
                           (1800, 1100): {"max_hp": 1250, "side": "right", "distance": 3409}})
            result = self.farm(directory, scene, timeout=2.5, drones=False)
            self.assertEqual(scene.targets[(1800, 1100)]["hp"], 1250, "the far platform is never fired at")
            self.assertEqual(result["counts"]["platforms"], 2)
            self.assertEqual(result["loop"]["known"], {"left": 2295, "right": 2532})

    def test_a_platform_beyond_the_spots_range_is_not_learned(self):
        with scratch_directory() as directory:
            scene = Scene({(1800, 1100): {"max_hp": 1250, "side": "right", "distance": 3409},
                           (1700, 1400): {"max_hp": 1250, "side": "right", "distance": 2532}})
            result = self.farm(directory, scene, timeout=1.5, drones=False)
            self.assertEqual(scene.targets[(1800, 1100)]["hp"], 1250)
            self.assertLess(scene.targets[(1700, 1400)]["hp"], 1250)
            self.assertEqual(result["loop"]["known"], {"right": 2532})

    def test_trace_explains_which_platforms_were_excluded_before_and_after_clicking(self):
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250, "side": "left", "distance": 2295},
                           (1400, 1100): {"max_hp": 1250, "side": "left", "distance": 2600},
                           (1700, 1100): {"max_hp": 1250, "side": "right", "distance": 2812, "label_distance": 2700},
                           (1800, 1100): {"max_hp": 1250, "side": "right", "distance": 3000}})
            result = self.farm(directory, scene, timeout=2., drones=False, rocket_range=2500.)
            trace = directory / "run" / "spectris_farm" / "trace"
            first_look = [row["payload"] for row in iter_trace_events(trace, result["run_id"])
                          if row["payload"].get("look_id") == 1]
            scan, fired, wrong_side, out_of_range = first_look
            self.assertEqual(scan["event"], "spectris_target_scan")
            self.assertEqual(scan["rocket_range"], 2750.)
            self.assertEqual(scan["candidate_count"], 3)
            self.assertEqual([m["distance"] for m in scan["excluded"]["out_of_rocket_range"]["sample"]], [3000])
            self.assertEqual(fired["outcome"], "fire_platform")
            self.assertEqual(wrong_side["outcome"], "platform_range_differs_from_known_side")
            self.assertEqual((wrong_side["chosen_side"], wrong_side["known_distance"]), ("left", 2295))
            self.assertEqual(out_of_range["outcome"], "platform_out_of_rocket_range")
            self.assertEqual(out_of_range["clicked_marker"]["distance"], 2700)
            self.assertEqual(out_of_range["card"]["distance"], 2812)
            self.assertEqual(out_of_range["arc_sides"], ["right"])
            self.assertTrue(out_of_range["rocket_slots"]["6"]["in_arc"])
            self.assertEqual([key for key in scene.dispatcher.keys if key != "click"], ["4"])

    def test_drones_only_leaves_live_platforms_alone(self):
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250, "side": "left", "distance": 2295},
                           (1500, 1100): {"max_hp": 800, "side": "right", "distance": 2100}})
            result = self.farm(directory, scene, platforms=False, stop_when=lambda s: s.targets[(1500, 1100)]["hp"] <= 0)
            self.assertEqual(scene.targets[(900, 1300)]["hp"], 1250)
            self.assertEqual(result["counts"]["drones"], 1)

    def test_a_drone_gets_all_rockets_with_f_and_dies_after_crossing_sides(self):
        with scratch_directory() as directory:
            drone = {"max_hp": 800, "side": "left", "distance": 2400, "dps": 300.}
            scene = Scene({(1500, 1100): drone})
            drone = scene.targets[(1500, 1100)]
            drone["crosses_at"] = time.monotonic() + .8
            result = self.farm(directory, scene, platforms=False, stop_when=lambda s: drone["hp"] <= 0, timeout=6.)
            keys = [key for key in scene.dispatcher.keys if key != "click"]
            self.assertEqual(keys, ["F"])
            self.assertLessEqual(drone["hp"], 0)
            self.assertEqual(result["counts"]["drones"], 1)
            # Every decision goes to the run's timeline for the stats history, not just the latest 12.
            journal = (directory / "run" / "spectris_farm" / "timeline.jsonl").read_text().splitlines()
            self.assertIn("drone_down", [json.loads(line)["decision"] for line in journal])

    def test_every_update_carries_the_watched_drones_hp(self):
        # Live, the panel's Drone box read "HP —": the step update after each poll had no HP.
        farm = SpectrisFarm()
        farm._publish = lambda step, loop: None
        farm.drone = {"side": "all", "max_hp": 825, "best": 620, "drop_at": 0.}
        farm.publish("drone")
        self.assertEqual(farm.result["loop"]["hp"], 620)

    def test_an_unread_card_range_falls_back_to_the_marker_label(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 2400, "range_unread": True}})
            result = self.farm(directory, scene, platforms=False, stop_when=lambda s: s.targets[(1500, 1100)]["hp"] <= 0)
            self.assertEqual(result["counts"]["drones"], 1)

    def test_a_damaged_hull_starts_nothing_new_until_it_regenerates(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 2400}}, hull=3500)
            result = self.farm(directory, scene, platforms=False, timeout=1., repair_at=5005)  # no repair here
            self.assertEqual(scene.dispatcher.keys, [])
            self.assertIn("hull_recovering", [d["kind"] for d in result["loop"]["decisions"]])

    def test_a_run_started_before_the_hull_reads_waits_for_it_and_then_fights(self):
        # Live 2026-11-22: started right after the game restarted, the first click was refused
        # (no hull reading until the new window's HUD factor was confirmed) and ended the run.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 2400}})
            scene.hull_unread_until = time.monotonic() + 1.5
            result = self.farm(directory, scene, platforms=False, timeout=6.,
                               stop_when=lambda s: s.targets[(1500, 1100)]["hp"] <= 0)
            self.assertEqual(scene.targets[(1500, 1100)]["hp"], 0)
            self.assertNotIn("not_delivered", str(result.get("reason")))

    def test_lasers_join_only_once_the_target_fires_back_and_stop_when_it_dies(self):
        # A launch does not aggro an NPC, only a hit does: the volley first, G once it shoots us.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 1900, "dps": 150.,
                                          "fires_back": 200.}})
            self.farm(directory, scene, platforms=False, timeout=8., rocket_speed=1e6,  # lands at once
                               stop_when=lambda scene:
                               scene.dispatcher.keys.count("G") >= 2)
            keys = [key for key in scene.dispatcher.keys if key != "click"]
            self.assertEqual(keys, ["F", "G", "G"], "F volley, G on when hit, G off when it died")
            journal = (directory / "run" / "spectris_farm" / "timeline.jsonl").read_text(encoding="utf-8")
            kinds = [json.loads(line)["decision"] for line in journal.splitlines()]
            self.assertLess(kinds.index("lasers_on"), kinds.index("drone_down"))
            self.assertLess(kinds.index("drone_down"), kinds.index("lasers_off"))

    def test_a_hit_before_the_volley_can_have_landed_does_not_start_the_lasers(self):
        # Live: a hull hit 6 s after a volley at 2246 m came from another NPC (26 s of flight).
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 2200, "dps": 0.}})
            scene.hull_loss = 150.
            self.farm(directory, scene, platforms=False, timeout=2., rocket_speed=85.)
            self.assertIn("F", scene.dispatcher.keys)
            self.assertNotIn("G", scene.dispatcher.keys)

    def test_a_hull_1000_below_full_clicks_the_repair_once(self):
        # Live: the instant hull repair is the ability with a use count, under the weapon slots.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 1900, "hidden": True}}, hull=2900)
            scene.repair_point, scene.repair_to = (2650 - 333, 1883 - 111), 5005
            self.farm(directory, scene, platforms=False, timeout=5.)
            self.assertEqual(scene.repairs, 1)
            journal = (directory / "run" / "spectris_farm" / "timeline.jsonl").read_text(encoding="utf-8")
            self.assertIn("repair_used", journal)
            self.assertNotIn("repair_no_effect", journal)

    def test_a_repair_that_does_nothing_is_noted_and_not_repeated_at_once(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 1900, "hidden": True}}, hull=2900)
            scene.repair_point = (2650 - 333, 1883 - 111)
            journal = directory / "run" / "spectris_farm" / "timeline.jsonl"
            self.farm(directory, scene, platforms=False, timeout=5.)
            self.assertEqual(scene.repairs, 1, "one try per minute")
            self.assertIn("repair_no_effect", journal.read_text(encoding="utf-8"))

    def test_a_scratched_hull_is_not_repaired(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 1900, "hidden": True}}, hull=4200)
            scene.repair_point = (2650 - 333, 1883 - 111)
            self.farm(directory, scene, platforms=False, timeout=1.)
            self.assertFalse(hasattr(scene, "repairs"))

    def test_lasers_firing_in_slots_1_and_8_do_not_hold_the_rockets(self):
        # Live in Gemino: lasers in 1 and 8, rockets in 2-7. The lasers' outline read as busy
        # rockets and no rocket was fired for 39 s while an NPC shot the ship up close.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 400}})
            scene.lit = {1, 8}
            self.farm(directory, scene, platforms=False, timeout=3., rocket_slots=(2, 3, 4, 5, 6, 7),
                      laser_slots=(1, 8), stop_when=lambda scene: "F" in scene.dispatcher.keys)
            self.assertIn("F", scene.dispatcher.keys)

    def test_lasers_the_game_already_stopped_are_not_toggled_back_on(self):
        # G is a toggle and the game clears it when the target dies: an off-press then turns them on.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 1900, "dps": 450.,
                                          "fires_back": 200.}})
            read_slots = scene.slot_states

            def read_with_lasers(image, scale):
                slots = read_slots(image, scale)
                # Sample the lasers after the same simulation tick that updates the rockets and HP.
                alive = scene.targets[(1500, 1100)]["hp"] > 0
                firing = alive and scene.dispatcher.keys.count("G") % 2 == 1
                for slot in (1, 8):
                    slots[slot]["active"] = firing
                return slots

            scene.slot_states = read_with_lasers
            scene.rocket_keys = "2367"  # F fires the rockets, not the lasers in 1 and 8
            journal = directory / "run" / "spectris_farm" / "timeline.jsonl"
            self.farm(directory, scene, platforms=False, timeout=10., rocket_speed=1e6, rocket_slots=(2, 3, 4, 5, 6, 7),
                      laser_slots=(1, 8), stop_when=lambda scene: journal.exists()
                      and "lasers_stopped" in journal.read_text(encoding="utf-8"))
            self.assertIn("lasers_stopped", journal.read_text(encoding="utf-8"))
            self.assertEqual(scene.dispatcher.keys.count("G"), 1, "on once; the game turned them off")

    def test_no_lasers_while_nothing_fires_back(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 1900, "dps": 120.}})
            self.farm(directory, scene, platforms=False,
                      stop_when=lambda scene: scene.targets[(1500, 1100)]["hp"] <= 0)
            self.assertNotIn("G", scene.dispatcher.keys)

    def test_under_fire_a_damaged_hull_keeps_fighting(self):
        # Live in Gemino: it rested at 3918 hull while a 580-HP Elite Viper at 430 m shot it to half.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 430}}, hull=3900)
            scene.hull_loss = 150.
            self.farm(directory, scene, platforms=False, timeout=3.,
                      stop_when=lambda scene: "F" in scene.dispatcher.keys)
            self.assertIn("F", scene.dispatcher.keys)

    def test_a_selection_with_nothing_in_view_is_dropped_once_to_bring_the_camera_back(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 5000, "side": "right", "distance": 2400, "hidden": True}})
            scene.selected = scene.targets[(1500, 1100)]
            self.farm(directory, scene, platforms=False, timeout=1.)
            self.assertEqual([key for key in scene.dispatcher.keys if key != "click"].count("C"), 1)

    def test_a_nearby_player_label_does_not_interrupt_targeting(self):
        with scratch_directory() as directory:
            point = (1500, 1100)
            scene = Scene({point: {"max_hp": 800, "side": "right", "distance": 2400}})
            scene.hud_scale = 1.2972
            view = image("oct29-4k-hostile-player-449.png")
            result = self.farm(directory, scene, view=view, platforms=False,
                               stop_when=lambda s: s.targets[point]["hp"] <= 0)
            self.assertEqual(result["counts"]["drones"], 1)
            self.assertEqual(result["reason"], "stopped")

    def test_blue_prey_uses_the_same_combat_checks_for_blue_markers(self):
        # Live in Gemino the prey are Colonial NPCs (Elite Vipers) under blue labels.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 1800, "side": "right", "distance": 1940, "colour": "blue"},
                           (900, 700): {"max_hp": 800, "side": "left", "distance": 2000}})
            result = self.farm(directory, scene, platforms=False, prey="blue", drone_max_hp=2000,
                               stop_when=lambda scene: scene.targets[(1500, 1100)]["hp"] <= 0)
            self.assertEqual(scene.targets[(1500, 1100)]["hp"], 0)
            self.assertEqual(scene.targets[(900, 700)]["hp"], 800, "yellow markers are not the prey")
            self.assertEqual(result["reason"], "stopped")

    def test_a_target_only_a_squadmate_has_selected_is_fired_at_through_their_button(self):
        # Hatir (2026-11-28): the squad fights by the outpost; their targets are often off screen
        # or under another label, and their button selects the same target.
        with scratch_directory() as directory:
            button = (340, 120)
            scene = Scene({button: {"max_hp": 1800, "side": "left", "distance": 1934, "colour": "blue",
                                    "hidden": True, "squad_slot": 1}})
            result = self.salvo_farm(directory, scene, timeout=6.,
                                     stop_when=lambda scene: scene.targets[button]["hp"] <= 0)
            self.assertEqual(scene.targets[button]["hp"], 0)
            self.assertEqual(scene.steers, 0)
            self.assertEqual(result["counts"]["squad_picks"], 1)

    def test_a_squadmates_target_comes_before_the_markers(self):
        with scratch_directory() as directory:
            button, marker = (340, 120), (1500, 1100)
            scene = Scene({marker: {"max_hp": 700, "side": "right", "distance": 1900, "colour": "blue", "dps": 1.},
                           button: {"max_hp": 700, "side": "left", "distance": 2000, "colour": "blue",
                                    "hidden": True, "squad_slot": 3, "dps": 1.}})
            self.salvo_farm(directory, scene, timeout=3., stop_when=lambda scene: "F" in scene.dispatcher.keys)
            self.assertIs(scene.selected, scene.targets[button])

    def test_a_squadmates_target_out_of_rocket_range_is_clicked_once_then_left_for_a_while(self):
        with scratch_directory() as directory:
            button = (340, 120)
            scene = Scene({button: {"max_hp": 700, "side": "left", "distance": 4100, "colour": "blue",
                                    "hidden": True, "squad_slot": 2}})
            clicks = []
            on_click = scene.on_click
            scene.on_click = lambda point: (clicks.append(tuple(point)), on_click(point))
            self.salvo_farm(directory, scene, timeout=1.5)
            self.assertEqual(clicks, [button])
            self.assertNotIn("F", scene.dispatcher.keys)

    def salvo_farm(self, directory, scene, **kwargs):
        return self.farm(directory, scene, platforms=False, prey="blue", drone_max_hp=2000, salvos=True,
                         rocket_speed=1e6, **kwargs)

    def test_salvos_leave_a_drone_to_its_rockets_in_flight_and_start_on_the_next(self):
        # User, 2026-11-13: fire the salvos a target needs, then F at the next one while the
        # first still burns, so kills overlap.
        with scratch_directory() as directory:
            first, second = (1500, 1100), (1300, 1000)
            scene = Scene({first: {"max_hp": 600, "side": "left", "distance": 1900, "colour": "blue", "dps": 300.},
                           second: {"max_hp": 600, "side": "left", "distance": 1950, "colour": "blue", "dps": 300.}})
            scene.flight = 3.
            seen = {}
            def watch(scene):
                if scene.dispatcher and scene.dispatcher.keys.count("F") == 2 and "first_hp" not in seen:
                    seen["first_hp"] = scene.targets[first]["hp"]
                return all(target["hp"] <= 0 for target in scene.targets.values())
            # One salvo of 4 x 200 covers 600 x 1.3: committed after one reload.
            self.salvo_farm(directory, scene, salvo_damage=200., reload=.3, timeout=10., stop_when=watch)
            self.assertEqual([t["hp"] for t in scene.targets.values()], [0, 0])
            self.assertEqual(scene.dispatcher.keys.count("F"), 2)
            self.assertGreater(seen["first_hp"], 0, "the next target was fired at before the first died")
            journal = (directory / "run" / "spectris_farm" / "timeline.jsonl").read_text(encoding="utf-8")
            self.assertIn('"decision": "committed"', journal)

    def test_salvos_are_counted_from_the_targets_hp_at_four_rockets_of_minimum_damage(self):
        # An Elite Viper of 766 HP, rockets of 55 - 150: 766 x 1.3 / (4 x 55) -> 5 salvos.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 766, "side": "right", "distance": 1900, "colour": "blue",
                                          "dps": 10.}})
            journal = directory / "run" / "spectris_farm" / "timeline.jsonl"
            self.salvo_farm(directory, scene, salvo_damage=55., reload=9., timeout=4.,
                            stop_when=lambda scene: journal.exists() and "salvos_fired" in journal.read_text(encoding="utf-8"))
            fired = [json.loads(line) for line in journal.read_text(encoding="utf-8").splitlines()
                     if '"salvos_fired"' in line]
            self.assertEqual(fired[0]["salvos"], 5)

    def test_salvos_fire_when_the_red_damage_tint_hides_every_arc(self):
        # Live in Gemino: under the red tint every slot read out of arc, nothing was fired, and an
        # Expert Raptor shot the ship from 7147 to 0. F locks all rockets; those in arc fire.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 719, "side": "left", "distance": 2100, "colour": "blue"}})
            scene.tinted = True
            self.salvo_farm(directory, scene, salvo_damage=55., reload=9., timeout=3.,
                            stop_when=lambda scene: "F" in scene.dispatcher.keys)
            self.assertIn("F", scene.dispatcher.keys)

    def test_an_empty_rocket_pool_ends_the_run_when_restock_is_off(self):
        # F at targets with no rockets only invites fire: the run ends instead.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 719, "side": "left", "distance": 2100, "colour": "blue"}})
            with patch("bsgo_offline.spectris_farm.rocket_ammo", return_value=0):
                result = self.salvo_farm(directory, scene, restock_enabled=lambda: False, timeout=3.)
            self.assertEqual(result["reason"], "out_of_ammo")
            self.assertNotIn("F", scene.dispatcher.keys)

    def test_a_low_rocket_pool_starts_the_restock_with_a_right_click_on_a_rocket_slot(self):
        with scratch_directory() as directory:
            scene = Scene({})
            with patch("bsgo_offline.spectris_farm.rocket_ammo", return_value=250):
                self.salvo_farm(directory, scene, rocket_slots=(2, 3, 4, 5, 6, 7), laser_slots=(1, 8), timeout=3.,
                                stop_when=lambda scene: scene.dispatcher and scene.dispatcher.buttons)
            self.assertEqual(scene.dispatcher.buttons[0][1], "right")
            journal = (directory / "run" / "spectris_farm" / "timeline.jsonl").read_text(encoding="utf-8")
            self.assertIn("restock_no_panel", journal, "a blank test frame shows no panel: nothing more is clicked")
            self.assertEqual([b for _, b in scene.dispatcher.buttons], ["right"])

    def test_f_that_turned_the_rockets_off_is_pressed_again_for_the_next_target(self):
        with scratch_directory() as directory:
            first, second = (1500, 1100), (1300, 1000)
            scene = Scene({first: {"max_hp": 600, "side": "left", "distance": 1900, "colour": "blue", "dps": 60.},
                           second: {"max_hp": 600, "side": "left", "distance": 1950, "colour": "blue", "dps": 60.}})
            scene.f_toggles = True
            journal = directory / "run" / "spectris_farm" / "timeline.jsonl"
            self.salvo_farm(directory, scene, salvo_damage=200., reload=.3, timeout=6.,
                            stop_when=lambda scene: scene.targets[second]["hp"] < 600)
            self.assertIn("f_toggled_off", journal.read_text(encoding="utf-8"))
            self.assertLess(scene.targets[second]["hp"], 600, "the rockets went on at the next target")

    def test_a_drone_over_the_limit_is_clicked_once_then_passed_over_while_remembered(self):
        # Live: eleven clicks on 1650-HP drones in a row cost two minutes between kills.
        with scratch_directory() as directory:
            scene = Scene({(1300, 1000): {"max_hp": 1650, "side": "right", "distance": 2461}})
            result = self.farm(directory, scene, platforms=False, timeout=1.5)
            self.assertEqual(result["counts"]["clicks"], 1)
            scene = Scene({(1300, 1000): {"max_hp": 1650, "side": "right", "distance": 2461}})
            result = self.farm(directory / "again", scene, platforms=False, timeout=1.5, pass_seconds=.2)
            self.assertGreater(result["counts"]["clicks"], 1, "clicked again once the memory runs out")

    def test_a_small_drone_near_a_remembered_strong_one_is_still_clicked(self):
        # Live: an 80 m memory band hid small drones bunched at the same range; gaps grew to 99 s.
        with scratch_directory() as directory:
            scene = Scene({(1300, 1000): {"max_hp": 1650, "side": "right", "distance": 2461},
                           (1500, 1100): {"max_hp": 800, "side": "right", "distance": 2495}})
            result = self.farm(directory, scene, platforms=False, stop_when=lambda s: s.targets[(1500, 1100)]["hp"] <= 0)
            self.assertEqual(result["counts"]["drones"], 1)

    def test_with_platforms_off_a_platform_is_clicked_once_per_run(self):
        # Live: with Platforms off the two platforms were clicked again every 30 s.
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250, "side": "left", "distance": 2511}})
            result = self.farm(directory, scene, platforms=False, timeout=1.5, pass_seconds=.1)
            self.assertEqual(result["counts"]["clicks"], 1)

    def test_a_small_drone_passed_over_says_why(self):
        # Live: a drone at 2549 m in the right arc was neither fired at nor explained.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 2400}})
            result = self.farm(directory, scene, drones=False, timeout=1.)
            self.assertEqual([row.get("skipped") for row in result["loop"]["inspected"]][:1], ["drones_off"])
            self.assertEqual(scene.targets[(1500, 1100)]["hp"], 800)

    def test_nothing_beyond_rocket_range_is_clicked(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 3600}})
            self.farm(directory, scene, timeout=1., rocket_range=3000.)
            self.assertNotIn("click", scene.dispatcher.keys)

    def test_platforms_take_priority_even_when_a_drone_is_the_first_marker(self):
        with scratch_directory() as directory:
            drone, platform = (1500, 1100), (900, 1300)
            scene = Scene({drone: {"max_hp": 800, "side": "right", "distance": 2100},
                           platform: {"max_hp": 1250, "side": "left", "distance": 2295, "dps": 6000.}})
            result = self.farm(directory, scene, clicks_per_look=1,
                               stop_when=lambda s: s.targets[drone]["hp"] <= 0)
            decisions = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertLess(decisions.index("platform_fired"), decisions.index("platform_down"))
            self.assertLess(decisions.index("platform_down"), decisions.index("drone_fired"))

    def test_a_platform_at_a_new_range_gets_priority_over_a_waiting_drone(self):
        with scratch_directory() as directory:
            first, next_platform, drone = (900, 1300), (1150, 1450), (1500, 1100)
            scene = Scene({first: {"max_hp": 1250, "side": "left", "distance": 2156, "dps": 6000.},
                           drone: {"max_hp": 800, "side": "right", "distance": 2050},
                           next_platform: {"max_hp": 1250, "side": "left", "distance": 2471, "dps": 6000.,
                                           "hidden": True}})

            def after_drone(scene):
                scene.targets[next_platform]["hidden"] = scene.targets[first]["hp"] > 0
                return scene.targets[drone]["hp"] <= 0

            result = self.farm(directory, scene, stop_when=after_drone)
            decisions = result["loop"]["decisions"]
            fired = [row["distance"] for row in decisions if row["kind"] == "platform_fired"]
            self.assertEqual(fired, [2156, 2471])
            self.assertEqual(result["counts"]["platforms"], 2)
            self.assertEqual([row["kind"] for row in decisions if row["kind"].endswith("_fired")],
                             ["platform_fired", "platform_fired", "drone_fired"])

    def test_a_deferred_drone_can_be_reselected_after_the_platform_search(self):
        with scratch_directory() as directory:
            drone, strong = (1500, 1100), (1200, 1400)
            scene = Scene({drone: {"max_hp": 800, "side": "left", "distance": 2100},
                           strong: {"max_hp": 1650, "side": "left", "distance": 2400}})
            result = self.farm(directory, scene, stop_when=lambda s: s.targets[drone]["hp"] <= 0)
            trace = directory / "run" / "spectris_farm" / "trace"
            first_look = [row["payload"]["outcome"] for row in iter_trace_events(trace, result["run_id"])
                          if row["payload"].get("look_id") == 1
                          and row["payload"]["event"] == "spectris_target_probe"]
            self.assertEqual(first_look, ["drone_deferred_for_platforms", "drone_too_strong", "fire_drone"])
            self.assertEqual(result["counts"]["drones"], 1)

    def test_drones_wait_until_both_known_platforms_are_down(self):
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250, "side": "left", "distance": 2295},
                           (1700, 1400): {"max_hp": 1250, "side": "right", "distance": 2532, "dps": 6000.},
                           (1500, 1100): {"max_hp": 800, "side": "right", "distance": 2100}})
            result = self.farm(directory, scene, timeout=1.5)
            self.assertEqual(scene.targets[(1500, 1100)]["hp"], 800, "left platform still burning: no drone")
            self.assertNotIn("drone_fired", [d["kind"] for d in result["loop"]["decisions"]])

    def test_all_rockets_fire_f_at_the_platform_first_then_at_the_drone(self):
        # Bonamist (user, 2026-11-24): select, F on all rockets, destroyed, next; platform first.
        with scratch_directory() as directory:
            platform, drone = (900, 1300), (1500, 1100)
            scene = Scene({drone: {"max_hp": 880, "side": "left", "distance": 2400},
                           platform: {"max_hp": 4250, "side": "left", "distance": 2798, "dps": 6000.}})
            result = self.farm(directory, scene, platform_hp=4250, drone_max_hp=2000, all_rockets=True,
                               stop_when=lambda s: s.targets[drone]["hp"] <= 0)
            decisions = [row["kind"] for row in result["loop"]["decisions"]
                         if row["kind"].endswith(("_fired", "_down"))]
            self.assertEqual(decisions, ["platform_fired", "platform_down", "drone_fired", "drone_down"])
            self.assertEqual((result["counts"]["platforms"], result["counts"]["drones"]), (1, 1))
            self.assertEqual(scene.dispatcher.keys.count("F"), 2)
            self.assertFalse(set(scene.dispatcher.keys) & set("12345678"), "no slot keys")

    def test_a_farm_run_goes_into_the_stats_with_its_sector(self):
        # The Bonamist, Spectris and Gemino farms are all spectris_farm runs: the sector tells them apart.
        from bsgo_offline.stats import farm, ingest
        from test_sector import label
        with scratch_directory() as directory:
            platform = (900, 1300)
            scene = Scene({platform: {"max_hp": 4250, "side": "left", "distance": 2798, "dps": 6000.}})
            result = self.farm(directory, scene, view=label(["51", "BONAMIST"]), platform_hp=4250, all_rockets=True,
                               stop_when=lambda s: s.targets[platform]["hp"] <= 0)
            self.assertEqual(result["sector"], "51 BONAMIST")
            ingest(directory, directory / "stats.sqlite")
            runs = farm(directory / "stats.sqlite")["runs"]
            self.assertEqual([(row["sector"], row["platforms"]) for row in runs], [("51 BONAMIST", 1)])

    def test_a_marker_gone_from_the_fresh_image_is_not_clicked(self):
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250, "side": "left"}})
            calls = []
            def markers(image, scale, colour="yellow", *, diagnostics=None):
                calls.append(1)
                # Seen in the first look; gone by the image taken just before the click.
                return Scene.markers(scene, image, scale) if len(calls) == 1 else []
            scene.markers = markers
            result = self.farm(directory, scene, timeout=1.)
            self.assertNotIn("click", scene.dispatcher.keys)
            self.assertEqual(scene.steers, 0)
            self.assertEqual(result["reason"], "stopped")
            self.assertEqual(result["stopped_by"], "stop", "the stop request's own words")

    def test_a_hull_below_half_with_nothing_hitting_it_starts_nothing_and_waits(self):
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250, "side": "left"}}, hull=2000)
            result = self.farm(directory, scene, timeout=1., repair_at=5005)  # no repair here
            self.assertEqual(scene.dispatcher.keys, [])
            self.assertIn("hull_recovering", [d["kind"] for d in result["loop"]["decisions"]])
            self.assertEqual(result["reason"], "stopped")

    def test_a_hull_below_half_under_fire_keeps_fighting(self):
        # Live 2026-11-22: a drone at 23 m shot the hull under half; the half-hull gate refused
        # every input, the run ended, and the drone went on shooting. Stopping is certain death.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "side": "right", "distance": 430}}, hull=2400)
            scene.hull_loss = 150.
            self.farm(directory, scene, platforms=False, timeout=5.,
                      stop_when=lambda s: s.targets[(1500, 1100)]["hp"] <= 0)
            self.assertEqual(scene.targets[(1500, 1100)]["hp"], 0)

    @staticmethod
    def connection_lost_screen(size=(2650, 1883)):
        """The game's CONNECTION LOST screen, drawn: black, a block of white text lines and a
        Close button around the centre (live 2026-11-24, 1920 x 1080)."""
        from PIL import ImageDraw
        screen = Image.new("RGB", size)
        draw = ImageDraw.Draw(screen)
        x, y = size[0] // 2, size[1] // 2
        draw.rectangle((x - 150, y - 160, x + 150, y - 130), fill=(235, 235, 235))      # CONNECTION LOST
        for row in range(3):
            draw.rectangle((x - 380, y - 100 + 30 * row, x + 340, y - 92 + 30 * row), fill=(220, 220, 220))
        draw.rectangle((x - 110, y + 150, x + 110, y + 185), fill=(25, 25, 25))         # the Close button
        draw.rectangle((x - 20, y + 162, x + 20, y + 172), fill=(220, 220, 220))
        return screen

    def test_a_game_that_lost_its_server_ends_the_farm_as_game_disconnected(self):
        # Live 2026-11-24 03:00: CONNECTION LOST, and the farm waited 15 minutes with no HUD.
        with scratch_directory() as directory, patch("bsgo_offline.ship.HUD_LOST_SECONDS", 1.):
            scene = Scene({})
            scene.hull_gone_at = time.monotonic() + .3
            result = self.farm(directory, scene, view=self.connection_lost_screen(), timeout=6.)
            self.assertTrue(result["reason"].startswith("game_disconnected: own-ship hull unread for"), result["reason"])
            self.assertIn("game_lost", [d["kind"] for d in result["loop"]["decisions"]])

    def test_a_hud_gone_for_good_on_another_screen_ends_the_farm_as_hud_lost(self):
        with scratch_directory() as directory, patch("bsgo_offline.ship.HUD_LOST_SECONDS", 1.):
            scene = Scene({})
            scene.hull_gone_at = time.monotonic() + .3
            result = self.farm(directory, scene, timeout=6.)
            self.assertTrue(result["reason"].startswith("hud_lost: "), result["reason"])

    def test_a_farm_started_on_the_connection_lost_screen_ends_rather_than_waits(self):
        # No hull read at all: the watch's clock starts at the run's first look.
        with scratch_directory() as directory, patch("bsgo_offline.ship.HUD_LOST_SECONDS", 1.):
            scene = Scene({})
            scene.hull_gone_at = time.monotonic()
            result = self.farm(directory, scene, view=self.connection_lost_screen(), timeout=6.)
            self.assertTrue(result["reason"].startswith("game_disconnected: "), result["reason"])

    def test_a_hud_hidden_for_a_moment_does_not_end_the_farm(self):
        # Fog or an explosion hides the hull for seconds; only a minute without it ends a run.
        with scratch_directory() as directory, patch("bsgo_offline.ship.HUD_LOST_SECONDS", 1.5):
            scene = Scene({})
            scene.hull_gone_at = time.monotonic() + .3
            observe = scene.observe
            def back_after_a_moment():
                if time.monotonic() > scene.hull_gone_at + .8:
                    scene.hull_gone_at = float("inf")
                return observe()
            scene.observe = back_after_a_moment
            result = self.farm(directory, scene, timeout=3.)
            self.assertEqual(result["reason"], "stopped")



if __name__ == "__main__":
    unittest.main()
