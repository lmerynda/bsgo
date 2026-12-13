"""Squad fight loop with a fake dispatcher; no native window or game calls.

Targets come from squadmates' target buttons; G and F stay on while a target lives,
read back off the weapon slots' outline (faked by SquadScene).
"""
from pathlib import Path
from threading import Event, Lock, Thread
import time
import unittest
from unittest.mock import patch

from PIL import Image

from bsgo_offline.native_input import DeliveryRecord
from bsgo_offline.npc_fight import run_npc_fight
from bsgo_offline.manual_assist import ManualAssistController
from bsgo_offline.state import FieldValue, Snapshot
from support import snapshot
from support import ChatScreen, scratch_directory


class KeyDispatcher:
    """Inject every permitted record; optionally fail like a lost-focus guard.

    Clicks are listed as "click" in `keys` and handed to `on_click(point)`.
    """
    def __init__(self, backend, *, fail_on=None, on_click=None):
        self.backend, self.fail_on, self.on_click = backend, fail_on, on_click
        self.stop_event, self.lock = Event(), Lock()
        self.rows, self.keys, self.held, self.buttons = [], [], set(), []
        self.error = None

    def start(self):
        self.thread = Thread(target=self.run, daemon=True)
        self.thread.start()
        return self

    def run(self):
        while not self.stop_event.is_set():
            record = self.backend.get_action(timeout=.01)
            if record is None:
                continue
            if record.kind == "key_down" and record.key == self.fail_on:
                with self.lock:
                    self.error = "Target window is not foreground"
                outcome = "skipped_shutdown"
            else:
                permitted = (record.kind == "key_up" and record.key in self.held) or self.backend.delivery_allowed(record)
                outcome = "injected" if permitted else "skipped_dependency"
                if permitted and record.kind == "mouse_click":
                    self.keys.append("click")
                    self.buttons.append(((record.x, record.y), record.button))
                    if self.on_click:
                        self.on_click((record.x, record.y))
                elif permitted and record.kind == "key_down":
                    self.held.add(record.key)
                    self.keys.append(record.key)
                elif permitted:
                    self.held.discard(record.key)
            with self.lock:
                self.rows.append(DeliveryRecord(record.sequence, time.monotonic(), record.kind, outcome, 1,
                                                1 if outcome == "injected" else 0, 0))
            self.backend.report_delivery(record, outcome)

    def deliveries(self):
        with self.lock:
            return tuple(self.rows)

    def stop(self, timeout):
        self.stop_event.set()
        self.backend.cancel(reason="fixture_stop")
        self.thread.join(timeout)
        return not self.thread.is_alive() and not self.held


def npc(hp, maximum=2000, distance=900):
    return {"present": True, "kind": None, "current_hp": hp, "max_hp": maximum, "distance": distance}


