"""Wingman as its users drive it: the CLI client against the real dashboard server and the real
routine controller, with only the game side (the routine's body and the screen reading) faked."""
from http.client import HTTPConnection
import json
from threading import Event, Thread
from types import SimpleNamespace
import time
import unittest
from unittest.mock import Mock, patch

from bsgo_offline.manual_assist import ManualAssistController
from bsgo_offline.manual_routines import GuardedManualRoutines
from bsgo_offline.observer_ui import TailnetAccess, make_server
from bsgo_offline.state import FieldValue, Snapshot
from bsgo_offline.wingman import Wingman
from support import scratch_directory

PHONE = TailnetAccess("https://workstation.example.ts.net:8447", "owner@example.com")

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
        self.assessment = None

    def __call__(self, name, *, cancel_file, on_delivery, assessment=None, **_):
        self.assessment = assessment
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
        self.server = make_server(directory / "runs", 0, action_adapter=self.controller,
                                  tailnet=PHONE)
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

    def test_farm_presets_start_spectris_farm_with_their_targets_prey_and_hp_limit(self):
        for preset, wanted in (("gemino_farm", (["Drones"], "blue", 1000000, None, None)),
                               ("bonamist_farm", (["Platforms", "Drones"], "yellow", 2000, 4250, True))):
            with self.subTest(preset):
                self.game.started.clear(); self.game.finish.clear()
                self.start_farm(preset)
                self.assertEqual(self.owner()["owner"], "spectris_farm")
                a = self.game.assessment
                self.assertEqual((list(a["targets"]), a["prey"], a["max_hp"], a.get("platform_hp"),
                                  a.get("drones_beside_platforms")), wanted)
                self.game.end()
                self.wait_for_idle()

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

    def test_the_phone_panel_opens_from_a_link_and_controls_the_desktop_routine(self):
        proxy_headers = {
            "Host": "workstation.example.ts.net:8447",
            "X-Forwarded-Host": "workstation.example.ts.net:8447",
            "X-Forwarded-Proto": "https",
            "Tailscale-User-Login": PHONE.login,
        }

        def request(method, path, payload=None, **headers):
            if payload is not None:
                headers["Content-Type"] = "application/json"
                headers.setdefault("Origin", PHONE.origin)
            connection = HTTPConnection("127.0.0.1", self.server.server_port, timeout=3)
            try:
                connection.request(method, path, None if payload is None else json.dumps(payload),
                                   headers=headers)
                response = connection.getresponse()
                return response.status, response.read()
            finally:
                connection.close()

        link_headers = {
            **proxy_headers,
            "Sec-Fetch-Site": "cross-site",
            "Sec-Fetch-Mode": "navigate",
            "Sec-Fetch-Dest": "document",
        }
        status, page = request("GET", "/", **link_headers)
        self.assertEqual(status, 200)
        self.assertIn(b'<title>Wingman</title>', page)
        self.assertEqual(request("GET", "/api/manual-actions", **link_headers)[0], 403)
        self.assertEqual(request("GET", "/", **{
            **link_headers, "Sec-Fetch-Dest": "iframe",
        })[0], 403)
        self.assertEqual(request("GET", "/", **{
            **link_headers, "Sec-Fetch-Mode": "cors", "Sec-Fetch-Dest": "empty",
        })[0], 403)
        rewritten_host = {key: value for key, value in proxy_headers.items() if key != "Host"}
        self.assertEqual(request("GET", "/", **rewritten_host)[0], 200)
        self.assertEqual(request("GET", "/api/dock", **proxy_headers)[0], 403)

        pause = {"action": "pause_manual_actions"}
        start = {"action": "start", "routine": "spectris_farm",
                 "request": {"targets": ["Platforms", "Drones"]}}
        other_user = {**proxy_headers, "Tailscale-User-Login": "another@example.com"}
        self.assertEqual(request("GET", "/", **other_user)[0], 403)
        self.assertEqual(request("POST", "/api/manual-actions", start, **other_user)[0], 403)
        no_identity = {k: v for k, v in link_headers.items() if k != "Tailscale-User-Login"}
        self.assertEqual(request("GET", "/", **no_identity)[0], 403)
        self.assertEqual(request("POST", "/api/startup", pause, **link_headers)[0], 403)

        self.assertEqual(request("POST", "/api/manual-actions", start, **{
            **proxy_headers, "Origin": "https://unrelated.example",
        })[0], 403)
        self.assertFalse(self.game.started.is_set())

        self.assertEqual(request("POST", "/api/manual-actions", start, **proxy_headers)[0], 200)
        self.assertTrue(self.game.started.wait(2))
        self.assertEqual(self.owner()["owner"], "spectris_farm")
        self.assertEqual(request("POST", "/api/startup", pause, **proxy_headers)[0], 200)
        self.wait_for_idle()
        self.assertFalse(self.wingman.status()["control"]["enabled"])

    def test_stop_movement_sends_one_page_down_even_while_actions_are_paused(self):
        dispatcher = Mock()
        dispatcher.dispatch.return_value = SimpleNamespace(outcome="injected")
        dispatcher.stop.return_value = True
        runner = GuardedManualRoutines(source_factory=None, recognizer_factory=None,
            dispatcher_factory=lambda backend, journal: dispatcher, profile="largehud-20261003",
            window_id="42:17", frame_size=(4, 3), scope="synthetic")
        self.game.stop_movement = runner.stop_movement
        self.wingman.post("/api/startup", {"action": "pause_manual_actions"})
        reply = self.wingman.post("/api/startup", {"action": "stop_movement"})
        self.assertTrue(reply["accepted"], reply)
        self.assertEqual(reply["reason"], "stop_movement_sent")
        self.assertEqual([(call.args[0].kind, call.args[0].key)
                          for call in dispatcher.dispatch.call_args_list],
                         [("key_down", "PageDown"), ("key_up", "PageDown")])
        dispatcher.stop.assert_called_once()
        self.assertFalse(self.wingman.status()["control"]["enabled"])

    def test_close_map_presses_n_only_while_the_galaxy_map_shows(self):
        # Live: Auto-mine's closing N was refused under the map, and with the HUD hidden no
        # routine could start; the map is closed from Wingman instead.
        from pathlib import Path
        from PIL import Image
        fixtures = Path(__file__).parent / "fixtures" / "galaxy_map"
        with Image.open(fixtures / "map-open-4k.png") as image:
            galaxy = image.convert("RGB")
        with Image.open(fixtures / "flight-hatir-2560.png") as image:
            flight = image.convert("RGB")
        dispatcher = Mock()
        dispatcher.dispatch.return_value = SimpleNamespace(outcome="injected")
        dispatcher.stop.return_value = True
        presses = lambda: [call.args[0].key for call in dispatcher.dispatch.call_args_list
                           if call.args[0].kind == "key_down"]
        class Source:
            def next_sample(self, stop):
                return SimpleNamespace(to_image=lambda: (galaxy if not presses() else flight).copy())
            def close(self):
                pass
        runner = GuardedManualRoutines(source_factory=lambda interval: Source(), recognizer_factory=None,
            dispatcher_factory=lambda backend, journal: dispatcher, profile="largehud-20261003",
            window_id="42:17", frame_size=(4, 3), scope="synthetic")
        self.game.close_map = lambda: runner.close_map(settle=0)
        reply = self.wingman.post("/api/startup", {"action": "close_map"})
        self.assertTrue(reply["accepted"], reply)
        self.assertEqual(reply["reason"], "map_closed")
        self.assertEqual(presses(), ["N"])
        reply = self.wingman.post("/api/startup", {"action": "close_map"})
        self.assertEqual(reply["reason"], "map_not_open")
        self.assertEqual(presses(), ["N"], "no map, no key: N would open it")

    def test_stop_movement_lets_running_navigation_brake_on_cancel(self):
        self.game.stop_movement = Mock()
        reply = self.wingman.start("auto_mine", resources=["Water"])
        self.assertTrue(reply["accepted"], reply)
        self.assertTrue(self.game.started.wait(2))
        reply = self.wingman.post("/api/startup", {"action": "stop_movement"})
        self.assertTrue(reply["accepted"], reply)
        self.assertEqual(reply["reason"], "stopping_navigation")
        self.wait_for_idle()
        self.assertEqual(self.game.cancels, ["explicit stop: stop movement"])
        self.game.stop_movement.assert_not_called()

    def test_stop_movement_never_sends_to_another_foreground_window(self):
        self.game.stop_movement = Mock()
        self.controller.activation_ready = lambda: "waiting_for_game_focus"
        reply = self.wingman.post("/api/startup", {"action": "stop_movement"})
        self.assertFalse(reply["accepted"])
        self.assertEqual(reply["reason"], "waiting_for_game_focus")
        self.game.stop_movement.assert_not_called()

    def test_the_chosen_resources_are_kept(self):
        self.assertEqual(self.wingman.resources(["Water", "Titanium"])["resources"], ["Water", "Titanium"])
        self.assertEqual(self.wingman.status()["mining_resources"], ["Water", "Titanium"])


if __name__ == "__main__":
    unittest.main()
