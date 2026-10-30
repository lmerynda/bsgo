"""run_timing: where a mining run's time went, from its saved files."""
import json
import unittest

from bsgo_offline.run_timing import timing
from test_trace import scratch_directory


class RunTimingTests(unittest.TestCase):
    def test_steps_rocks_and_passes_worst_first(self):
        with scratch_directory() as run:
            (run / "mining").mkdir()
            rows = [{"at": 0, "step": "scanning"}, {"at": 40, "step": "approaching"},
                    {"at": 50, "decision": "mined", "resource": "Water"}, {"at": 60, "step": "mining"},
                    {"at": 90, "decision": "mined", "resource": "Tylium"}, {"at": 90, "step": "scanning"},
                    {"at": 120, "step": "ended"}]
            (run / "mining" / "timeline.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
            scan = run / "scan-001"
            (scan / "trace").mkdir(parents=True)
            events = [{"payload": {"event": "observation", "snapshot": {"acquired_at": 10., "published_at": 10.5}}},
                      {"payload": {"event": "input_request", "record": {"at": 11.}}},
                      {"payload": {"event": "observation", "snapshot": {"acquired_at": 14., "published_at": 14.7}}}]
            (scan / "trace" / "trace-x-000001.jsonl").write_text("".join(json.dumps(e) + "\n" for e in events))
            (scan / "visible-scan.json").write_text(json.dumps({"reason": "visible_pass_complete", "visible_scan": {
                "clicks_sent": 3, "scan_inputs_sent": 1,
                "rows": [{"status": "selection_unverified"}, {"status": "selection_unverified"},
                         {"status": "scan_sent_result_unverified"}]}}))
            out = timing(run)
            self.assertEqual([s["step"] for s in out["steps"]], ["scanning", "mining", "approaching"])
            self.assertEqual(out["steps"][0], {"step": "scanning", "seconds": 70, "entered": 2})
            self.assertEqual(out["rocks"], {"mined": 2, "seconds_per_rock": 60, "by_resource": {"Tylium": 1, "Water": 1}})
            self.assertEqual(out["passes"], [{"pass": "scan-001", "seconds": 4., "reason": "visible_pass_complete",
                                              "clicks": 3, "z": 1, "no_asteroid": 2,
                                              "frame_lag_median": .6, "frame_lag_max": .7}])
            self.assertEqual(out["pass_totals"]["no_asteroid"], 2)


if __name__ == "__main__":
    unittest.main()
