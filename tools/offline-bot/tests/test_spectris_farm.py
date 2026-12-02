"""Spectris farm: one target at a time, every rocket (F) and every gun (G) on it, platforms first."""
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

ROCKETS, GUNS = (1, 2, 3), (4, 5, 6, 7, 8)  # the farm fit (loadout.FARM_*)


def result_seen(directory):
    """Whether the run has written a reward line yet."""
    path = directory / "run" / "rewards.jsonl"
    return path.exists() and '"amount"' in path.read_text(encoding="utf-8")


def fired_keys(scene):
    return [key for key in scene.dispatcher.keys if key != "click"]


def decisions(directory):
    journal = directory / "run" / "spectris_farm" / "timeline.jsonl"
    return [json.loads(line) for line in journal.read_text(encoding="utf-8").splitlines()] if journal.exists() else []


class Scene:
    """Targets at screen points around the parked ship.

    A click on a target's marker selects it; anywhere else steers (counted). F locks every
    rocket slot on the selection (a target with `out_of_arc` lights no rocket gold, and the
    rockets do not lock); each locked rocket does `dps` / 3 damage per second. With `flight`
    set, rockets already in flight at the old target keep landing on it for that long; with
    `f_toggles`, F while rockets fire turns them all off instead. G locks the guns on the
    selection, or turns them off while they fire (no damage of their own). A dead target frees
    every slot on it: the game clears both toggles.
    """
    def __init__(self, targets, *, hull=5005):
        self.targets = {point: dict(t, point=point, hp=t["max_hp"]) for point, t in targets.items()}
        self.dispatcher, self.selected, self.hull, self.steers = None, None, hull, 0
        self.slots = {}          # slot -> target
        self.landing = []        # (target, until): rockets still flying at a target left behind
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

    def lock_on(self, slots, now):
        for slot in slots:
            old = self.slots.get(slot)
            if old is not None and old is not self.selected and getattr(self, "flight", 0):
                self.landing.append((old, now + self.flight))
            self.slots[slot] = self.selected

    def tick(self):
        now = time.monotonic()
        dt, self.clock = now - self.clock, now
        keys = self.dispatcher.keys if self.dispatcher else []
        for key in keys[self.seen_keys:]:
            if key == "C":
                self.selected = None
            elif key == "F" and self.selected:
                if getattr(self, "f_toggles", False) and any(slot in self.slots for slot in ROCKETS):
                    for slot in ROCKETS:
                        self.slots.pop(slot, None)
                elif not self.selected.get("out_of_arc"):
                    self.lock_on(ROCKETS, now)
            elif key == "G" and self.selected:
                if any(slot in self.slots for slot in GUNS):
                    for slot in GUNS:
                        self.slots.pop(slot, None)
                else:
                    self.lock_on(GUNS, now)
        self.seen_keys = len(keys)
        for slot, target in list(self.slots.items()):
            if slot in ROCKETS:
                target["hp"] -= target.get("dps", 600.) * dt / 3
                target["hit"] = True
        for landing in list(self.landing):
            target, until = landing
            if now >= until or target["hp"] <= 0:
                self.landing.remove(landing)
            else:
                target["hp"] = max(0, target["hp"] - target.get("dps", 600.) * dt / 3)
        for slot, target in list(self.slots.items()):
            if target["hp"] <= 0:
                target["hp"] = 0
                del self.slots[slot]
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
            lit = getattr(self, "lit", set())  # slots another weapon keeps outlined
            tinted = getattr(self, "tinted", False)  # the red damage tint: no slot reads gold
            arc = self.selected is not None and not self.selected.get("out_of_arc") and not tinted
            return {slot: {"active": slot in self.slots or slot in lit, "in_arc": arc} for slot in range(1, 9)}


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
                patch("bsgo_offline.spectris_farm.slot_states", side_effect=scene.slot_states), \
                patch("bsgo_offline.spectris_farm.read_squad_targets", side_effect=scene.squad):
            return run_spectris_farm(directory / "run", dispatcher_factory=dispatcher, observe=observe,
                frame=frame, configuration={}, profile="test", frame_size=view.size if view is not None else (3840, 2160) if chat else (2650, 1883),
                cancel_file=cancel,
                scope="synthetic", **{"look_interval": .1, "poll": .1, "settle": .05, "stall_seconds": 1.,
                                      "rocket_slots": ROCKETS, "gun_slots": GUNS, **kwargs})

    def blue_farm(self, directory, scene, **kwargs):
        return self.farm(directory, scene, platforms=False, prey="blue", drone_max_hp=2000, **kwargs)

    def test_a_farm_switches_the_chat_to_combat_log_and_records_what_a_kill_paid(self):
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 800}})
            chat = ChatScreen("wing", paid=lambda: ("line-titanium-8826.png",) if scene.targets[(900, 1300)]["hp"] <= 0 else ())
            result = self.farm(directory, scene, chat=chat, platforms=False,
                               stop_when=lambda s: s.targets[(900, 1300)]["hp"] <= 0 and result_seen(directory))
            self.assertEqual(chat.tab_clicks, 1)
            self.assertEqual(scene.steers, 0)
            self.assertEqual(result["rewards"]["totals"], {"Titanium": 8826})

    def test_a_platform_gets_every_rocket_and_every_gun_and_no_slot_key(self):
        # Live 2026-12-02 in Spectris: a platform got slot key 4 (a gun by then) and no rocket.
        with scratch_directory() as directory:
            platform = (900, 1300)
            scene = Scene({platform: {"max_hp": 1250, "distance": 2400, "dps": 1500.}})
            result = self.farm(directory, scene, drones=False, stop_when=lambda s: s.targets[platform]["hp"] <= 0)
            self.assertEqual(fired_keys(scene), ["F", "G"])
            self.assertEqual(scene.targets[platform]["hp"], 0)
            self.assertEqual(result["counts"]["platforms"], 1)
            self.assertEqual(scene.steers, 0)

    def test_two_platforms_are_fired_at_one_after_the_other_with_everything(self):
        with scratch_directory() as directory:
            first, second = (900, 1300), (1700, 1400)
            scene = Scene({first: {"max_hp": 1250, "distance": 2290, "dps": 3000.},
                           second: {"max_hp": 1250, "distance": 2530, "dps": 3000.}})
            seen = []
            def watch(scene):
                if scene.selected is not None:
                    seen.append(sum(1 for t in scene.targets.values() if 0 < t["hp"] < t["max_hp"]))
                return all(t["hp"] <= 0 for t in scene.targets.values())
            result = self.farm(directory, scene, drones=False, stop_when=watch)
            self.assertEqual(result["counts"]["platforms"], 2)
            self.assertEqual(fired_keys(scene), ["F", "G", "F", "G"])
            self.assertLessEqual(max(seen), 1, "never two targets burning at once")

    def test_platforms_down_are_counted_and_a_small_drone_comes_next_not_a_strong_one(self):
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250, "dps": 6000., "distance": 2295},
                           (1300, 1000): {"max_hp": 3000, "distance": 2461},
                           (1500, 1100): {"max_hp": 800, "distance": 2380}})
            result = self.farm(directory, scene, stop_when=lambda s: s.targets[(1500, 1100)]["hp"] <= 0)
            self.assertEqual(scene.targets[(1300, 1000)]["hp"], 3000, "the strong drone is never fired at")
            strong = [d for d in result["loop"]["decisions"] if d["kind"] == "drone_too_strong"]
            self.assertTrue(strong and strong[0]["max_hp"] == 3000 and strong[0]["limit"] == 1000)
            self.assertEqual(result["counts"]["platforms"], 1)
            kinds = [d["kind"] for d in result["loop"]["decisions"]]
            self.assertIn("drone_fired", kinds)
            self.assertEqual(scene.steers, 0)

    def test_a_target_that_takes_no_damage_is_noted_but_never_toggled_off(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "dps": 0.}})
            result = self.farm(directory, scene, timeout=2.5, platforms=False)
            self.assertEqual(fired_keys(scene)[:2], ["F", "G"], "on once")
            self.assertEqual(fired_keys(scene).count("F"), 1, "never pressed again while it lives")
            self.assertEqual(result["counts"]["stalled"], 1)

    def test_a_platform_out_of_rocket_range_is_not_fired_at(self):
        with scratch_directory() as directory:
            far, near = (1800, 1100), (1700, 1400)
            scene = Scene({far: {"max_hp": 1250, "distance": 3409, "label_distance": 2900},
                           near: {"max_hp": 1250, "distance": 2532}})
            self.farm(directory, scene, timeout=1.5, drones=False, rocket_range=3000.)
            self.assertEqual(scene.targets[far]["hp"], 1250)
            self.assertLess(scene.targets[near]["hp"], 1250)

    def test_a_platform_no_launcher_can_reach_is_passed_over_and_said_why(self):
        with scratch_directory() as directory:
            behind, ahead = (900, 1300), (1700, 1400)
            scene = Scene({behind: {"max_hp": 1250, "distance": 2300, "out_of_arc": True},
                           ahead: {"max_hp": 1250, "distance": 2500}})
            result = self.farm(directory, scene, drones=False, stop_when=lambda s: s.targets[ahead]["hp"] < 1250)
            skipped = [d for d in decisions(directory) if d["decision"] == "platform_skipped"]
            self.assertEqual(skipped[0]["why"], "platform_out_of_arc")
            self.assertEqual(scene.targets[behind]["hp"], 1250)
            self.assertEqual(result["counts"]["platforms"], 0)

    def test_trace_explains_what_was_excluded_before_and_after_clicking(self):
        with scratch_directory() as directory:
            scene = Scene({(1700, 1100): {"max_hp": 1250, "distance": 2812, "label_distance": 2700},
                           (1800, 1100): {"max_hp": 1250, "distance": 3000},
                           (900, 1300): {"max_hp": 1250, "distance": 2295}})
            result = self.farm(directory, scene, timeout=1., drones=False, rocket_range=2750.)
            trace = directory / "run" / "spectris_farm" / "trace"
            first_look = [row["payload"] for row in iter_trace_events(trace, result["run_id"])
                          if row["payload"].get("look_id") == 1]
            scan, out_of_range, fired = first_look
            self.assertEqual(scan["event"], "spectris_target_scan")
            self.assertEqual(scan["rocket_range"], 2750.)
            self.assertEqual(scan["candidate_count"], 2)
            self.assertEqual([m["distance"] for m in scan["excluded"]["out_of_rocket_range"]["sample"]], [3000])
            self.assertEqual(out_of_range["outcome"], "platform_out_of_rocket_range")
            self.assertEqual(out_of_range["clicked_marker"]["distance"], 2700)
            self.assertEqual(out_of_range["card"]["distance"], 2812)
            self.assertEqual(fired["outcome"], "fire_platform")
            self.assertEqual(fired_keys(scene)[:2], ["F", "G"])

    def test_drones_only_leaves_live_platforms_alone(self):
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250, "distance": 2295},
                           (1500, 1100): {"max_hp": 800, "distance": 2100}})
            result = self.farm(directory, scene, platforms=False, stop_when=lambda s: s.targets[(1500, 1100)]["hp"] <= 0)
            self.assertEqual(scene.targets[(900, 1300)]["hp"], 1250)
            self.assertEqual(result["counts"]["drones"], 1)

    def test_every_update_carries_the_watched_targets_hp(self):
        # Live, the panel's Drone box read "HP —": the step update after each poll had no HP.
        farm = SpectrisFarm()
        farm._publish = lambda step, loop: None
        farm.target = {"what": "drone", "max_hp": 825, "best": 620, "drop_at": 0.}
        farm.publish("target")
        self.assertEqual(farm.result["loop"]["hp"], 620)
        self.assertEqual(farm.result["loop"]["engaged"], {"target": "drone"})

    def test_an_unread_card_range_falls_back_to_the_marker_label(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "distance": 2400, "range_unread": True}})
            result = self.farm(directory, scene, platforms=False, stop_when=lambda s: s.targets[(1500, 1100)]["hp"] <= 0)
            self.assertEqual(result["counts"]["drones"], 1)

    def test_a_damaged_hull_starts_nothing_new_until_it_regenerates(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "distance": 2400}}, hull=3500)
            result = self.farm(directory, scene, platforms=False, timeout=1., repair_at=5005)  # no repair here
            self.assertEqual(scene.dispatcher.keys, [])
            self.assertIn("hull_recovering", [d["kind"] for d in result["loop"]["decisions"]])

    def test_a_run_started_before_the_hull_reads_waits_for_it_and_then_fights(self):
        # Live 2026-11-22: started right after the game restarted, the first click was refused
        # (no hull reading until the new window's HUD factor was confirmed) and ended the run.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "distance": 2400}})
            scene.hull_unread_until = time.monotonic() + 1.5
            result = self.farm(directory, scene, platforms=False, timeout=6.,
                               stop_when=lambda s: s.targets[(1500, 1100)]["hp"] <= 0)
            self.assertEqual(scene.targets[(1500, 1100)]["hp"], 0)
            self.assertNotIn("not_delivered", str(result.get("reason")))

    def test_guns_go_on_with_the_rockets_and_the_game_clears_them_when_it_dies(self):
        # G is a toggle the game clears at the kill: an off-press then would turn them back on.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "distance": 1900, "dps": 450.}})
            self.farm(directory, scene, platforms=False, timeout=6.,
                      stop_when=lambda s: "guns_stopped" in [d["decision"] for d in decisions(directory)])
            self.assertEqual(fired_keys(scene), ["F", "G"])
            kinds = [d["decision"] for d in decisions(directory)]
            self.assertLess(kinds.index("drone_fired"), kinds.index("drone_down"))
            self.assertLess(kinds.index("drone_down"), kinds.index("guns_stopped"))

    def test_a_stop_mid_fight_turns_the_guns_off(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "distance": 1900, "dps": 1.}})
            self.farm(directory, scene, platforms=False, timeout=6.,
                      stop_when=lambda s: s.dispatcher is not None and "G" in s.dispatcher.keys)
            self.assertEqual(fired_keys(scene), ["F", "G", "G"], "G on, then off at the stop")
            scene.tick()
            self.assertFalse(any(slot in scene.slots for slot in GUNS))

    def test_guns_already_firing_are_not_toggled_off_by_the_next_target(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "distance": 400}})
            scene.lit = set(GUNS)
            self.farm(directory, scene, platforms=False, timeout=3.,
                      stop_when=lambda s: s.dispatcher is not None and "F" in s.dispatcher.keys)
            self.assertIn("F", scene.dispatcher.keys)
            self.assertNotIn("G", scene.dispatcher.keys)

    def test_a_hull_1000_below_full_clicks_the_repair_once(self):
        # Live: the instant hull repair is the ability with a use count, under the weapon slots.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "distance": 1900, "hidden": True}}, hull=2900)
            scene.repair_point, scene.repair_to = (2650 - 333, 1883 - 111), 5005
            self.farm(directory, scene, platforms=False, timeout=5.)
            self.assertEqual(scene.repairs, 1)
            journal = (directory / "run" / "spectris_farm" / "timeline.jsonl").read_text(encoding="utf-8")
            self.assertIn("repair_used", journal)
            self.assertNotIn("repair_no_effect", journal)

    def test_a_repair_that_does_nothing_is_noted_and_not_repeated_at_once(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "distance": 1900, "hidden": True}}, hull=2900)
            scene.repair_point = (2650 - 333, 1883 - 111)
            journal = directory / "run" / "spectris_farm" / "timeline.jsonl"
            self.farm(directory, scene, platforms=False, timeout=5.)
            self.assertEqual(scene.repairs, 1, "one try per minute")
            self.assertIn("repair_no_effect", journal.read_text(encoding="utf-8"))

    def test_a_scratched_hull_is_not_repaired(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "distance": 1900, "hidden": True}}, hull=4200)
            scene.repair_point = (2650 - 333, 1883 - 111)
            self.farm(directory, scene, platforms=False, timeout=1.)
            self.assertFalse(hasattr(scene, "repairs"))

    def test_under_fire_a_damaged_hull_keeps_fighting(self):
        # Live in Gemino: it rested at 3918 hull while a 580-HP Elite Viper at 430 m shot it to half.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "distance": 430}}, hull=3900)
            scene.hull_loss = 150.
            self.farm(directory, scene, platforms=False, timeout=3.,
                      stop_when=lambda scene: "F" in scene.dispatcher.keys)
            self.assertIn("F", scene.dispatcher.keys)

    def test_a_selection_with_nothing_in_view_is_dropped_once_to_bring_the_camera_back(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 5000, "distance": 2400, "hidden": True}})
            scene.selected = scene.targets[(1500, 1100)]
            self.farm(directory, scene, platforms=False, timeout=1.)
            self.assertEqual(fired_keys(scene).count("C"), 1)

    def test_a_nearby_player_label_does_not_interrupt_targeting(self):
        with scratch_directory() as directory:
            point = (1500, 1100)
            scene = Scene({point: {"max_hp": 800, "distance": 2400}})
            scene.hud_scale = 1.2972
            view = image("oct29-4k-hostile-player-449.png")
            result = self.farm(directory, scene, view=view, platforms=False,
                               stop_when=lambda s: s.targets[point]["hp"] <= 0)
            self.assertEqual(result["counts"]["drones"], 1)
            self.assertEqual(result["reason"], "stopped")

    def test_blue_prey_uses_the_same_combat_checks_for_blue_markers(self):
        # Live in Gemino the prey are Colonial NPCs (Elite Vipers) under blue labels.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 1800, "distance": 1940, "colour": "blue"},
                           (900, 700): {"max_hp": 800, "distance": 2000}})
            result = self.blue_farm(directory, scene, stop_when=lambda scene: scene.targets[(1500, 1100)]["hp"] <= 0)
            self.assertEqual(scene.targets[(1500, 1100)]["hp"], 0)
            self.assertEqual(scene.targets[(900, 700)]["hp"], 800, "yellow markers are not the prey")
            self.assertEqual(result["reason"], "stopped")

    def test_blue_npcs_are_killed_one_at_a_time(self):
        # The user, 2026-12-02: "always a single target with all weapons" (Gemino too).
        with scratch_directory() as directory:
            first, second = (1500, 1100), (1300, 1000)
            scene = Scene({first: {"max_hp": 600, "distance": 1900, "colour": "blue", "dps": 900.},
                           second: {"max_hp": 600, "distance": 1950, "colour": "blue", "dps": 900.}})
            seen = []
            def watch(scene):
                seen.append(sum(1 for t in scene.targets.values() if 0 < t["hp"] < t["max_hp"]))
                return all(t["hp"] <= 0 for t in scene.targets.values())
            result = self.blue_farm(directory, scene, stop_when=watch)
            self.assertEqual(result["counts"]["drones"], 2)
            self.assertLessEqual(max(seen), 1)

    def test_a_target_only_a_squadmate_has_selected_is_fired_at_through_their_button(self):
        # Hatir (2026-11-28): the squad fights by the outpost; their targets are often off screen
        # or under another label, and their button selects the same target.
        with scratch_directory() as directory:
            button = (340, 120)
            scene = Scene({button: {"max_hp": 1800, "distance": 1934, "colour": "blue",
                                    "hidden": True, "squad_slot": 1}})
            result = self.blue_farm(directory, scene, timeout=6.,
                                    stop_when=lambda scene: scene.targets[button]["hp"] <= 0)
            self.assertEqual(scene.targets[button]["hp"], 0)
            self.assertEqual(scene.steers, 0)
            self.assertEqual(result["counts"]["squad_picks"], 1)

    def test_a_squadmates_target_comes_before_the_markers(self):
        with scratch_directory() as directory:
            button, marker = (340, 120), (1500, 1100)
            scene = Scene({marker: {"max_hp": 700, "distance": 1900, "colour": "blue", "dps": 1.},
                           button: {"max_hp": 700, "distance": 2000, "colour": "blue",
                                    "hidden": True, "squad_slot": 3, "dps": 1.}})
            self.blue_farm(directory, scene, timeout=3., stop_when=lambda scene: "F" in scene.dispatcher.keys)
            self.assertIs(scene.selected, scene.targets[button])

    def test_a_squadmates_target_out_of_rocket_range_is_clicked_once_then_left_for_a_while(self):
        with scratch_directory() as directory:
            button = (340, 120)
            scene = Scene({button: {"max_hp": 700, "distance": 4100, "colour": "blue",
                                    "hidden": True, "squad_slot": 2}})
            clicks = []
            on_click = scene.on_click
            scene.on_click = lambda point: (clicks.append(tuple(point)), on_click(point))
            self.blue_farm(directory, scene, timeout=1.5)
            self.assertEqual(clicks, [button])
            self.assertNotIn("F", scene.dispatcher.keys)

    def test_a_drone_is_fired_at_when_the_red_damage_tint_hides_every_arc(self):
        # Live in Gemino: under the red tint every slot read out of arc, nothing was fired, and an
        # Expert Raptor shot the ship from 7147 to 0. F locks all rockets; those in arc fire.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 719, "distance": 2100, "colour": "blue"}})
            scene.tinted = True
            self.blue_farm(directory, scene, timeout=3., stop_when=lambda scene: "F" in scene.dispatcher.keys)
            self.assertIn("F", scene.dispatcher.keys)

    def test_an_empty_rocket_pool_ends_the_run_when_restock_is_off(self):
        # F at targets with no rockets only invites fire: the run ends instead.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 719, "distance": 2100, "colour": "blue"}})
            with patch("bsgo_offline.spectris_farm.rocket_ammo", return_value=0):
                result = self.blue_farm(directory, scene, restock_enabled=lambda: False, timeout=3.)
            self.assertEqual(result["reason"], "out_of_ammo")
            self.assertNotIn("F", scene.dispatcher.keys)

    def test_a_low_rocket_pool_starts_the_restock_with_a_right_click_on_a_rocket_slot(self):
        with scratch_directory() as directory:
            scene = Scene({})
            with patch("bsgo_offline.spectris_farm.rocket_ammo", return_value=250):
                self.blue_farm(directory, scene, timeout=3.,
                               stop_when=lambda scene: scene.dispatcher and scene.dispatcher.buttons)
            self.assertEqual(scene.dispatcher.buttons[0][1], "right")
            journal = (directory / "run" / "spectris_farm" / "timeline.jsonl").read_text(encoding="utf-8")
            self.assertIn("restock_no_panel", journal, "a blank test frame shows no panel: nothing more is clicked")
            self.assertEqual([b for _, b in scene.dispatcher.buttons], ["right"])

    def test_f_that_turned_the_rockets_off_is_pressed_again_for_the_next_target(self):
        with scratch_directory() as directory:
            first, second = (1500, 1100), (1300, 1000)
            scene = Scene({first: {"max_hp": 600, "distance": 1900, "colour": "blue", "dps": 60.},
                           second: {"max_hp": 600, "distance": 1950, "colour": "blue", "dps": 60.}})
            scene.f_toggles = True
            farm = SpectrisFarm(rocket_slots=ROCKETS, gun_slots=GUNS, settle=.01)
            pressed = []
            class Ship:
                cleanup_keys = set()
                def press(self, key, reason):
                    pressed.append(key)
                    scene.dispatcher.keys.append(key)
                def capture(self):
                    return Image.new("RGB", (2650, 1883))
                def scale(self, snapshot):
                    return 1.
                def latest(self):
                    return None
            scene.dispatcher = type("D", (), {"keys": []})()
            scene.selected = scene.targets[first]
            scene.dispatcher.keys.append("F")
            scene.tick()
            scene.selected = scene.targets[second]
            with patch("bsgo_offline.spectris_farm.slot_states", side_effect=scene.slot_states):
                farm.slots = scene.slot_states(None, 1.)
                farm.fire(Ship(), {"max_hp": 600, "current_hp": 600, "distance": 1950}, "drone")
            self.assertEqual(pressed[:2], ["F", "F"], "F turned them off, F again locks them on the next")
            scene.tick()
            self.assertTrue(all(scene.slots.get(slot) is scene.targets[second] for slot in ROCKETS))

    def test_a_drone_over_the_limit_is_clicked_once_then_passed_over_while_remembered(self):
        # Live: eleven clicks on 1650-HP drones in a row cost two minutes between kills.
        with scratch_directory() as directory:
            scene = Scene({(1300, 1000): {"max_hp": 1650, "distance": 2461}})
            result = self.farm(directory, scene, platforms=False, timeout=1.5)
            self.assertEqual(result["counts"]["clicks"], 1)
            scene = Scene({(1300, 1000): {"max_hp": 1650, "distance": 2461}})
            result = self.farm(directory / "again", scene, platforms=False, timeout=1.5, pass_seconds=.2)
            self.assertGreater(result["counts"]["clicks"], 1, "clicked again once the memory runs out")

    def test_a_small_drone_near_a_remembered_strong_one_is_still_clicked(self):
        # Live: an 80 m memory band hid small drones bunched at the same range; gaps grew to 99 s.
        with scratch_directory() as directory:
            scene = Scene({(1300, 1000): {"max_hp": 1650, "distance": 2461},
                           (1500, 1100): {"max_hp": 800, "distance": 2495}})
            result = self.farm(directory, scene, platforms=False, stop_when=lambda s: s.targets[(1500, 1100)]["hp"] <= 0)
            self.assertEqual(result["counts"]["drones"], 1)

    def test_with_platforms_off_a_platform_is_clicked_once_per_run(self):
        # Live: with Platforms off the two platforms were clicked again every 30 s.
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250, "distance": 2511}})
            result = self.farm(directory, scene, platforms=False, timeout=1.5, pass_seconds=.1)
            self.assertEqual(result["counts"]["clicks"], 1)

    def test_a_small_drone_passed_over_says_why(self):
        # Live: a drone at 2549 m in the right arc was neither fired at nor explained.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "distance": 2400}})
            result = self.farm(directory, scene, drones=False, timeout=1.)
            self.assertEqual([row.get("skipped") for row in result["loop"]["inspected"]][:1], ["drones_off"])
            self.assertEqual(scene.targets[(1500, 1100)]["hp"], 800)

    def test_nothing_beyond_rocket_range_is_clicked(self):
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "distance": 3600}})
            self.farm(directory, scene, timeout=1., rocket_range=3000.)
            self.assertNotIn("click", scene.dispatcher.keys)

    def test_platforms_take_priority_even_when_a_drone_is_the_first_marker(self):
        with scratch_directory() as directory:
            drone, platform = (1500, 1100), (900, 1300)
            scene = Scene({drone: {"max_hp": 800, "distance": 2100},
                           platform: {"max_hp": 1250, "distance": 2295, "dps": 6000.}})
            result = self.farm(directory, scene, clicks_per_look=1,
                               stop_when=lambda s: s.targets[drone]["hp"] <= 0)
            kinds = [row["kind"] for row in result["loop"]["decisions"]]
            self.assertLess(kinds.index("platform_fired"), kinds.index("platform_down"))
            self.assertLess(kinds.index("platform_down"), kinds.index("drone_fired"))

    def test_a_platform_that_appears_later_comes_before_a_waiting_drone(self):
        with scratch_directory() as directory:
            first, next_platform, drone = (900, 1300), (1150, 1450), (1500, 1100)
            scene = Scene({first: {"max_hp": 1250, "distance": 2156, "dps": 6000.},
                           drone: {"max_hp": 800, "distance": 2050},
                           next_platform: {"max_hp": 1250, "distance": 2471, "dps": 6000., "hidden": True}})

            def after_drone(scene):
                scene.targets[next_platform]["hidden"] = scene.targets[first]["hp"] > 0
                return scene.targets[drone]["hp"] <= 0

            result = self.farm(directory, scene, stop_when=after_drone)
            fired = [row for row in result["loop"]["decisions"] if row["kind"].endswith("_fired")]
            self.assertEqual([(row["kind"], row["distance"]) for row in fired],
                             [("platform_fired", 2156), ("platform_fired", 2471), ("drone_fired", 2050)])

    def test_a_deferred_drone_can_be_reselected_after_the_platform_search(self):
        with scratch_directory() as directory:
            drone, strong = (1500, 1100), (1200, 1400)
            scene = Scene({drone: {"max_hp": 800, "distance": 2100},
                           strong: {"max_hp": 1650, "distance": 2400}})
            result = self.farm(directory, scene, stop_when=lambda s: s.targets[drone]["hp"] <= 0)
            trace = directory / "run" / "spectris_farm" / "trace"
            first_look = [row["payload"]["outcome"] for row in iter_trace_events(trace, result["run_id"])
                          if row["payload"].get("look_id") == 1
                          and row["payload"]["event"] == "spectris_target_probe"]
            self.assertEqual(first_look, ["drone_deferred_for_platforms", "drone_too_strong", "fire_drone"])
            self.assertEqual(result["counts"]["drones"], 1)

    def test_no_drone_is_fired_at_while_a_platform_burns(self):
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250, "distance": 2295, "dps": 30.},
                           (1500, 1100): {"max_hp": 800, "distance": 2100}})
            result = self.farm(directory, scene, timeout=1.5)
            self.assertEqual(scene.targets[(1500, 1100)]["hp"], 800, "the platform still burning: no drone")
            self.assertNotIn("drone_fired", [d["kind"] for d in result["loop"]["decisions"]])

    def test_a_big_platform_comes_first_then_the_drone(self):
        # Bonamist (user, 2026-11-24): select, everything on it, destroyed, next; platform first.
        with scratch_directory() as directory:
            platform, drone = (900, 1300), (1500, 1100)
            scene = Scene({drone: {"max_hp": 880, "distance": 2400},
                           platform: {"max_hp": 4250, "distance": 2798, "dps": 6000.}})
            result = self.farm(directory, scene, platform_hp=4250, drone_max_hp=2000, rocket_range=3000.,
                               stop_when=lambda s: s.targets[drone]["hp"] <= 0)
            kinds = [row["kind"] for row in result["loop"]["decisions"] if row["kind"].endswith(("_fired", "_down"))]
            self.assertEqual(kinds, ["platform_fired", "platform_down", "drone_fired", "drone_down"])
            self.assertEqual((result["counts"]["platforms"], result["counts"]["drones"]), (1, 1))
            self.assertEqual(fired_keys(scene), ["F", "G", "F", "G"])

    def test_a_farm_run_goes_into_the_stats_with_its_sector(self):
        # The Bonamist, Spectris and Gemino farms are all spectris_farm runs: the sector tells them apart.
        from bsgo_offline.stats import farm, ingest
        from test_sector import label
        with scratch_directory() as directory:
            platform = (900, 1300)
            scene = Scene({platform: {"max_hp": 4250, "distance": 2798, "dps": 6000.}})
            result = self.farm(directory, scene, view=label(["51", "BONAMIST"]), platform_hp=4250, rocket_range=3000.,
                               stop_when=lambda s: s.targets[platform]["hp"] <= 0)
            self.assertEqual(result["sector"], "51 BONAMIST")
            ingest(directory, directory / "stats.sqlite")
            runs = farm(directory / "stats.sqlite")["runs"]
            self.assertEqual([(row["sector"], row["platforms"]) for row in runs], [("51 BONAMIST", 1)])

    def test_a_marker_gone_from_the_fresh_image_is_not_clicked(self):
        with scratch_directory() as directory:
            scene = Scene({(900, 1300): {"max_hp": 1250}})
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
            scene = Scene({(900, 1300): {"max_hp": 1250}}, hull=2000)
            result = self.farm(directory, scene, timeout=1., repair_at=5005)  # no repair here
            self.assertEqual(scene.dispatcher.keys, [])
            self.assertIn("hull_recovering", [d["kind"] for d in result["loop"]["decisions"]])
            self.assertEqual(result["reason"], "stopped")

    def test_a_hull_below_half_under_fire_keeps_fighting(self):
        # Live 2026-11-22: a drone at 23 m shot the hull under half; the half-hull gate refused
        # every input, the run ended, and the drone went on shooting. Stopping is certain death.
        with scratch_directory() as directory:
            scene = Scene({(1500, 1100): {"max_hp": 800, "distance": 430}}, hull=2400)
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
