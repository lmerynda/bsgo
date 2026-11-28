"""stats bench: Auto-mine's rocks per hour, and the time lost after runs Wingman ended itself, from
run folders as the dashboard leaves them (mining/report.json, manifest.json, the run's stop.json).
The user, 2026-11-28: what counts is how many rocks we mine per time."""
import json
import unittest

from bsgo_offline.stats import bench, ingest, known_sector, main
from support import scratch_directory


def mining_run(root, name, started, ended, rocks, sector="HATIR", stop=None, mode="native_mining"):
    folder = root / name / "mining"
    folder.mkdir(parents=True)
    (folder / "manifest.json").write_text(json.dumps({"started_utc": started}), encoding="utf-8")
    targets = [{"identity": f"asteroid:hp:{n}", "resource": "Tylium", "distance": 600, "outcome": "mined",
                "yield": 8000, "mined_at": 1.8e9 + n} for n in range(rocks)]
    (folder / "report.json").write_text(json.dumps({"run_id": name, "mode": mode, "ended_utc": ended,
        "result": {"state": "recorded", "reason": "field_dry", "sector": sector, "targets": targets}}), encoding="utf-8")
    if stop:
        (root / name / "stop.json").write_text(json.dumps(stop), encoding="utf-8")


AUTO = {"stop": "auto", "stopped_by": None, "cause": "field_dry"}
CRASH = {"stop": "auto", "stopped_by": None, "cause": "RuntimeError: galaxy_map_left_open"}
USER = {"stop": "manual", "stopped_by": "explicit stop: panel switch", "cause": "panel switch"}


class BenchTests(unittest.TestCase):
    def test_pace_running_and_with_the_time_lost_after_auto_stops(self):
        with scratch_directory() as directory:
            # 1 h, 30 rocks, ends itself; the next run starts 20 min later.
            mining_run(directory, "a", "2026-11-28T01:00:00+00:00", "2026-11-28T02:00:00+00:00", 30, stop=AUTO)
            # 30 min, 10 rocks, misread sector; crashes, and the next start is 3 h later (capped at 60 min).
            mining_run(directory, "b", "2026-11-28T02:20:00+00:00", "2026-11-28T02:50:00+00:00", 10, sector="H?IR",
                       stop=CRASH)
            # 30 min, 5 rocks, the user stops it to play: nothing lost; sector unreadable.
            mining_run(directory, "c", "2026-11-28T05:50:00+00:00", "2026-11-28T06:20:00+00:00", 5, sector="H???? ??",
                       stop=USER)
            # Ends itself with no run after it: no gap to count.
            mining_run(directory, "d", "2026-11-28T07:00:00+00:00", "2026-11-28T07:30:00+00:00", 0, stop=AUTO)
            db = directory / "stats.sqlite"
            self.assertEqual(ingest(directory, db), 4)
            out = bench(db, since="2026-11-27 00:00")
            self.assertEqual((out["runs"], out["hours_running"], out["rocks"]), (4, 2.5, 45))
            self.assertEqual(out["rocks_per_hour"], 18.0)
            self.assertEqual(out["yield_per_hour"], 144000)
            self.assertEqual(out["hours_lost_after_auto_stops"], round(80 / 60, 2), "20 min, then 60 of 180")
            self.assertEqual(out["rocks_per_hour_with_lost"], round(45 / (2.5 + 80 / 60), 1))
            self.assertEqual(out["auto_stops"], 3)
            self.assertEqual(out["auto_stop_causes"], {"field_dry": 2, "RuntimeError: galaxy_map_left_open": 1})
            self.assertEqual(out["sectors"]["HATIR"], {"runs": 3, "hours": 2.0, "rocks": 40, "rocks_per_hour": 20.0})
            self.assertEqual(out["sectors"]["unknown"]["rocks"], 5)

    def test_a_window_holds_only_the_runs_started_in_it(self):
        with scratch_directory() as directory:
            mining_run(directory, "before", "2026-11-27T10:00:00+00:00", "2026-11-27T11:00:00+00:00", 40)
            mining_run(directory, "after", "2026-11-28T10:00:00+00:00", "2026-11-28T11:00:00+00:00", 12)
            mining_run(directory, "farm", "2026-11-28T12:00:00+00:00", "2026-11-28T13:00:00+00:00", 0,
                       mode="native_spectris_farm")
            db = directory / "stats.sqlite"
            ingest(directory, db)
            # Local time; a whole day either side of the split, whatever the machine's zone.
            self.assertEqual(bench(db, until="2026-11-28 00:00")["rocks"], 40)
            self.assertEqual(bench(db, since="2026-11-28 00:00")["rocks"], 12)
            self.assertEqual(bench(db, since="2026-11-28 00:00")["runs"], 1, "Auto-mine runs only")

    def test_an_empty_window_has_no_pace(self):
        with scratch_directory() as directory:
            out = bench(directory / "stats.sqlite", since="2026-11-28 00:00")
            self.assertEqual((out["runs"], out["rocks"], out["rocks_per_hour"], out["rocks_per_hour_with_lost"]),
                             (0, 0, None, None))

    def test_misread_sectors_are_filed_under_the_one_they_are_close_to(self):
        self.assertEqual([known_sector(text) for text in ("HATIR", "H?IR", "NUNINN", "?7? EXRUN", "B2 TEN?ANO")],
                         ["HATIR", "HATIR", "MUNINN", "276 EXRUN", "82 TENLAND"])
        self.assertEqual([known_sector(text) for text in ("H???? ??", "", None, "????")], [None] * 4)

    def test_the_cli_prints_the_bench(self):
        import io
        from contextlib import redirect_stdout
        with scratch_directory() as directory:
            mining_run(directory, "a", "2026-11-28T01:00:00+00:00", "2026-11-28T02:00:00+00:00", 7)
            db = directory / "stats.sqlite"
            ingest(directory, db)
            out = io.StringIO()
            with redirect_stdout(out):
                self.assertEqual(main(["--db", str(db), "bench", "--since", "2026-11-27 00:00"]), 0)
            self.assertEqual(json.loads(out.getvalue())["rocks_per_hour"], 7.0)


if __name__ == "__main__":
    unittest.main()