class SquadScene:
    """Fake feed: squadmates' buttons at fixed points; a click selects that squadmate's target.

    `targets` maps slot -> card; `buttons` lists the slots showing a button, or is
    called with this scene to change them as clicks arrive. `on_click(scene)`
    runs after each click, e.g. to request a stop.
    """
    POINTS = {slot: (300 + slot, 200 + slot) for slot in range(1, 10)}

    GUNS, ROCKETS = (1, 8), (2, 3, 4, 5, 6, 7)  # the Gemino loadout: lasers in 1 and 8

    def __init__(self, targets, buttons=None, on_click=None, hull=5005):
        self.targets, self.on_click_hook = targets, on_click
        self.buttons = sorted(targets) if buttons is None else buttons
        self.selected, self.sequence, self.clicks = None, 0, []
        self.hull, self.dispatcher, self.seen = hull, None, 0
        self.on = {"G": False, "F": False}  # what the slot outlines show
        self.repair_clicks = []

    def slot_states(self, image, scale):
        """G and F toggle what they fire; the game clears both when the selected target dies."""
        keys = self.dispatcher.keys if self.dispatcher else []
        for key in keys[self.seen:]:
            if key in self.on:
                self.on[key] = not self.on[key]
        self.seen = len(keys)
        card = self.targets.get(self.selected)
        if card is None or card.get("current_hp") == 0:
            self.on = {"G": False, "F": False}
        lit = (self.GUNS if self.on["G"] else ()) + (self.ROCKETS if self.on["F"] else ())
        return {slot: {"active": slot in lit, "in_arc": True} for slot in range(1, 9)}

    def click(self, point):
        if tuple(point) not in self.POINTS.values():
            self.repair_clicks.append(tuple(point))
            return
        self.selected = next(slot for slot, at in self.POINTS.items() if at == tuple(point))
        self.clicks.append(self.selected)
        if self.on_click_hook:
            self.on_click_hook(self)

    def __call__(self):
        self.sequence += 1
        at = time.monotonic()
        slots = self.buttons(self) if callable(self.buttons) else self.buttons
        card = self.targets.get(self.selected)
        fields = {"squad_targets": FieldValue({"buttons": [{"slot": slot, "point": list(self.POINTS[slot])}
                                                           for slot in slots], "reason": None}, at),
                  "distance": FieldValue(card["distance"] if card else None, at, bool(card),
                                         None if card else "unreadable"),
                  "asteroid_selected": FieldValue(False, at),
                  "selected_target": FieldValue(card or {"present": None}, at),
                  "hull_current": FieldValue(self.hull, at), "hull_max": FieldValue(5005, at),
                  "hud_scale": FieldValue({"scale": 1.0}, at)}
        return Snapshot(self.sequence, 1, self.sequence, at, at, "largehud-20261003", (2560, 1440), fields)


