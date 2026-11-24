"""The history's stop column: which runs the user stopped and which Wingman did, and why,
from run folders as the dashboard leaves them (a mode's report.json, the run's stop.json)."""
import json
import unittest

from bsgo_offline.stats import ingest, stops
from support import scratch_directory


def run_folder(root, name, started, ended, reason, stop):
    mode = root / name / "spectris_farm"
    mode.mkdir(parents=True)
    (mode / "manifest.json").write_text(json.dumps({"started_utc": started}), encoding="utf-8")
    (mode / "report.json").write_text(json.dumps({"run_id": name, "mode": "native_spectris_farm",
        "ended_utc": ended, "result": {"state": "recorded", "reason": reason}}), encoding="utf-8")
    if stop:
        (root / name / "stop.json").write_text(json.dumps(stop), encoding="utf-8")


class StopsTests(unittest.TestCase):
    def test_auto_stops_are_listed_and_counted_apart_from_the_users_with_their_causes(self):
        with scratch_directory() as directory:
            run_folder(directory, "manual-assist-a", "2026-11-24T08:19:56+00:00", "2026-11-24T08:30:00+00:00",
                       "stopped", {"stop": "manual", "stopped_by": "explicit stop: panel switch", "cause": "panel switch"})
            capture = "dashboard closing: session ended: source_failure: NativeCaptureError: Window capture timed out"
            run_folder(directory, "manual-assist-b", "2026-11-24T08:31:00+00:00", "2026-11-24T08:49:45+00:00",
                       "NativeCaptureError: Target window is not foreground",
                       {"stop": "auto", "stopped_by": "auto stop: " + capture, "cause": capture})
            run_folder(directory, "manual-assist-c", "2026-11-24T08:59:00+00:00", "2026-11-24T09:20:00+00:00",
                       "game_disconnected: own-ship hull unread for 60 s",
                       {"stop": "auto", "stopped_by": None, "cause": "game_disconnected: own-ship hull unread for 60 s"})
            run_folder(directory, "outside-the-dashboard", "2026-11-24T07:00:00+00:00", "2026-11-24T07:10:00+00:00",
                       "finished", None)
            db = directory / "stats.sqlite"
            self.assertEqual(ingest(directory, db), 4)
            auto = stops(db, auto_only=True)
            self.assertEqual([row["run_id"] for row in auto["runs"]], ["manual-assist-c", "manual-assist-b"])
            self.assertEqual(auto["runs"][1]["cause"], capture)
            self.assertEqual(sum(row["runs"] for row in auto["counts"]), 2)
            every = stops(db)
            self.assertEqual(sorted((row["stop"], row["runs"]) for row in every["counts"]),
                             [("auto", 1), ("auto", 1), ("manual", 1)])
            self.assertNotIn("outside-the-dashboard", [row["run_id"] for row in every["runs"]])


if __name__ == "__main__":
    unittest.main()
