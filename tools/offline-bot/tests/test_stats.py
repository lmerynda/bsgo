"""stats: Wingman's runs loaded into SQLite, and daily totals from them."""
import json
import os
import unittest

from bsgo_offline.stats import connect, daily, farm, ingest
from test_trace import scratch_directory


def mining_run(logs, name, started, ended, targets, timeline=()):
    folder = logs / name / "mining"
    folder.mkdir(parents=True)
    (folder / "manifest.json").write_text(json.dumps({"started_utc": started}))
    (folder / "report.json").write_text(json.dumps({"run_id": name, "mode": "native_mining", "ended_utc": ended,
        "result": {"state": "recorded", "reason": "stopped", "targets": targets}}))
    (folder / "timeline.jsonl").write_text("".join(json.dumps(row) + "\n" for row in timeline))
    scan = logs / name / "scan-001"
    scan.mkdir()
    (scan / "visible-scan.json").write_text(json.dumps({"reason": "visible_pass_complete",
        "visible_scan": {"clicks_sent": 4, "scan_inputs_sent": 1, "rows": [{"status": "selection_unverified"}]}}))
    (scan / "report.json").write_text("{}")  # a pass's own report is no run
    return folder


class StatsTests(unittest.TestCase):
    def test_runs_load_once_and_again_when_changed_and_add_up_per_day(self):
        with scratch_directory() as logs:
            db = logs / "w.sqlite"
            mining_run(logs, "a", "2026-10-29T12:00:00+00:00", "2026-10-29T12:12:00+00:00",
                       [{"identity": "x", "resource": "Water", "distance": 500, "outcome": "mined", "yield": 3000},
                        {"identity": "y", "resource": "Water", "distance": 700, "outcome": "mined", "yield": 2000},
                        {"identity": "z", "resource": "Water", "distance": 900, "outcome": "out_of_arcs"}],
                       [{"at": 0, "step": "scanning"}, {"at": 30, "decision": "picked", "resource": "Water"},
                        {"at": 30, "step": "mining"}, {"at": 90, "step": "ended"}])
            mining_run(logs, "b", "2026-10-29T13:00:00+00:00", "2026-10-29T13:12:00+00:00",
                       [{"identity": "t", "resource": "Tylium", "distance": 400, "outcome": "mined", "yield": 9000}])
            self.assertEqual(ingest(logs, db), 2)
            self.assertEqual(ingest(logs, db), 0, "unchanged runs are not loaded again")
            connection = connect(db)
            self.assertEqual(connection.execute("SELECT count(*) FROM runs").fetchone()[0], 2)
            self.assertEqual(connection.execute("SELECT step, seconds FROM steps WHERE run_id='a' ORDER BY seconds DESC")
                             .fetchall(), [("mining", 60.0), ("scanning", 30.0)])
            self.assertEqual(connection.execute("SELECT kind FROM events WHERE run_id='a'").fetchall(), [("picked",)])
            self.assertEqual(connection.execute("SELECT clicks, z, no_asteroid FROM passes WHERE run_id='a'")
                             .fetchall(), [(4, 1, 1)])
            connection.close()
            (day,) = daily(db)
            self.assertEqual(day["runs"], 2)
            self.assertEqual(day["mined"], {"Tylium": {"rocks": 1, "yield": 9000}, "Water": {"rocks": 2, "yield": 5000}})
            self.assertEqual(day["rocks_per_12_min"], 1.5)  # 3 rocks over two 12-minute runs
            # A changed report is loaded again, replacing its rows.
            report = logs / "b" / "mining" / "report.json"
            data = json.loads(report.read_text())
            data["result"]["targets"].append({"identity": "u", "resource": "Tylium", "outcome": "mined", "yield": 1})
            report.write_text(json.dumps(data))
            os.utime(report, (report.stat().st_atime, report.stat().st_mtime + 5))
            self.assertEqual(ingest(logs, db), 1)
            self.assertEqual(daily(db)[0]["mined"]["Tylium"]["rocks"], 2)


class RunAndSectorStatsTests(unittest.TestCase):
    def test_each_rock_keeps_when_it_broke_and_runs_add_up_per_sector(self):
        from bsgo_offline.stats import runs, sectors
        with scratch_directory() as logs:
            db = logs / "w.sqlite"
            a = mining_run(logs, "a", "2026-10-29T12:00:00+00:00", "2026-10-29T12:12:00+00:00",
                           [{"identity": "x", "resource": "Water", "outcome": "mined", "yield": 3000, "mined_at": 100.5},
                            {"identity": "y", "resource": "Water", "outcome": "mined", "yield": 2000}],
                           [{"at": 50.0, "decision": "mined", "resource": "Water"},
                            {"at": 90.0, "decision": "mined", "resource": "Water"}])
            report = a / "report.json"
            data = json.loads(report.read_text())
            data["result"]["sector"] = "HATIR"
            report.write_text(json.dumps(data))
            mining_run(logs, "b", "2026-10-29T13:00:00+00:00", "2026-10-29T13:06:00+00:00",
                       [{"identity": "t", "resource": "Tylium", "outcome": "mined", "yield": 9000, "mined_at": 7.}])
            ingest(logs, db)
            connection = connect(db)
            self.assertEqual(connection.execute("SELECT identity, mined_at FROM rocks WHERE run_id='a' ORDER BY identity")
                             .fetchall(), [("x", 100.5), ("y", 50.0)],
                             "kept when it broke; an older run's rock takes its 'mined' decision's time")
            connection.close()
            latest, first = runs(db)
            self.assertEqual((latest["run_id"], latest["sector"], latest["rocks"], latest["rocks_per_12_min"]),
                             ("b", "unknown", 1, 2.0))
            self.assertEqual((first["sector"], first["rocks"], first["rocks_per_hour"]), ("HATIR", 2, 10.0))
            self.assertEqual(sectors(db), [
                {"sector": "HATIR", "runs": 1, "hours": .2, "rocks": 2, "yield": 5000, "rocks_per_12_min": 2.0},
                {"sector": "unknown", "runs": 1, "hours": .1, "rocks": 1, "yield": 9000, "rocks_per_12_min": 2.0}])