class NpcFightTests(unittest.TestCase):
    def run_squad(self, directory, scene, *, stop_when=None, timeout=6., fail_on=None, **options):
        made, stop = [], directory / "stop.request"
        deadline = time.monotonic() + timeout
        def factory(backend, journal):
            made.append(KeyDispatcher(backend, fail_on=fail_on, on_click=scene.click))
            scene.dispatcher = made[0]
            return made[0]
        def observe():
            if stop_when and stop_when(scene) or time.monotonic() > deadline:
                stop.write_text("done", encoding="utf-8")
            return scene()
        options = {"gap": (.05, .05), "delay": (.2, .2), "confirm_timeout": .6, "settle": 0,
                   "frame": lambda: Image.new("RGB", (2560, 1440)), "gun_slots": scene.GUNS,
                   "rocket_slots": scene.ROCKETS, **options}
        with patch("bsgo_offline.weapon_slots.slot_states", side_effect=scene.slot_states):
            result = run_npc_fight(directory / "run", dispatcher_factory=factory, configuration={},
                profile="largehud-20261003", cancel_file=stop,
                scope="synthetic", observe=observe, **{"frame_size": (2560, 1440), **options})
        return result, made[0].keys

    def test_a_fight_switches_the_chat_to_combat_log_and_records_what_a_kill_paid(self):
        scene = SquadScene({1: npc(2000)})
        chat = ChatScreen("wing", paid=lambda: ("line-titanium-8826.png",) if scene.targets[1]["current_hp"] == 0 else ())
        scene.click = chat.on_click(scene.click)
        with scratch_directory() as directory:
            def kill(s):
                if s.on["F"]:
                    s.targets[1]["current_hp"] = 0
                path = directory / "rewards.jsonl"
                return path.exists() and '"amount"' in path.read_text(encoding="utf-8")
            result, _ = self.run_squad(directory, scene, stop_when=kill, frame=chat.frame, frame_size=(3840, 2160))
            self.assertEqual(chat.tab_clicks, 1)
            self.assertEqual(result["rewards"]["totals"], {"Titanium": 8826})

    def test_squad_fires_at_the_first_target_in_range_and_skips_the_rest(self):
        scene = SquadScene({1: npc(2000, distance=3100), 3: npc(2000, distance=900), 6: npc(2000, distance=600)})
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, stop_when=lambda scene: scene.on["F"], stall_seconds=5)
        self.assertEqual(result["state"], "recorded", result)
        self.assertEqual(scene.clicks, [1, 3], "slot 6 is never tried once slot 3 is in range")
        self.assertEqual(keys[:4], ["click", "click", "G", "F"])
        last = result["last_target"]
        self.assertEqual((last["slot"], last["distance"], last["fire"]), (3, 900, True))
        self.assertEqual(last["tried"], [{"slot": 1, "reason": "out_of_range", "distance": 3100}])

    def test_weapons_stay_on_while_the_target_loses_hp_and_nothing_is_pressed_when_it_dies(self):
        # The user: keep weapons on for as long as there is a target to shoot.
        target = npc(2000)
        scene = SquadScene({2: target})
        looks = [0]
        def hp_drops(scene):
            looks[0] += 1
            if scene.on["G"]:
                target["current_hp"] = max(0, target["current_hp"] - 400)
            return target["current_hp"] == 0 and looks[0] > 12
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, stop_when=hp_drops, stall_seconds=5)
        self.assertEqual([key for key in keys if key != "click"], ["G", "F"], "on once; the kill stops them in the game")
        self.assertIn({"slot": 2, "reason": "dead", "distance": 900}, result["last_target"]["tried"],
                      "its button outlived the kill: checked, not fired at")
        self.assertEqual(result["kills"], 1)
        self.assertFalse(result["guns_left_on"] or result["rockets_left_on"])

    def test_a_toggle_the_game_dropped_mid_fight_goes_back_on(self):
        target = npc(2000)
        scene = SquadScene({2: target})
        dropped = [False]
        def drop_rockets_once(scene):
            if scene.on["F"] and not dropped[0]:
                dropped[0] = True
                scene.on["F"] = False  # the game cleared it (a reload, a switch)
            target["current_hp"] -= 50
            return scene.dispatcher is not None and scene.dispatcher.keys.count("F") >= 2
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, stop_when=drop_rockets_once, stall_seconds=5)
        self.assertEqual(keys[:4], ["click", "G", "F", "F"], "only F is pressed again")

    def test_a_target_given_up_alive_has_its_weapons_switched_off(self):
        # Slot 1's target never loses HP; the weapons would keep firing at it after the next pick.
        scene = SquadScene({1: npc(2000), 3: npc(1800)})
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, stall_seconds=.4,
                                          stop_when=lambda scene: len(scene.clicks) >= 2)
        self.assertEqual(result["outcomes"].get("no_damage"), 1, result)
        self.assertEqual(keys[:5], ["click", "G", "F", "G", "F"], "on, then off when given up")
        self.assertEqual(scene.clicks[:2], [1, 3], "the next pass starts after the abandoned squadmate")

    def test_a_stop_mid_fight_still_switches_the_weapons_off(self):
        scene = SquadScene({2: npc(2000)})
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, stall_seconds=5,
                                          stop_when=lambda scene: scene.on["G"] and scene.on["F"])
        self.assertEqual(keys, ["click", "G", "F", "G", "F"])
        self.assertFalse(result["guns_left_on"] or result["rockets_left_on"])
        self.assertTrue(result["cancel_requested"])

    def test_without_a_loadout_it_keeps_its_own_record_of_the_toggles(self):
        scene = SquadScene({2: npc(2000)})
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, stall_seconds=5, gun_slots=(), rocket_slots=(),
                                          stop_when=lambda scene: scene.dispatcher is not None
                                          and scene.dispatcher.keys.count("F") >= 1)
        self.assertEqual(keys, ["click", "G", "F", "G", "F"])

    def test_a_hull_1000_below_full_clicks_the_repair(self):
        scene = SquadScene({}, buttons=[], hull=3800)
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, timeout=1.)
        self.assertEqual(scene.repair_clicks, [(2560 - 333, 1440 - 111)])
        self.assertEqual(result["repairs"], 1)

    def test_auto_repair_off_never_clicks_it(self):
        scene = SquadScene({}, buttons=[], hull=3800)
        with scratch_directory() as directory:
            self.run_squad(directory, scene, timeout=1., repair_enabled=lambda: False)
        self.assertEqual(scene.repair_clicks, [])

    def test_squad_button_gone_after_a_click_is_not_clicked(self):
        # Slot 3's squadmate drops their target while slot 1 is being checked.
        scene = SquadScene({1: npc(2000, distance=3100), 3: npc(2000), 6: npc(2000, distance=1500)},
                           buttons=lambda scene: [1, 6] if scene.clicks else [1, 3, 6])
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, stall_seconds=5, stop_when=lambda scene: scene.on["F"])
        self.assertEqual(scene.clicks, [1, 6])
        self.assertEqual([row["reason"] for row in result["last_target"]["tried"]], ["out_of_range", "button_gone"])
        self.assertEqual(result["last_target"]["slot"], 6)

    def test_squad_with_nothing_in_range_pauses_and_starts_over(self):
        scene = SquadScene({1: npc(2000, distance=3100), 2: npc(2000, distance=4000)})
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, stop_when=lambda scene: len(scene.clicks) >= 4)
        self.assertEqual(scene.clicks[:4], [1, 2, 1, 2])
        self.assertNotIn("G", keys)
        self.assertGreaterEqual(result["skipped"].get("no_squad_target_in_range", 0), 1, result)
        self.assertEqual(result["reason"], "stopped")

    def test_squad_without_buttons_never_clicks(self):
        scene = SquadScene({}, buttons=[])
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, stop_when=lambda scene: scene.sequence >= 3)
        self.assertEqual(keys, [])
        self.assertGreaterEqual(result["skipped"].get("no_squad_targets", 0), 1, result)
        self.assertEqual(result["last_target"]["reason"], "no_squad_targets")

    def test_rescaled_hud_is_the_skip_reason(self):
        class Rescaled(SquadScene):
            def __call__(self):
                snapshot = super().__call__()
                at, fields = snapshot.acquired_at, dict(snapshot.fields)
                fields["squad_targets"] = FieldValue(None, at, False, "unreadable")
                fields["hud_layout"] = FieldValue({"status": "mismatch"}, at)
                return Snapshot(snapshot.sequence, 1, snapshot.sequence, at, at, "largehud-20261003",
                                (2560, 1440), fields)
        scene = Rescaled({}, buttons=[])
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, stop_when=lambda scene: scene.sequence >= 3)
        self.assertEqual(keys, [])
        self.assertEqual(result["last_target"]["reason"], "hud_layout_mismatch")

    def test_a_lost_focus_is_brought_back_and_the_fight_goes_on(self):
        # Live, a lost focus ended the run; the user: the app should bring the focus back.
        scene = SquadScene({2: npc(2000)})
        checks = []
        def focused():
            checks.append(time.monotonic())
            return len(checks) > 3  # away for the first checks, then back in front
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, stall_seconds=5, focused=focused,
                                          stop_when=lambda scene: scene.on["F"])
        self.assertEqual(keys[:3], ["click", "G", "F"])
        self.assertNotIn("game_window_not_in_front", result["reason"])
        self.assertGreater(len(checks), 3)

    def test_a_focus_that_never_comes_back_ends_the_run_with_its_cause(self):
        scene = SquadScene({2: npc(2000)})
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, focused=lambda: False, focus_wait=.6)
        self.assertEqual(result["state"], "blocked")
        self.assertIn("game_window_not_in_front", result["reason"])
        self.assertEqual(keys, [])

    def test_a_stop_while_waiting_for_a_fresh_image_ends_the_run_as_stopped(self):
        with scratch_directory() as directory:
            stop = directory / "stop.request"
            def observe():
                stop.write_text("done", encoding="utf-8")
                return None
            result = run_npc_fight(directory / "run", dispatcher_factory=lambda backend, journal: KeyDispatcher(backend),
                configuration={}, profile="p", frame_size=(2560, 1440), cancel_file=stop, observe=observe,
                scope="synthetic")
        self.assertEqual((result["state"], result["reason"]), ("recorded", "stopped"))

    def test_refused_key_ends_the_loop_with_its_cause(self):
        scene = SquadScene({2: npc(2000)})
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, fail_on="G", stall_seconds=5)
        self.assertEqual(result["state"], "blocked")
        self.assertIn("Target window is not foreground", result["reason"])
        self.assertEqual(keys, ["click"])

    def test_a_stop_after_guns_on_still_delivers_the_off_press(self):
        from bsgo_offline.manual_routines import GuardedManualRoutines
        with scratch_directory() as directory:
            made, stopped = [], [False]
            cancel = directory / "cancel"
            scene = SquadScene({2: npc(2000)})
            def factory(backend, journal):
                made.append(KeyDispatcher(backend, on_click=scene.click))
                return made[-1]
            def delivered(record, outcome):
                if record.key == "G" and record.kind == "key_down" and outcome == "injected":
                    stopped[0] = True  # F8 lands while the guns are on
                    cancel.write_text("explicit stop: stop everything (F8)", encoding="utf-8")
            routines = GuardedManualRoutines(source_factory=None, recognizer_factory=None,
                dispatcher_factory=factory, profile="largehud-20261003", window_id="1:2",
                frame_size=(2560, 1440), scope="synthetic", snapshot_provider=scene)
            # No slots: the loop keeps its own on/off record (this scene draws no weapon slots).
            with patch("bsgo_offline.loadout.FARM_GUN_SLOTS", ()), patch("bsgo_offline.loadout.FARM_ROCKET_SLOTS", ()):
                result = routines("npc_fight", output=directory / "run", cancel_file=cancel,
                    expected_target=None, assessment={}, on_progress=lambda path: None,
                    on_delivery=delivered, may_deliver=lambda: not stopped[0])
            self.assertEqual(made[-1].keys, ["click", "G", "G"])
            self.assertEqual(scene.clicks, [2])
            self.assertFalse(result["guns_left_on"])
            self.assertTrue(result["cancel_requested"])

    def test_bounds_are_validated(self):
        with scratch_directory() as directory:
            with self.assertRaises(ValueError):
                run_npc_fight(directory / "bad", dispatcher_factory=None, configuration={}, profile="p",
                              frame_size=(2560, 1440), cancel_file=directory / "x", observe=None)
            for options in ({"delay": (0, 1)}, {"delay": (2, 1)}, {"delay": (1, 11)}, {"delay": "1-2"},
                            {"gap": (0, .3)}, {"gap": (.3, .1)}, {"gap": (1, 6)}):
                with self.assertRaises(ValueError):
                    run_npc_fight(directory / "bad", dispatcher_factory=None, configuration={},
                        profile="p", frame_size=(1, 1), cancel_file=directory / "x", observe=lambda: None, **options)

    def test_controller_starts_without_scene_token_and_respects_owner(self):
        with scratch_directory() as directory:
            calls, release = [], Event()
            class Runner:
                supports_npc_fight = True
                def __call__(self, name, **kw):
                    calls.append(name)
                    release.wait(2)
                    return {"state": "recorded", "reason": "stopped",
                            "shutdown": {k: True for k in ("input_idle", "dispatcher", "recognition", "source")}}
            controller = ManualAssistController(directory / "c", snapshot_provider=lambda: None,
                runner=Runner(), activation_ready=lambda: None)
            state = controller.actions_snapshot()["routines"]["npc_fight"]
            self.assertTrue(state["available"] and state["ready"], state)
            self.assertTrue(controller.start_action("npc_fight")["accepted"])
            self.assertEqual(controller.start_action("npc_fight")["reason"], "input_owner_conflict")
            deadline = time.monotonic() + 2
            while not calls and time.monotonic() < deadline:
                time.sleep(.01)
            self.assertEqual(calls, ["npc_fight"])
            self.assertTrue(controller.stop_action("npc_fight")["accepted"])
            release.set()
            controller.close()

    def test_unsupported_runner_keeps_npc_fight_unavailable(self):
        with scratch_directory() as directory:
            controller = ManualAssistController(directory, snapshot_provider=snapshot,
                runner=lambda *a, **kw: None)
            self.assertFalse(controller.actions_snapshot()["routines"]["npc_fight"]["available"])
            self.assertEqual(controller.start_action("npc_fight")["reason"], "npc_fight_not_available")


if __name__ == "__main__":
    unittest.main()
