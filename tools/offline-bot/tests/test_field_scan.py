"""Scan field: scan a view, move a little, scan again; the stop key always goes."""
import itertools
import time
import unittest

from bsgo_offline.field_scan import run_field_scan
from test_manual_assist import snapshot
from test_npc_fight import KeyDispatcher
from test_trace import scratch_directory


class Ship:
    """Speed follows the last throttle key; `hull` and `stuck` model trouble."""
    def __init__(self):
        self.dispatcher, self.hull, self.stuck = None, 5005, False
        self.sequence = itertools.count(1)

    def observe(self):
        keys = self.dispatcher.keys if self.dispatcher else []
        throttle = [key for key in keys if key in ("PageUp", "PageDown")]
        moving = bool(throttle) and (throttle[-1] == "PageUp" or self.stuck)
        return snapshot(sequence=next(self.sequence), speed=30 if moving else 0, hull=self.hull)


def view(resource="Tylium"):
    return {"state": "recorded", "reason": "visible_pass_complete",
            "visible_scan": {"clicks_sent": 3, "scan_inputs_sent": 2, "rows": [
                {"status": "scan_color_observed", "resource": resource},
                {"status": "scan_sent_result_unverified", "resource": None}]},
            "shutdown": {key: True for key in ("input_idle", "dispatcher", "recognition", "source")}}


class FieldScanTests(unittest.TestCase):
    def run_field(self, directory, ship, *, passes=None, during_move=None, heading=True, **kwargs):
        from unittest.mock import patch
        from PIL import Image
        if heading and "frame" not in kwargs:
            # A dense spot to steer toward; without one the run ends rather than flying blind.
            with patch("bsgo_offline.field_scan.dense_heading", return_value={"x": 1700, "y": 600, "rocks": 5}):
                return self.run_field(directory, ship, passes=passes, during_move=during_move, heading=False,
                                      frame=lambda: Image.new("RGB", (2560, 1440)), **kwargs)
        calls = []
        def scan_view(path):
            calls.append(path)
            return (passes or view)()
        def dispatcher(backend, journal):
            ship.dispatcher = KeyDispatcher(backend)
            if during_move:
                prior = backend.report_delivery
                def reported(record, outcome):
                    prior(record, outcome)
                    if record.key == "PageUp" and record.kind == "key_up":
                        during_move()
                backend.report_delivery = reported
            return ship.dispatcher
        result = run_field_scan(directory / "run", pass_runner=scan_view, dispatcher_factory=dispatcher,
            observe=ship.observe, configuration={}, profile="test", frame_size=(2560, 1440),
            cancel_file=directory / "cancel", scope="synthetic", max_distance=30, brake_margin=5, turn_seconds=.05,
            stop_timeout=1.5, **kwargs)
        return result, calls

    def test_scans_moves_and_scans_the_next_view(self):
        with scratch_directory() as directory:
            ship = Ship()
            result, calls = self.run_field(directory, ship, cycles=2)
            self.assertEqual(len(calls), 2)
            self.assertEqual([k for k in ship.dispatcher.keys if k != "click"], ["PageUp", "PageDown"])
            self.assertEqual((result["state"], result["reason"]), ("recorded", "cycle_limit_reached"))
            self.assertEqual((result["moves"], result["scans"], result["resources"]), (1, 4, {"Tylium": 2}))
            # Braking 5 m before 30 m.
            self.assertTrue(20 <= result["legs"][0]["travelled_m"] <= 30, result["legs"])
            self.assertTrue(result["final_stop_observed"])
            self.assertTrue(all(result["shutdown"].values()))
            # The panel's decision graph: what each pass found and where the ship went.
            decisions = result["loop"]["decisions"]
            self.assertEqual([row["kind"] for row in decisions], ["scanned", "heading", "moved", "scanned", "ended"])
            self.assertEqual((decisions[0]["found"], decisions[1]["rocks"]), (1, 5))  # one Tylium per view
            self.assertEqual(decisions[2]["travelled_m"], result["legs"][0]["travelled_m"])
            self.assertEqual(result["loop"]["step"], "ended")

    def test_a_pass_cut_short_at_once_is_scanned_again_before_any_move(self):
        # Live in Calibaan: the first pass ended at once and the ship moved off unscanned.
        with scratch_directory() as directory:
            ship, reasons = Ship(), iter(["view_changed_restart_scan", "visible_pass_complete"])
            def passes():
                outcome = view()
                outcome["reason"] = next(reasons, "visible_pass_complete")
                return outcome
            result, calls = self.run_field(directory, ship, passes=passes, cycles=2)
            self.assertEqual(len(calls), 2)
            self.assertIsNone(ship.dispatcher, "no input before a pass completed")
            self.assertEqual(result["loop"]["decisions"][0],
                             {**result["loop"]["decisions"][0], "kind": "scan_again", "reason": "view_changed_restart_scan"})

    def test_with_nothing_dense_to_steer_toward_it_ends_instead_of_flying_blind(self):
        from PIL import Image
        with scratch_directory() as directory:
            ship = Ship()
            result, _ = self.run_field(directory, ship, heading=False, frame=lambda: Image.new("RGB", (2560, 1440)))
            self.assertEqual((result["state"], result["reason"]), ("recorded", "no_dense_rocks_to_move_toward"))
            self.assertEqual(ship.dispatcher.keys, [])
            self.assertEqual(result["moves"], 0)

    def test_steers_toward_the_dense_spot_before_thrust(self):
        from unittest.mock import patch
        from PIL import Image
        with scratch_directory() as directory, patch("bsgo_offline.field_scan.dense_heading",
                return_value={"x": 1700, "y": 600, "rocks": 9}) as heading:
            ship = Ship()
            result, _ = self.run_field(directory, ship, cycles=2, frame=lambda: Image.new("RGB", (2560, 1440)))
            heading.assert_called_once()
            self.assertEqual(ship.dispatcher.keys, ["click", "PageUp", "PageDown"])
            self.assertEqual(result["legs"][0]["heading"]["rocks"], 9)

    def test_a_hull_below_half_while_moving_stops_and_ends(self):
        with scratch_directory() as directory:
            ship = Ship()
            result, calls = self.run_field(directory, ship, during_move=lambda: setattr(ship, "hull", 2400))
            self.assertEqual([k for k in ship.dispatcher.keys if k != "click"], ["PageUp", "PageDown"])
            self.assertIn("hull_below_half_while_moving", result["reason"])
            self.assertTrue(result["final_stop_observed"])
            self.assertEqual(len(calls), 1)

    def test_a_stop_request_while_moving_still_sends_the_stop_key(self):
        with scratch_directory() as directory:
            ship = Ship()
            result, _ = self.run_field(directory, ship, during_move=lambda: (directory / "cancel").touch())
            self.assertEqual([k for k in ship.dispatcher.keys if k != "click"], ["PageUp", "PageDown"])
            self.assertTrue(result["final_stop_observed"])
            self.assertTrue(result["cancel_requested"])

    def test_an_unobserved_stop_is_reported_so_ownership_is_kept(self):
        with scratch_directory() as directory:
            ship = Ship()
            ship.stuck = True
            result, _ = self.run_field(directory, ship, cycles=2)
            self.assertIn("stop_not_observed", result["reason"])
            self.assertFalse(result["final_stop_observed"])

    def test_a_stop_during_a_pass_is_a_normal_end(self):
        with scratch_directory() as directory:
            ship = Ship()
            def stopped():
                (directory / "cancel").touch()
                return {**view(), "state": "blocked", "reason": "cancel_requested"}
            result, calls = self.run_field(directory, ship, passes=stopped)
            self.assertEqual((result["state"], result["reason"]), ("recorded", "stopped"))
            self.assertIsNone(ship.dispatcher)

    def test_a_fatal_pass_ends_without_moving(self):
        with scratch_directory() as directory:
            ship = Ship()
            fatal = lambda: {**view(), "state": "blocked", "reason": "energy_reserve_unverified_or_low"}
            result, calls = self.run_field(directory, ship, passes=fatal)
            self.assertEqual(len(calls), 1)
            self.assertIsNone(ship.dispatcher)
            self.assertIn("energy_reserve", result["reason"])


