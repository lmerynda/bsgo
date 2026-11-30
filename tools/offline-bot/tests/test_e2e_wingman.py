"""Wingman as its users drive it: the CLI client against the real dashboard server and the real
routine controller, with only the game side (the routine's body and the screen reading) faked."""
from contextlib import redirect_stdout
from http.client import HTTPConnection
import io
import json
import threading
from threading import Event, Thread
from types import SimpleNamespace
import time
import unittest
from unittest.mock import Mock, patch

from bsgo_offline import event_log
from bsgo_offline.easy_launcher import GAME_TITLE, EasyLauncher
from bsgo_offline.manual_assist import ManualAssistController
from bsgo_offline.manual_assist_session import run_manual_assist_session
from bsgo_offline.manual_routines import GuardedManualRoutines
from bsgo_offline.observer_ui import TailnetAccess, make_server
from bsgo_offline.state import FieldValue, Snapshot
from bsgo_offline.native_capture import WindowGeometry
from bsgo_offline import wingman as wingman_cli
from bsgo_offline.wingman import Wingman
from support import scratch_directory
from test_dashboard_session import Capture, recognizer

PHONE = TailnetAccess("https://workstation.example.ts.net:8447", "owner@example.com")

DRAINED = {key: True for key in ("input_idle", "dispatcher", "recognition", "source")}


def scene():
    at = time.monotonic()
    values = {"asteroid_selected": False, "speed": 0, "hull_current": 5005, "hull_max": 5005, "view_revision": 1, "selection_track_id": 1}
    return Snapshot(1, 1, 1, at, at, "largehud-20261003", (4, 3),
                    {key: FieldValue(value, at) for key, value in values.items()}, window_id="42:17")


class Game:
    """Stands in for a routine's body: runs until told how to end, as a real run would."""
    supports_visible_scan = supports_spectris_farm = supports_npc_fight = supports_auto_mine = True

    def __init__(self):
        self.started, self.finish, self.ending, self.cancels = Event(), Event(), {}, []
        self.assessment = None
        self.forward = []  # each bring_game_forward's stop Event
        self.in_front, self.forwarding = Event(), Event()
        self.in_front.set()

    def __call__(self, name, *, cancel_file, on_delivery, assessment=None, **_):
        self.assessment = assessment
        self.finish.clear()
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
        self.started.clear()
        self.ending = ending
        self.finish.set()

    def bring_game_forward(self, stop):
        """The desktop step after a Windows interruption: in front once `in_front` is set."""
        self.forward.append(stop)
        self.forwarding.set()
        while not self.in_front.is_set() and not stop.is_set():
            time.sleep(.01)
        return self.in_front.is_set() and not stop.is_set()


