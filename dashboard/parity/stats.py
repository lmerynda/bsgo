"""Dump stats ingest + every query on a synthetic logs tree for tests/stats_parity.rs.

The golden holds each input file's text, every table's rows after Python's ingest
(folder paths relative to the logs root, loaded_mtime left out) and each query's JSON text.
Day and window grouping use this machine's local time, as the queries do.
    PYTHONPATH=tools/offline-bot python dashboard/parity/stats.py
"""
import json
from pathlib import Path
import sqlite3
import tempfile

from bsgo_offline import stats

OUT = Path(__file__).resolve().parents[1] / "tests" / "goldens" / "stats.json"


def lines(rows):
    return "".join(json.dumps(row) + "\n" for row in rows)


T0 = 1764300000.0  # 2025-11-28 03:20 UTC
files = {}


def mining(name, started, ended, sector, targets, stop=None, timeline=None, passes=(), rewards=None, mode="native_mining"):
    files[f"{name}/mining/manifest.json"] = json.dumps({"started_utc": started})
    files[f"{name}/mining/report.json"] = json.dumps({"run_id": name, "mode": mode, "ended_utc": ended,
        "result": {"state": "recorded", "reason": "field_dry", "sector": sector, "targets": targets}})
    if stop:
        files[f"{name}/stop.json"] = json.dumps(stop)
    if timeline:
        files[f"{name}/mining/timeline.jsonl"] = lines(timeline)
    for index, scan in enumerate(passes, 1):
        files[f"{name}/scan-{index:04d}/visible-scan.json"] = json.dumps(scan)
        files[f"{name}/scan-{index:04d}/report.json"] = json.dumps({"run_id": "scan pass, not a run"})
    if rewards:
        files[f"{name}/rewards.jsonl"] = lines(rewards)


mining("m1", "2026-11-28T01:00:00+00:00", "2026-11-28T02:00:00+00:00", "H?IR",
       [{"identity": "a", "resource": "Water", "distance": 612.5, "outcome": "mined", "yield": 3268},
        {"identity": "b", "resource": "Tylium", "distance": 900, "outcome": "mined", "yield": 8000},
        {"identity": "c", "resource": "Water", "distance": 1200, "outcome": "skipped", "yield": None},
        {"identity": "d", "resource": "Water", "distance": 700, "outcome": "mined", "yield": 2477, "mined_at": T0 + 2000.5}],
       stop={"stop": "auto", "stopped_by": None, "cause": "RuntimeError: galaxy_map_left_open: again"},
       timeline=[{"at": T0, "step": "choosing"}, {"at": T0 + 10.25, "step": "mining"},
                 {"at": T0 + 300.5, "decision": "mined", "resource": "Water", "amount": 3268, "note": "é"},
                 {"at": T0 + 900.0, "decision": "mined", "resource": "Tylium", "amount": 8000},
                 {"at": T0 + 1000.0, "step": "ended"}],
       passes=[{"reason": "scan_complete", "visible_scan": {"clicks_sent": 4, "scan_inputs_sent": 2,
                "rows": [{"status": "selection_unverified"}]}}, {"reason": "speed_zero_required"}],
       rewards=[{"at": T0 + 50, "amount": 90, "item": "Cubits"}, {"at": T0 + 60, "amount": 1200}, {"at": T0 + 70}])
mining("m2", "2026-11-28T05:30:00+00:00", "2026-11-28T07:15:00+00:00", "MUNINN",
       [{"identity": "e", "resource": "Tylium", "distance": 500, "outcome": "mined", "yield": 6000, "mined_at": T0 + 9000}],
       stop={"stop": "manual", "stopped_by": "explicit stop: panel switch", "cause": "panel switch"})
mining("m3", "2026-11-29T22:00:00+00:00", "2026-11-29T22:40:00+00:00", "????",
       [{"identity": "f", "resource": "Water", "distance": 500, "outcome": "mined", "yield": 100, "mined_at": T0 + 160000}],
       stop={"stop": "auto", "stopped_by": None, "cause": "field_dry"})
files["farm1/spectris_farm/manifest.json"] = json.dumps({"started_utc": "2026-11-28T03:00:00+00:00"})
files["farm1/spectris_farm/report.json"] = json.dumps({"run_id": "farm1", "mode": "native_spectris_farm",
    "ended_utc": "2026-11-28T03:45:00+00:00", "result": {"state": "recorded", "reason": "stopped", "sector": "SPECTRIS",
                                                          "counts": {"drones": 51, "platforms": 2}}})
files["farm1/stop.json"] = json.dumps({"stop": "auto", "stopped_by": "auto stop: hull low", "cause": "hull low"})
files["farm1/rewards.jsonl"] = lines([{"at": T0 + 100, "amount": 377, "item": "Cubits"},
                                      {"at": T0 + 200, "amount": 1326, "item": "Cubits"}])
files["farm2/spectris_farm/report.json"] = json.dumps({"mode": "native_spectris_farm", "result": None})
files["broken/mining/report.json"] = "{not json"
files["loadout/report.json"] = json.dumps({"run_id": "weapon read"})

TABLES = {"runs": "run_id, mode, sector, folder, started_utc, ended_utc, state, reason, drones, platforms, stop, stopped_by, cause",
          "rocks": "*", "steps": "*", "events": "*", "passes": "*", "rewards": "*"}
with tempfile.TemporaryDirectory() as directory:
    logs = Path(directory) / "logs"
    for name, text in files.items():
        path = logs / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    db = Path(directory) / "wingman.sqlite"
    loaded = stats.ingest(logs, db)
    connection = sqlite3.connect(db)
    tables = {table: [[value.replace(str(logs), "<logs>") if isinstance(value, str) else value for value in row]
                      for row in connection.execute(f"SELECT {columns} FROM {table} ORDER BY rowid")]
              for table, columns in TABLES.items()}
    connection.close()
    queries = {
        "daily": stats.daily(db, 7), "runs": stats.runs(db, 10), "sectors": stats.sectors(db),
        "periods": stats.periods(db, 4), "periods_6": stats.periods(db, 6), "farm": stats.farm(db, 7, 10),
        "rewards": stats.rewards(db, 7), "stops": stats.stops(db, 7, 20), "stops_auto": stats.stops(db, 7, 20, True),
        "bench": stats.bench(db, since="2026-11-27 00:00"), "bench_until": stats.bench(db, until="2026-11-29 00:00", lost_cap=30.),
    }
    out = {name: json.dumps(value, indent=1) for name, value in queries.items()}
OUT.write_text(json.dumps({"files": files, "loaded": loaded, "tables": tables, "queries": out}, indent=1), encoding="utf-8")
print(loaded, {k: len(v) for k, v in tables.items()})