class FieldScanControllerTests(unittest.TestCase):
    def test_starts_from_the_still_scene_token_and_keeps_ownership_without_a_seen_stop(self):
        from types import SimpleNamespace
        from bsgo_offline.manual_assist import ManualAssistController
        from test_manual_assist import request, drained
        from test_manual_scan_toggle import wait_for
        for stopped in (True, False):
            with self.subTest(stopped=stopped), scratch_directory() as directory:
                row, calls = snapshot(), []
                def runner(name, **kwargs):
                    calls.append(name)
                    kwargs["on_delivery"](SimpleNamespace(kind="key_down", key="PageUp"), "injected")
                    return {**drained(), "final_stop_observed": stopped}
                runner.supports_visible_scan = True
                controller = ManualAssistController(directory, snapshot_provider=lambda: row,
                                                    runner=runner, clock=lambda: row.acquired_at + .1)
                self.assertTrue(controller.actions_snapshot()["routines"]["scan_field"]["available"])
                body = request(controller)
                body["assessment_token"] = controller.actions_snapshot()["visible_assessment_context"]["token"]
                self.assertTrue(controller.start_action("scan_field", body)["accepted"])
                wait_for(lambda: calls)
                if stopped:
                    wait_for(lambda: controller.actions_snapshot()["ownership"]["owner"] is None)
                    self.assertTrue(controller.close())
                else:
                    # A ship possibly still moving: new actions stay blocked until recovery.
                    wait_for(lambda: controller.actions_snapshot()["ownership"]["state"] == "faulted")
                    self.assertEqual(controller.actions_snapshot()["ownership"]["owner"], "scan_field")
                self.assertEqual(calls, ["scan_field"])


if __name__ == "__main__":
    unittest.main()