class WingmanTests(unittest.TestCase):
    def setUp(self):
        self._scratch = scratch_directory()
        directory = self._scratch.__enter__()
        self.addCleanup(self._scratch.__exit__, None, None, None)
        self.events = directory / "events"
        event_log.start(self.events / "20261124-085935-test.jsonl")
        self.addCleanup(event_log.stop)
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

    def test_a_run_that_fails_by_itself_is_handed_to_claude_and_a_user_stop_is_not(self):
        from bsgo_offline.escalate import Escalation
        launched = []
        hand = Escalation(self.events / "hand-over.json", running=lambda: False,
                          launch=lambda command, cwd: launched.append(command) or "backgrounded")
        self.controller.on_run_end = hand.handle
        self.start_farm()
        self.assertTrue(self.wingman.stop("spectris_farm")["accepted"])
        self.wait_for_idle()
        self.game.started.clear(); self.game.finish.clear()
        reply = self.wingman.start("auto_mine", resources=["Water"])
        self.assertTrue(reply["accepted"], reply)
        self.assertTrue(self.game.started.wait(2))
        self.game.end(reason="no_rocks_in_view")
        self.wait_for_idle()
        deadline = time.monotonic() + 3
        while not launched and time.monotonic() < deadline:
            time.sleep(.02)
        (command,) = launched  # the user's stop of the farm started nothing
        self.assertIn("--bg", command)
        self.assertIn("Routine: auto_mine.", command[-1])
        self.assertIn("skipped", [row["kind"] for row in self.logged() if row["source"] == "escalation"])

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
                                  a.get("all_rockets")), wanted)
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
        self.assertEqual(self.wingman.status()["routines"]["spectris_farm"]["reason"], "cleanup_unresolved")
        self.assertEqual(self.wingman.start("gemino_farm")["reason"], "input_owner_busy")

    def test_only_one_routine_runs_at_a_time(self):
        self.start_farm()
        self.assertFalse(self.wingman.start("npc_fight")["accepted"])
        self.game.end()
        self.wait_for_idle()

    def cli(self, *argv):
        out = io.StringIO()
        with redirect_stdout(out):
            wingman_cli.main(["--port", str(self.server.server_port), *argv])
        return json.loads(out.getvalue())

    def test_stop_everything_stops_a_running_routine_and_the_next_start_is_accepted(self):
        self.start_farm()
        self.assertTrue(self.cli("stop-everything")["accepted"])
        self.wait_for_idle()
        self.assertEqual(self.game.cancels, ["explicit stop: stop everything (cli)"])
        result = self.wingman.status()["routines"]["spectris_farm"]["result"]
        self.assertEqual((result["stop"], result["cause"]), ("manual", "stop everything (cli)"))
        self.start_farm()
        self.assertEqual(self.owner()["owner"], "spectris_farm")
        self.game.end()
        self.wait_for_idle()

    def test_stop_everything_with_nothing_running_is_accepted_and_blocks_nothing(self):
        reply = self.cli("stop-everything")
        self.assertEqual((reply["accepted"], reply["reason"]), (True, "already_idle"))
        self.start_farm()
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
        self.assertIn(b'<title>BSGO Wingman</title>', page)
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

        stop_all = {"action": "stop_everything"}
        start = {"action": "start", "routine": "spectris_farm",
                 "request": {"targets": ["Platforms", "Drones"]}}
        other_user = {**proxy_headers, "Tailscale-User-Login": "another@example.com"}
        self.assertEqual(request("GET", "/", **other_user)[0], 403)
        self.assertEqual(request("POST", "/api/manual-actions", start, **other_user)[0], 403)
        no_identity = {k: v for k, v in link_headers.items() if k != "Tailscale-User-Login"}
        self.assertEqual(request("GET", "/", **no_identity)[0], 403)
        self.assertEqual(request("POST", "/api/startup", stop_all, **link_headers)[0], 403)

        self.assertEqual(request("POST", "/api/manual-actions", start, **{
            **proxy_headers, "Origin": "https://unrelated.example",
        })[0], 403)
        self.assertFalse(self.game.started.is_set())

        self.assertEqual(request("POST", "/api/manual-actions", start, **proxy_headers)[0], 200)
        self.assertTrue(self.game.started.wait(2))
        self.assertEqual(self.owner()["owner"], "spectris_farm")
        self.assertEqual(request("POST", "/api/startup", stop_all, **proxy_headers)[0], 200)
        self.wait_for_idle()
        self.assertEqual(self.game.cancels, ["explicit stop: stop everything"])

    def test_stop_movement_sends_one_page_down_when_nothing_runs(self):
        dispatcher = Mock()
        dispatcher.dispatch.return_value = SimpleNamespace(outcome="injected")
        dispatcher.stop.return_value = True
        runner = GuardedManualRoutines(source_factory=None, recognizer_factory=None,
            dispatcher_factory=lambda backend, journal: dispatcher, profile="largehud-20261003",
            window_id="42:17", frame_size=(4, 3), scope="synthetic")
        self.game.stop_movement = runner.stop_movement
        reply = self.wingman.post("/api/startup", {"action": "stop_movement"})
        self.assertTrue(reply["accepted"], reply)
        self.assertEqual(reply["reason"], "stop_movement_sent")
        self.assertEqual([(call.args[0].kind, call.args[0].key)
                          for call in dispatcher.dispatch.call_args_list],
                         [("key_down", "PageDown"), ("key_up", "PageDown")])
        dispatcher.stop.assert_called_once()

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

    def logged(self):
        return event_log.read(next(self.events.glob("*.jsonl")))

    def ended(self):
        return [row for row in self.logged() if row["kind"] == "run_ended"]

    def test_the_event_log_shows_a_run_start_its_stop_and_a_stop_everything_in_order(self):
        self.start_farm("bonamist_farm")
        self.assertTrue(self.wingman.stop("spectris_farm")["accepted"])
        self.wait_for_idle()
        self.wingman.post("/api/startup", {"action": "stop_everything", "source": "cli"})
        rows = self.logged()
        kinds = [row["kind"] for row in rows]
        order = ["run_arming", "run_active", "stop_requested", "run_ended", "stop_everything"]
        self.assertEqual([kind for kind in kinds if kind in order], order, kinds)
        run = next(row for row in rows if row["kind"] == "run_arming")
        self.assertTrue(run["run_id"].startswith("manual-assist-"))
        self.assertEqual(run["detail"]["routine"], "spectris_farm")
        self.assertEqual(run["detail"]["assessment"]["platform_hp"], 4250)
        for row in rows:
            self.assertRegex(row["utc"], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$")
            self.assertIsInstance(row["mono"], float)
        self.assertEqual([row["mono"] for row in rows], sorted(row["mono"] for row in rows))
        self.assertEqual(self.ended()[0]["run_id"], run["run_id"])
        self.assertEqual(next(row for row in rows if row["kind"] == "stop_everything")["detail"]["source"],
                         "stop everything (cli)")

    def test_a_user_stop_is_manual_and_a_closing_dashboard_is_auto_with_its_real_cause(self):
        # Live 2026-11-24 02:49: the dashboard's capture timed out, its session closed the controller,
        # and the farm it stopped read "canceled: explicit_stop" as if the user had stopped it.
        self.start_farm()
        self.wingman.stop("spectris_farm")
        self.wait_for_idle()
        manual = self.wingman.status()["routines"]["spectris_farm"]["result"]
        self.game.started.clear()
        self.start_farm()
        cause = "session ended: source_failure: NativeCaptureError: Window capture timed out"
        self.controller.close(reason=cause)
        auto = self.wingman.status()["routines"]["spectris_farm"]["result"]
        self.assertEqual((manual["stop"], manual["cause"], manual["reason"]), ("manual", "cli", "explicit_stop"))
        self.assertEqual((auto["stop"], auto["cause"]), ("auto", "dashboard closing: " + cause))
        self.assertEqual(auto["reason"], "dashboard closing: " + cause)
        self.assertEqual([(row["detail"]["stop"], row["detail"]["cause"]) for row in self.ended()],
                         [("manual", "cli"), ("auto", "dashboard closing: " + cause)])

    def test_a_run_that_fails_on_its_own_is_an_auto_stop_with_the_failure(self):
        self.start_farm()
        self.game.end(state="blocked", reason="RuntimeError: mining_select_not_delivered: skipped_dependency")
        self.wait_for_idle()
        result = self.wingman.status()["routines"]["spectris_farm"]["result"]
        self.assertEqual((result["stop"], result["cause"]),
                         ("auto", "RuntimeError: mining_select_not_delivered: skipped_dependency"))

    DROPPED = "RuntimeError: SendInput inserted 1/3 events (error 0)"

    def resume_rows(self):
        return [(row["kind"], row["detail"].get("why")) for row in self.logged()
                if row["kind"] in ("resume_planned", "resumed", "resume_skipped")]

    def last_resume_row(self):
        """The planned restart's outcome once logged: the restart thread may already be gone."""
        deadline = time.monotonic() + 2
        while self.resume_rows()[-1][0] == "resume_planned" and time.monotonic() < deadline:
            time.sleep(.02)
        return self.resume_rows()[-1]

    def test_a_run_ended_by_windows_dropping_input_brings_the_game_forward_and_starts_again(self):
        from bsgo_offline.escalate import Escalation
        launched = []
        self.controller.on_run_end = Escalation(self.events / "hand-over.json", running=lambda: False,
            launch=lambda command, cwd: launched.append(command) or "backgrounded").handle
        self.assertTrue(self.wingman.start("auto_mine", resources=["Water"])["accepted"])
        self.assertTrue(self.game.started.wait(2))
        self.game.end(state="blocked", reason=self.DROPPED)
        self.assertTrue(self.game.started.wait(3), "Auto-mine started again")
        self.assertEqual(self.game.assessment, {"resources": ["Water"]})
        self.assertEqual(len(self.game.forward), 1)
        self.assertEqual(self.owner()["owner"], "auto_mine")
        self.assertEqual(self.resume_rows(), [("resume_planned", None), ("resumed", None)])
        for thread in [thread for thread in threading.enumerate() if thread.name == "run-end-hand-over"]:
            thread.join(2)
        skipped = [row["detail"]["why"] for row in self.logged() if row["source"] == "escalation"]
        self.assertEqual((skipped, launched), (["resumed_by_wingman"], []))

    def test_windows_interruptions_restart_a_farm_three_times_in_half_an_hour_then_it_stays_off(self):
        self.start_farm()
        for cause in ("RuntimeError: target is not the exact foreground window",
                      "NativeCaptureError: Target client rectangle is occluded at a sampled point (2184, 1290) by 'New notification'",
                      self.DROPPED):
            self.game.end(state="blocked", reason=cause)
            self.assertTrue(self.game.started.wait(3), cause)
        self.game.end(state="blocked", reason=self.DROPPED)
        self.wait_for_idle()
        self.assertEqual(self.resume_rows()[-1], ("resume_skipped", "limit"))
        self.assertEqual(len(self.game.forward), 3)

    def test_a_stop_while_the_game_is_brought_forward_starts_nothing(self):
        self.game.in_front.clear()  # another window keeps the front
        self.assertTrue(self.wingman.start("auto_mine", resources=["Tylium"])["accepted"])
        self.assertTrue(self.game.started.wait(2))
        self.game.end(state="blocked", reason=self.DROPPED)
        self.wait_for_idle()
        self.assertTrue(self.game.forwarding.wait(2))
        self.assertTrue(self.wingman.stop("auto_mine")["accepted"])
        self.assertEqual(self.last_resume_row(), ("resume_skipped", "stopped"))
        self.assertFalse(self.game.started.is_set())
        self.assertEqual(self.owner()["owner"], None)

    def test_stop_everything_while_the_game_is_brought_forward_starts_nothing(self):
        self.game.in_front.clear()  # another window keeps the front
        self.assertTrue(self.wingman.start("auto_mine", resources=["Tylium"])["accepted"])
        self.assertTrue(self.game.started.wait(2))
        self.game.end(state="blocked", reason=self.DROPPED)
        self.wait_for_idle()
        self.assertTrue(self.game.forwarding.wait(2))
        self.assertTrue(self.cli("stop-everything")["accepted"])
        self.assertEqual(self.last_resume_row(), ("resume_skipped", "stopped"))
        self.assertFalse(self.game.started.is_set())
        self.assertFalse(self.wingman.status()["routines"]["auto_mine"].get("active"))

    def test_threats_user_stops_and_other_failures_are_not_started_again(self):
        for ending in ({"reason": "hostile_near: blue enemy at 2427 m"}, {"state": "blocked", "reason": "no_rocks_in_view"}):
            self.assertTrue(self.wingman.start("auto_mine", resources=["Water"])["accepted"])
            self.assertTrue(self.game.started.wait(2))
            self.game.end(**ending)
            self.wait_for_idle()
        self.start_farm()
        self.assertTrue(self.wingman.stop("spectris_farm")["accepted"])
        self.wait_for_idle()
        self.assertEqual(self.resume_rows(), [])
        self.assertEqual(self.game.forward, [])

    def test_f8_stops_everything_as_a_manual_stop(self):
        self.start_farm()
        self.server.hotkey_stop_everything()
        self.wait_for_idle()
        result = self.wingman.status()["routines"]["spectris_farm"]["result"]
        self.assertEqual((result["stop"], result["cause"]), ("manual", "stop everything (F8)"))

    def test_log_why_leads_with_how_the_last_run_ended(self):
        from bsgo_offline.wingman import log
        self.start_farm()
        self.controller.close(reason="session ended: source_failure: NativeCaptureError: capture timed out")
        lines = log(why=True, events=self.events)
        self.assertIn("AUTO stop - dashboard closing: session ended: source_failure", lines[1])
        self.assertTrue(any("run_arming" in line for line in lines[2:]))
        self.assertTrue(any("controller_closed" in line for line in lines[2:]))
        self.assertIn("run_ended", "\n".join(lines[2:]))

    def test_the_chosen_resources_are_kept(self):
        self.assertEqual(self.wingman.resources(["Water", "Titanium"])["resources"], ["Water", "Titanium"])
        self.assertEqual(self.wingman.status()["mining_resources"], ["Water", "Titanium"])



class FreshDashboardTests(unittest.TestCase):
    """The dashboard as Mining Dashboard starts it: the launcher finds the game and attaches."""

    def test_a_fresh_dashboard_with_a_game_starts_auto_mine_on_the_first_start_request(self):
        self._scratch = scratch_directory()
        directory = self._scratch.__enter__()
        self.addCleanup(self._scratch.__exit__, None, None, None)
        game, window = Game(), WindowGeometry(17, 42, GAME_TITLE, (2560, 1440), (20, 30))
        attached = Event()

        def session(output, **args):
            # The real session with what the launcher hands it; only the capture, the HUD reading
            # and the routine's body are faked.
            ready = args["on_ready"]
            return run_manual_assist_session(output, **{**args, "runner": game,
                "source_factory": Capture(failures=0).factory, "recognizer_factory": lambda: recognizer,
                "on_ready": lambda controller, server: (ready(controller, server), attached.set()),
                "shutdown_timeout": 5.})

        launcher = EasyLauncher(directory, directory / "runs", discover=lambda: [window],
            binding=lambda *args, **kw: (window, Mock(), lambda: Mock(), Mock(), lambda: None, None),
            session_runner=session, synthetic=True)
        self.addCleanup(launcher.close)
        server = make_server(directory / "runs", 0, action_adapter=launcher, startup_adapter=launcher)
        Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        client = Wingman(server.server_port)
        self.assertTrue(client.post("/api/startup", {"action": "retry_connection"})["accepted"])
        self.assertTrue(attached.wait(3))
        self.assertEqual(client.status()["phase"], "connected")
        reply = client.post("/api/manual-actions", {"action": "start", "routine": "auto_mine",
                                                     "request": {"resources": ["Water"]}})
        self.assertTrue(reply["accepted"], reply)
        self.assertTrue(game.started.wait(2))
        self.assertEqual(game.assessment, {"resources": ["Water"]})
        self.assertEqual(client.status()["owner"]["owner"], "auto_mine")
        game.end()


if __name__ == "__main__":
    unittest.main()
