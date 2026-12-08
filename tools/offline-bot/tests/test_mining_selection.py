"""The resources Auto-mine takes: one state the panel, the CLI and a start request share."""
import json
from threading import Thread
import unittest
from unittest.mock import patch
from urllib.request import Request, urlopen
from urllib.error import HTTPError

from bsgo_offline.observer_ui import UnattachedManualActions, make_server
from bsgo_offline.wingman import Wingman
from support import scratch_directory


class StartableActions(UnattachedManualActions):
    """Auto-mine ready to start; start requests are recorded."""
    def __init__(self):
        self.started = []

    def actions_snapshot(self):
        state = super().actions_snapshot()
        state["routines"]["auto_mine"] = {**state["routines"]["auto_mine"], "available": True, "ready": True}
        return state

    def start_action(self, name, request=None):
        self.started.append((name, request))
        return {"accepted": True, "state": self.actions_snapshot()}


class Served:
    def __init__(self, root, actions=None):
        self.server = make_server(root, 0, action_adapter=actions or UnattachedManualActions())
        self.thread = Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = f"http://127.0.0.1:{self.server.server_port}"

    def get(self, path):
        with urlopen(self.url + path, timeout=5) as reply:
            return json.loads(reply.read())

    def post(self, path, body):
        request = Request(self.url + path, data=json.dumps(body).encode(), method="POST",
                          headers={"Content-Type": "application/json", "Origin": self.url})
        try:
            with urlopen(request, timeout=5) as reply:
                return reply.status, json.loads(reply.read())
        except HTTPError as exc:
            return exc.code, json.loads(exc.read())

    def close(self):
        self.server.shutdown()
        self.server.server_close()


class MiningSelectionTests(unittest.TestCase):
    def test_the_selection_is_set_shown_and_kept_across_restarts(self):
        with scratch_directory() as root:
            served = Served(root)
            try:
                self.assertEqual(served.get("/api/mining-resources"), {"resources": ["Tylium", "Water", "Titanium"]})
                self.assertEqual(served.post("/api/mining-resources", {"resources": ["Titanium", "Water"]}),
                                 (200, {"accepted": True, "resources": ["Water", "Titanium"]}))
                self.assertEqual(served.get("/api/manual-actions")["mining_resources"], ["Water", "Titanium"])
                self.assertEqual(served.post("/api/mining-resources", {"resources": []})[0], 400)
                self.assertEqual(served.post("/api/mining-resources", {"resources": ["Gold"]})[0], 400)
            finally:
                served.close()
            again = Served(root)
            try:
                self.assertEqual(again.get("/api/mining-resources"), {"resources": ["Water", "Titanium"]},
                                 "kept in the runs folder across a restart")
            finally:
                again.close()

    def test_a_running_mine_sees_a_toggle_at_once_and_the_file_keeps_it(self):
        # The user: "settings are for persistence, but we should have a working memory".
        from bsgo_offline.observer_ui import MiningSelection
        with scratch_directory() as root:
            served = Served(root)
            try:
                run = MiningSelection.at(root / "manual-assist-1" / ".." / "mining-resources.json")
                served.post("/api/mining-resources", {"resources": ["Tylium", "Water"]})
                self.assertEqual(run.get(), ["Tylium", "Water"], "the run's view is the panel's state")
                (root / "mining-resources.json").write_text('["Titanium"]', encoding="utf-8")
                self.assertEqual(run.get(), ["Tylium", "Water"], "read from memory, not the file")
                served.post("/api/mining-resources", {"resources": ["Water"]})
                self.assertEqual(MiningSelection(root / "mining-resources.json").get(), ["Water"],
                                 "a fresh start loads what was last chosen")
            finally:
                served.close()

    def test_auto_repair_is_switched_on_at_every_start(self):
        # The user: "let it always be on when we start the app".
        with scratch_directory() as root:
            served = Served(root)
            try:
                self.assertEqual(served.post("/api/auto-repair", {"enabled": False}), (200, {"accepted": True, "enabled": False}))
                self.assertIs(served.get("/api/manual-actions")["auto_repair"], False)
                self.assertEqual(served.post("/api/auto-repair", {"enabled": "off"})[0], 400)
            finally:
                served.close()
            again = Served(root)
            try:
                self.assertEqual(again.get("/api/auto-repair"), {"enabled": True}, "on again after a restart")
            finally:
                again.close()

    def test_a_start_without_resources_takes_the_stored_ones_and_one_with_them_stores_them(self):
        with scratch_directory() as root:
            actions = StartableActions()
            served = Served(root, actions)
            try:
                served.post("/api/mining-resources", {"resources": ["Water", "Titanium"]})
                served.post("/api/manual-actions", {"action": "start", "routine": "auto_mine", "request": {}})
                self.assertEqual(actions.started[-1], ("auto_mine", {"resources": ["Water", "Titanium"]}))
                served.post("/api/manual-actions", {"action": "start", "routine": "auto_mine",
                                                    "request": {"resources": ["Tylium"]}})
                self.assertEqual(actions.started[-1], ("auto_mine", {"resources": ["Tylium"]}))
                self.assertEqual(served.get("/api/mining-resources"), {"resources": ["Tylium"]})
            finally:
                served.close()

    def test_the_cli_shows_and_sets_the_selection(self):
        with scratch_directory() as root:
            served = Served(root)
            try:
                with patch("bsgo_offline.wingman.dashboard_url", return_value=served.url):
                    wingman = Wingman(None)
                    self.assertEqual(wingman.resources(["Water", "Titanium"])["resources"], ["Water", "Titanium"])
                    self.assertEqual(wingman.resources(), {"resources": ["Water", "Titanium"]})
            finally:
                served.close()


if __name__ == "__main__":
    unittest.main()
