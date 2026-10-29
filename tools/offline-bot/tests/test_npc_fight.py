"""Experimental fight loop with a fake dispatcher; no native window or game calls.

Targets come from squadmates' target buttons by default; the older X loop is
still covered with selector="x".
"""
from threading import Event, Lock, Thread
import random
import time
import unittest

from bsgo_offline.native_input import DeliveryRecord
from bsgo_offline.npc_fight import run_npc_fight
from bsgo_offline.manual_assist import ManualAssistController
from bsgo_offline.state import FieldValue, Snapshot
from test_manual_assist import snapshot
from test_trace import scratch_directory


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

    def __init__(self, targets, buttons=None, on_click=None):
        self.targets, self.on_click_hook = targets, on_click
        self.buttons = sorted(targets) if buttons is None else buttons
        self.selected, self.sequence, self.clicks = None, 0, []

    def click(self, point):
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
                  "selected_target": FieldValue(card or {"present": None}, at)}
        return Snapshot(self.sequence, 1, self.sequence, at, at, "largehud-20261003", (2560, 1440), fields)


class NpcFightTests(unittest.TestCase):
    def run_loop(self, directory, **options):
        made, fail_on = [], options.pop("fail_on", None)
        def factory(backend, journal):
            made.append(KeyDispatcher(backend, fail_on=fail_on))
            return made[0]
        options.setdefault("selector", "x")
        result = run_npc_fight(directory / "run", dispatcher_factory=factory, configuration={"fixture": True},
            profile="largehud-20261003", frame_size=(2560, 1440), cancel_file=directory / "stop.request",
            scope="synthetic", **options)
        return result, made[0]

    def test_cycles_press_x_g_f_g_with_bounded_random_waits(self):
        waits = []
        class Recording(random.Random):
            def uniform(self, a, b):
                waits.append((a, b))
                return a
        with scratch_directory() as directory:
            started = time.monotonic()
            result, dispatcher = self.run_loop(directory, gap=(.1, .3), delay=(.2, .3), max_cycles=2, rng=Recording())
            self.assertEqual(result["state"], "recorded", result)
            self.assertEqual(dispatcher.keys, ["X", "G", "F", "G", "F", "X", "G", "F", "G", "F"])
            self.assertEqual(result["presses"], {"X": 2, "G": 4, "F": 4})
            self.assertFalse(result["guns_left_on"])
            gaps = [(.1, .3)] * 5
            self.assertEqual(waits, gaps + [(.2, .3)] + gaps, "a gap before every key, a pause between cycles")
            self.assertGreaterEqual(time.monotonic() - started, .4)
            self.assertTrue(all(result["shutdown"].values()))

    def test_cancel_stops_before_the_next_key(self):
        with scratch_directory() as directory:
            stop = directory / "stop.request"
            def cancel_after_first(cycle):
                stop.write_text("stop", encoding="utf-8")
            result, dispatcher = self.run_loop(directory, delay=(.2, .2), on_cycle=cancel_after_first)
            self.assertEqual(dispatcher.keys, ["X", "G", "F", "G", "F"])
            self.assertTrue(result["cancel_requested"])
            self.assertEqual(result["reason"], "stopped")

    def test_stop_during_the_burst_still_turns_the_guns_off(self):
        with scratch_directory() as directory:
            stop = directory / "stop.request"
            calls = []
            class StopMidBurst(random.Random):
                def uniform(self, a, b):
                    calls.append((a, b))
                    if len(calls) == 3:  # the gap after G turned the guns on
                        stop.write_text("stop", encoding="utf-8")
                    return a
            result, dispatcher = self.run_loop(directory, gap=(.1, .3), delay=(.2, .2), rng=StopMidBurst())
            self.assertEqual(dispatcher.keys, ["X", "G", "G"])
            self.assertFalse(result["guns_left_on"])
            self.assertTrue(result["cancel_requested"])

    def test_controller_pause_after_guns_on_still_delivers_the_off_press(self):
        from bsgo_offline.manual_routines import GuardedManualRoutines
        with scratch_directory() as directory:
            made, paused = [], [False]
            cancel = directory / "cancel"
            scene = SquadScene({2: npc(2000)})
            def factory(backend, journal):
                made.append(KeyDispatcher(backend, on_click=scene.click))
                return made[0]
            def delivered(record, outcome):
                if record.key == "G" and record.kind == "key_down" and outcome == "injected":
                    paused[0] = True  # F8 lands while the guns are on
                    cancel.write_text("paused", encoding="utf-8")
            routines = GuardedManualRoutines(source_factory=None, recognizer_factory=None,
                dispatcher_factory=factory, profile="largehud-20261003", window_id="1:2",
                frame_size=(2560, 1440), scope="synthetic", snapshot_provider=scene)
            result = routines("npc_fight", output=directory / "run", cancel_file=cancel,
                expected_target=None, assessment={}, on_progress=lambda path: None,
                on_delivery=delivered, may_deliver=lambda: not paused[0])
            self.assertEqual(made[0].keys, ["click", "G", "G"])
            self.assertEqual(scene.clicks, [2])
            self.assertFalse(result["guns_left_on"])
            self.assertTrue(result["cancel_requested"])

    def test_refused_key_ends_the_loop_with_its_cause(self):
        with scratch_directory() as directory:
            result, dispatcher = self.run_loop(directory, delay=(.2, .2), fail_on="G", max_cycles=5)
            self.assertEqual(result["state"], "blocked")
            self.assertIn("Target window is not foreground", result["reason"])
            self.assertEqual(dispatcher.keys, ["X"])

    def test_target_check_after_x_decides_whether_to_fire(self):
        # Each X gets the next scene from this list, captured after the press.
        scenes = [{"distance": 886, "asteroid_selected": False},
                  {"distance": None, "asteroid_selected": False},
                  {"distance": 3100, "asteroid_selected": False},
                  {"distance": 700, "asteroid_selected": True},
                  "stale",
                  {"distance": 1449, "asteroid_selected": False}]
        current = {"scene": None, "x_at": 0.}
        sequence = [0]
        def observe():
            scene = current["scene"]
            sequence[0] += 1
            at = current["x_at"] - 1 if scene == "stale" else time.monotonic()
            values = {} if scene == "stale" else scene
            fields = {name: FieldValue(value, at, value is not None, None if value is not None else "unreadable")
                      for name, value in values.items()}
            return Snapshot(sequence[0], 1, sequence[0], at, at, "largehud-20261003", (2560, 1440), fields)
        with scratch_directory() as directory:
            made = []
            def factory(backend, journal):
                dispatcher = KeyDispatcher(backend)
                def run():
                    # Advance the scene whenever X is delivered.
                    while not dispatcher.stop_event.is_set():
                        record = backend.get_action(timeout=.01)
                        if record is None:
                            continue
                        permitted = (record.kind == "key_up" and record.key in dispatcher.held) or backend.delivery_allowed(record)
                        outcome = "injected" if permitted else "skipped_dependency"
                        if permitted and record.kind == "key_down":
                            dispatcher.held.add(record.key)
                            dispatcher.keys.append(record.key)
                            if record.key == "X":
                                current["scene"] = scenes[dispatcher.keys.count("X") - 1]
                                current["x_at"] = time.monotonic()
                        elif permitted:
                            dispatcher.held.discard(record.key)
                        with dispatcher.lock:
                            dispatcher.rows.append(DeliveryRecord(record.sequence, time.monotonic(), record.kind,
                                outcome, 1, 1 if permitted else 0, 0))
                        backend.report_delivery(record, outcome)
                dispatcher.run = run
                made.append(dispatcher)
                return dispatcher
            stop = directory / "stop.request"
            def after_x_count():
                if made and made[0].keys.count("X") >= len(scenes):
                    stop.write_text("done", encoding="utf-8")
            result = run_npc_fight(directory / "run", dispatcher_factory=factory, configuration={},
                profile="largehud-20261003", frame_size=(2560, 1440), cancel_file=stop, scope="synthetic",
                delay=(.2, .2), observe=observe, confirm_timeout=.6, selector="x",
                max_range=2500, on_cycle=lambda n: after_x_count())
            keys = made[0].keys
            self.assertEqual(keys[:5], ["X", "G", "F", "G", "F"], "886 m fires")
            self.assertEqual(keys.count("X"), len(scenes))
            self.assertEqual(result["fired"], 2, result)
            self.assertEqual(result["skipped"], {"no_target": 1, "out_of_range": 1,
                                                 "asteroid_selected": 1, "no_fresh_image": 1})
            self.assertEqual(result["presses"]["G"], 4)
            self.assertEqual(result["last_target"]["distance"], 1449)
            self.assertFalse(result["guns_left_on"])
            import json
            loop = json.loads((directory / "run" / "status.json").read_text(encoding="utf-8"))["execution"]["loop"]
            self.assertEqual((loop["fired"], loop["skipped"], loop["checked"]), (2, 4, True))
            self.assertIn(loop["step"], ("select", "check", "fire", "pause"))

    def test_rescaled_hud_is_the_skip_reason_instead_of_no_target(self):
        made, sequence, stop = [], [0], []
        layouts = iter([{"status": "confirming"}, {"status": "mismatch", "reason": "hud_layout_mismatch"}])
        def observe():
            if made and made[0].keys.count("X") >= 2:
                stop[0].write_text("done", encoding="utf-8")
            at = time.monotonic() + .05  # clearly after X even on a coarse clock
            sequence[0] += 1
            layout = next(layouts, {"status": "mismatch", "reason": "hud_layout_mismatch"})
            fields = {"distance": FieldValue(None, at, False, "distance_geometry_incomplete"),
                      "asteroid_selected": FieldValue(False, at),
                      "hud_layout": FieldValue(layout, at)}
            return Snapshot(sequence[0], 1, sequence[0], at, at, "largehud-20261003", (2560, 1440), fields)
        with scratch_directory() as directory:
            stop.append(directory / "stop.request")
            def factory(backend, journal):
                made.append(KeyDispatcher(backend))
                return made[0]
            result = run_npc_fight(directory / "run", dispatcher_factory=factory, configuration={},
                profile="largehud-20261003", frame_size=(2560, 1440), cancel_file=stop[0],
                scope="synthetic", delay=(.2, .2), observe=observe, confirm_timeout=.6, settle=0,
                selector="x")
        self.assertEqual(made[0].keys.count("G"), 0, "nothing fires without a readable target")
        self.assertEqual(result["skipped"], {"no_target": 1, "hud_layout_mismatch": 1}, result)
        self.assertEqual(result["last_target"]["reason"], "hud_layout_mismatch")

    def run_engagement(self, script, stop_after_x=3, **options):
        """script(x_count, bursts_since_x) -> selected_target card dict or None.

        The run stops at the X press number `stop_after_x`, so every test ends.
        """
        made, sequence, stop = [], [0], []
        def observe():
            keys = made[0].keys if made else []
            x_count = keys.count("X")
            if x_count >= stop_after_x and stop:
                stop[0].write_text("done", encoding="utf-8")
            since = keys[len(keys) - keys[::-1].index("X"):] if "X" in keys else []
            at = time.monotonic()
            card = script(x_count, since.count("G") // 2)
            sequence[0] += 1
            fields = {"distance": FieldValue(card["distance"] if card else None, at, bool(card),
                                             None if card else "unreadable"),
                      "asteroid_selected": FieldValue(False, at),
                      "selected_target": FieldValue(card or {"present": None}, at)}
            return Snapshot(sequence[0], 1, sequence[0], at, at, "largehud-20261003", (2560, 1440), fields)
        with scratch_directory() as directory:
            stop.append(directory / "stop.request")
            def factory(backend, journal):
                made.append(KeyDispatcher(backend))
                return made[0]
            result = run_npc_fight(directory / "run", dispatcher_factory=factory, configuration={},
                profile="largehud-20261003", frame_size=(2560, 1440), cancel_file=directory / "stop.request",
                scope="synthetic", gap=(.05, .05), delay=(.2, .2), observe=observe, confirm_timeout=.6,
                settle=0, selector="x", **options)
            return result, made[0].keys

    npc = staticmethod(npc)

    def test_stays_on_a_target_while_hp_drops_and_moves_on_when_it_dies(self):
        drops = [2000, 1500, 900, 300, 0]
        def script(x_count, bursts):
            if x_count == 1:
                return self.npc(drops[min(bursts, 4)])
            return self.npc(3000, 3000, 1200)  # second target never loses HP
        result, keys = self.run_engagement(script, stall_seconds=.7)
        # Four bursts take target 1 from 2000 to 0 HP with no X in between, then X.
        first = keys[:keys.index("X", 1)]
        self.assertEqual(first, ["X"] + ["G", "F", "G", "F"] * 4)
        self.assertEqual(result["kills"], 1)
        self.assertEqual(result["outcomes"].get("killed"), 1)
        self.assertFalse(result["guns_left_on"])

    def test_target_without_damage_is_abandoned_after_the_stall_time(self):
        result, keys = self.run_engagement(lambda x, b: self.npc(2000), stall_seconds=.5)
        self.assertGreaterEqual(keys.count("X"), 2, "no damage means move on with X")
        self.assertGreaterEqual(result["outcomes"].get("no_damage", 0), 1)
        self.assertEqual(result["kills"], 0)

    def test_vanished_damaged_target_counts_as_a_kill_and_a_switch_ends_it(self):
        def script(x_count, bursts):
            if x_count == 1:
                return self.npc(1200) if bursts < 2 else None  # card gone after damage
            if x_count == 2:
                return self.npc(800) if bursts < 1 else self.npc(5000, 5000)  # another target took over
            return None
        result, keys = self.run_engagement(script, stall_seconds=5)
        self.assertEqual(result["outcomes"].get("gone"), 1)
        self.assertEqual(result["outcomes"].get("switched"), 1)
        self.assertEqual(result["kills"], 1)

    def run_squad(self, directory, scene, **options):
        made = []
        def factory(backend, journal):
            made.append(KeyDispatcher(backend, on_click=scene.click))
            return made[0]
        options = {"gap": (.05, .05), "delay": (.2, .2), "confirm_timeout": .6, "settle": 0, **options}
        result = run_npc_fight(directory / "run", dispatcher_factory=factory, configuration={},
            profile="largehud-20261003", frame_size=(2560, 1440), cancel_file=directory / "stop.request",
            scope="synthetic", observe=scene, **options)
        return result, made[0].keys

    def test_squad_fires_at_the_first_target_in_range_and_skips_the_rest(self):
        scene = SquadScene({1: npc(2000, distance=3100), 3: npc(2000, distance=900), 6: npc(2000, distance=600)})
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, max_cycles=1)
        self.assertEqual(result["state"], "recorded", result)
        self.assertEqual(scene.clicks, [1, 3], "slot 6 is never tried once slot 3 is in range")
        self.assertEqual(keys, ["click", "click", "G", "F", "G", "F"])
        self.assertEqual(result["clicks"], 2)
        self.assertEqual(result["presses"]["X"], 0)
        last = result["last_target"]
        self.assertEqual((last["slot"], last["distance"], last["fire"]), (3, 900, True))
        self.assertEqual(last["tried"], [{"slot": 1, "reason": "out_of_range", "distance": 3100}])

    def test_squad_button_gone_after_a_click_is_not_clicked(self):
        # Slot 3's squadmate drops their target while slot 1 is being checked.
        scene = SquadScene({1: npc(2000, distance=3100), 3: npc(2000), 6: npc(2000, distance=1500)},
                           buttons=lambda scene: [1, 6] if scene.clicks else [1, 3, 6])
        with scratch_directory() as directory:
            result, keys = self.run_squad(directory, scene, max_cycles=1)
        self.assertEqual(scene.clicks, [1, 6])
        self.assertEqual([row["reason"] for row in result["last_target"]["tried"]], ["out_of_range", "button_gone"])
        self.assertEqual(result["last_target"]["slot"], 6)

    def test_squad_with_nothing_in_range_pauses_and_starts_over(self):
        with scratch_directory() as directory:
            stop = directory / "stop.request"
            def stop_after_two_passes(scene):
                if len(scene.clicks) >= 4:
                    stop.write_text("done", encoding="utf-8")
            scene = SquadScene({1: npc(2000, distance=3100), 2: npc(2000, distance=4000)},
                               on_click=stop_after_two_passes)
            result, keys = self.run_squad(directory, scene)
        self.assertEqual(scene.clicks, [1, 2, 1, 2])
        self.assertNotIn("G", keys)
        self.assertEqual(result["skipped"], {"no_squad_target_in_range": 1}, result)
        self.assertEqual(result["reason"], "stopped")

    def test_squad_without_buttons_never_clicks(self):
        with scratch_directory() as directory:
            stop = directory / "stop.request"
            def buttons(scene):
                if scene.sequence >= 3:
                    stop.write_text("done", encoding="utf-8")
                return []
            scene = SquadScene({}, buttons=buttons)
            result, keys = self.run_squad(directory, scene)
        self.assertEqual(keys, [])
        self.assertGreaterEqual(result["skipped"].get("no_squad_targets", 0), 1, result)
        self.assertEqual(result["last_target"]["reason"], "no_squad_targets")

    def test_squad_moves_past_a_target_that_takes_no_damage(self):
        with scratch_directory() as directory:
            stop = directory / "stop.request"
            def stop_at_second_click(scene):
                if len(scene.clicks) >= 2:
                    stop.write_text("done", encoding="utf-8")
            # Slot 1's target never loses HP; slot 3's would.
            scene = SquadScene({1: npc(2000), 3: npc(1800)}, on_click=stop_at_second_click)
            result, keys = self.run_squad(directory, scene, stall_seconds=.4)
        self.assertEqual(result["outcomes"], {"no_damage": 1}, result)
        self.assertEqual(scene.clicks, [1, 3], "the next pass starts after the abandoned squadmate")

    def test_squad_selector_needs_an_observation_feed(self):
        with scratch_directory() as directory:
            with self.assertRaises(ValueError):
                run_npc_fight(directory / "bad", dispatcher_factory=None, configuration={}, profile="p",
                              frame_size=(2560, 1440), cancel_file=directory / "x")
            with self.assertRaises(ValueError):
                run_npc_fight(directory / "bad", dispatcher_factory=None, configuration={}, profile="p",
                              frame_size=(2560, 1440), cancel_file=directory / "x", selector="tab",
                              observe=lambda: None)

    def test_delay_bounds_are_validated(self):
        with scratch_directory() as directory:
            for options in ({"delay": (0, 1)}, {"delay": (2, 1)}, {"delay": (1, 11)}, {"delay": "1-2"},
                            {"gap": (0, .3)}, {"gap": (.3, .1)}, {"gap": (1, 6)}):
                with self.assertRaises(ValueError):
                    run_npc_fight(directory / "bad", dispatcher_factory=None, configuration={},
                        profile="p", frame_size=(1, 1), cancel_file=directory / "x", **options)

    def test_controller_starts_without_scene_token_and_respects_pause_and_owner(self):
        with scratch_directory() as directory:
            calls, release = [], Event()
            class Runner:
                supports_npc_fight = True
                def __call__(self, name, **kw):
                    calls.append(name)
                    release.wait(2)
                    return {"state": "recorded", "reason": "stopped",
                            "shutdown": {k: True for k in ("input_idle", "dispatcher", "recognition", "source")}}
            paused = ManualAssistController(directory / "p", snapshot_provider=snapshot, paused=True, runner=Runner())
            self.assertFalse(paused.start_action("npc_fight")["accepted"])
            controller = ManualAssistController(directory / "c", snapshot_provider=lambda: None, paused=False,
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
            controller = ManualAssistController(directory, snapshot_provider=snapshot, paused=False,
                runner=lambda *a, **kw: None)
            self.assertFalse(controller.actions_snapshot()["routines"]["npc_fight"]["available"])
            self.assertEqual(controller.start_action("npc_fight")["reason"], "npc_fight_not_available")


if __name__ == "__main__":
    unittest.main()
