"""Wingman as its users drive it: the CLI client against the real dashboard server and the real
routine controller, with only the game side (the routine's body and the screen reading) faked."""
from threading import Event, Thread
import time
import unittest
from unittest.mock import patch

from bsgo_offline.manual_assist import ManualAssistController
from bsgo_offline.observer_ui import make_server
from bsgo_offline.state import FieldValue, Snapshot
from bsgo_offline.wingman import Wingman
from support import scratch_directory

DRAINED = {key: True for key in ("input_idle", "dispatcher", "recognition", "source")}


def scene():
    at = time.monotonic()
    values = {"asteroid_selected": False, "speed": 0, "hull_current": 5005, "hull_max": 5005, "view_revision": 1, "selection_track_id": 1}
    return Snapshot(1, 1, 1, at, at, "largehud-20261003", (4, 3),
                    {key: FieldValue(value, at) for key, value in values.items()}, window_id="42:17")


class Game:
    """Stands in for a routine's body: runs until told how to end, as a real run would."""
    supports_visible_scan = supports_spectris_farm = supports_npc_fight = True

    def __init__(self):
        self.started, self.finish, self.ending, self.cancels = Event(), Event(), {}, []

    def __call__(self, name, *, cancel_file, on_delivery, **_):
        on_delivery(None, "injected")
        self.started.set()
        while not self.finish.is_set():
            if cancel_file.exists():
                self.cancels.append(cancel_file.read_text(encoding="utf-8"))
                break
            time.sleep(.01)
        return {"state": "recorded", "reason": "ended", "final_stop_observed": True,
                "shutdown": DRAINED, **self.ending}

    def end(self, **ending):
        self.ending = ending
        self.finish.set()


class WingmanTests(unittest.TestCase):
    def setUp(self):
        self._scratch = scratch_directory()
        directory = self._scratch.__enter__()
        self.addCleanup(self._scratch.__exit__, None, None, None)
        self.game = Game()
        self.controller = ManualAssistController(directory / "session", snapshot_provider=scene, runner=self.game)
        self.addCleanup(self.controller.close)
        self.server = make_server(directory / "runs", 0, action_adapter=self.controller)
        Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        patcher = patch.object(Wingman, "focus", return_value=True)  # the one call into the real desktop
        patcher.start()
        self.addCleanup(patcher.stop)
        self.wingman = Wingman(self.server.server_port)

    def owner(self):
        return self.wingman.status()["owner"]

    def wait_for_idle(self):
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            if self.owner()["owner"] is None:
                return
            time.sleep(.02)
        self.fail(f"still owned: {self.owner()}")

    def start_farm(self, routine="gemino_farm"):
        reply = self.wingman.start(routine)
        self.assertTrue(reply["accepted"], reply)
        self.assertTrue(self.game.started.wait(2))
        return reply

    def test_a_run_shows_as_running_until_it_ends_then_its_switch_is_off(self):
        self.start_farm()
        self.assertEqual(self.owner()["owner"], "spectris_farm")
        self.game.end()
        self.wait_for_idle()
        self.assertFalse(self.wingman.status()["routines"]["spectris_farm"].get("active"))

    def test_the_switch_stops_a_run(self):
        self.start_farm()
        self.assertTrue(self.wingman.stop("spectris_farm")["accepted"])
        self.wait_for_idle()
        self.assertEqual(self.game.cancels, ["explicit stop: cli"])

    def test_auto_mine_ending_without_a_seen_stop_is_off_and_another_mode_can_start(self):
        # Live: Auto-mine ended on under_attack, the switch stayed on, and Gemino farm was locked out.
        reply = self.wingman.start("auto_mine", resources=["Water"])
        self.assertTrue(reply["accepted"], reply)
        self.assertTrue(self.game.started.wait(2))
        self.game.end(reason="under_attack", final_stop_observed=False)
        self.wait_for_idle()
        status = self.wingman.status()
        self.assertTrue(status["control"]["enabled"], status["control"])
        self.assertIn("navigation_stop_not_observed", status["routines"]["auto_mine"]["error"])
        self.game.started.clear()
        self.game.finish.clear()
        self.start_farm()
        self.assertEqual(self.owner()["owner"], "spectris_farm")
        self.game.end()

    def test_input_still_held_when_a_run_ends_blocks_everything_else(self):
        self.start_farm()
        self.game.end(shutdown={**DRAINED, "input_idle": False})
        deadline = time.monotonic() + 3
        while self.owner()["state"] != "faulted" and time.monotonic() < deadline:
            time.sleep(.02)
        self.assertEqual(self.owner()["state"], "faulted")
        self.assertEqual(self.wingman.status()["control"]["pause_reason"], "cleanup_unresolved")
        self.assertFalse(self.wingman.start("gemino_farm")["accepted"])

    def test_only_one_routine_runs_at_a_time(self):
        self.start_farm()
        self.assertFalse(self.wingman.start("npc_fight")["accepted"])
        self.game.end()
        self.wait_for_idle()

    def test_pause_blocks_starts_until_enabled_again(self):
        self.wingman.post("/api/startup", {"action": "pause_manual_actions"})
        self.assertFalse(self.wingman.status()["control"]["enabled"])
        self.start_farm()  # the CLI's start enables first, as its docs say
        self.game.end()
        self.wait_for_idle()

    def test_the_chosen_resources_are_kept(self):
        self.assertEqual(self.wingman.resources(["Water", "Titanium"])["resources"], ["Water", "Titanium"])
        self.assertEqual(self.wingman.status()["mining_resources"], ["Water", "Titanium"])


if __name__ == "__main__":
    unittest.main()