class PeriodTests(unittest.TestCase):
    def test_rocks_yield_and_minutes_add_up_per_window_of_local_time(self):
        from datetime import datetime, timezone
        from bsgo_offline.stats import periods
        local = lambda text: datetime.fromisoformat(text).astimezone()  # a local time, aware
        at = lambda text: local(text).timestamp()
        utc = lambda text: local(text).astimezone(timezone.utc).isoformat()
        with scratch_directory() as logs:
            db = logs / "w.sqlite"
            # 03:00-05:00 local: one hour in each 4-hour window; rocks at 03:30 and 04:30.
            mining_run(logs, "a", utc("2026-10-30T03:00:00"), utc("2026-10-30T05:00:00"),
                       [{"identity": "x", "resource": "Water", "outcome": "mined", "yield": 3000,
                         "mined_at": at("2026-10-30T03:30:00")},
                        {"identity": "y", "resource": "Titanium", "outcome": "mined", "yield": 9000,
                         "mined_at": at("2026-10-30T04:30:00")}])
            ingest(logs, db)
            first, second = periods(db, hours=4)
            self.assertEqual((first["start"], first["rocks"], first["yield"], first["minutes"], first["rocks_per_hour"]),
                             ("2026-10-30 00:00", 1, 3000, 60.0, 1.0))
            self.assertEqual((second["start"], second["mined"], second["minutes"]),
                             ("2026-10-30 04:00", {"Titanium": {"rocks": 1, "yield": 9000}}, 60.0))


class RunnerHistoryTests(unittest.TestCase):
    def test_a_finished_run_is_loaded_into_the_history_even_when_it_failed(self):
        from bsgo_offline.manual_routines import GuardedManualRoutines
        with scratch_directory() as directory:
            db = directory / "w.sqlite"
            runner = GuardedManualRoutines(source_factory=None, recognizer_factory=None, dispatcher_factory=None,
                                           profile="test", window_id="1:2", frame_size=(10, 10), stats_db=db)
            def run(name, *, output, **kwargs):
                mining_run(output, "r1", "2026-10-29T12:00:00+00:00", "2026-10-29T12:05:00+00:00",
                           [{"identity": "x", "resource": "Water", "outcome": "mined", "yield": 3000}])
                raise RuntimeError("boom")
            runner._run = run
            with self.assertRaises(RuntimeError):
                runner("auto_mine", output=directory / "job", cancel_file=None, expected_target=None,
                       assessment={}, on_progress=None, on_delivery=None, may_deliver=None)
            self.assertEqual(daily(db)[0]["mined"], {"Water": {"rocks": 1, "yield": 3000}})


if __name__ == "__main__":
    unittest.main()


class FarmStatsTests(unittest.TestCase):
    def test_farm_runs_count_their_kills_and_pace_per_day_and_run(self):
        with scratch_directory() as logs:
            db = logs / "w.sqlite"
            def farm_run(name, started, ended, drones, platforms):
                folder = logs / name / "spectris_farm"
                folder.mkdir(parents=True)
                (folder / "manifest.json").write_text(json.dumps({"started_utc": started}))
                (folder / "report.json").write_text(json.dumps({"run_id": name, "mode": "native_spectris_farm",
                    "ended_utc": ended, "result": {"state": "recorded", "reason": "stopped",
                                                   "counts": {"drones": drones, "platforms": platforms}}}))
                (folder / "timeline.jsonl").write_text(json.dumps({"at": 1, "decision": "drone_down", "side": "all"}) + "\n")
            farm_run("f1", "2026-10-30T18:00:00+00:00", "2026-10-30T18:20:00+00:00", 30, 2)
            farm_run("f2", "2026-10-30T19:00:00+00:00", "2026-10-30T19:10:00+00:00", 6, 0)
            self.assertEqual(ingest(logs, db), 2)
            out = farm(db)
            self.assertEqual(out["target_drones_per_minute"], 1)
            (day,) = out["days"]
            self.assertEqual((day["runs"], day["minutes"], day["drones"], day["platforms"], day["drones_per_minute"]),
                             (2, 30.0, 36, 2, 1.2))
            self.assertEqual([(r["run_id"], r["drones_per_minute"]) for r in out["runs"]], [("f2", 0.6), ("f1", 1.5)])
            connection = connect(db)
            self.assertEqual(connection.execute("SELECT kind FROM events WHERE run_id='f1'").fetchall(), [("drone_down",)])
            connection.close()
