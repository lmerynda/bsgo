"""Wingman's history in SQLite: every run's files loaded into one database, for daily stats.

  python -m bsgo_offline.stats ingest [--logs DIR] [--db FILE]   # load new and changed runs
  python -m bsgo_offline.stats daily [--days 7] [--db FILE]      # totals per day, newest first

A run is a mode's report.json (Auto-mine's mining/, Spectris farm's, and so on) under the
logs folder. Loaded per run:
- runs: mode, folder, start and end (UTC), state and reason;
- rocks: each rock Auto-mine took on: resource, distance, outcome, yield;
- steps: seconds spent per step (mining/timeline.jsonl);
- events: every decision, with its time;
- passes: each scan pass: seconds, clicks, Z presses, clicks on no asteroid, frame lag.
The run folders stay the record: a changed one is loaded again, and the database can be
deleted and rebuilt from them at any time.
"""
import argparse
import json
from pathlib import Path
import sqlite3
import sys

from .run_timing import scan_pass, steps

LOGS = Path(__file__).resolve().parents[3] / "logs"
DB = LOGS / "wingman.sqlite"
SCHEMA = """
CREATE TABLE IF NOT EXISTS runs (run_id TEXT PRIMARY KEY, mode TEXT, folder TEXT, started_utc TEXT,
    ended_utc TEXT, state TEXT, reason TEXT, loaded_mtime REAL);
CREATE TABLE IF NOT EXISTS rocks (run_id TEXT, identity TEXT, resource TEXT, distance REAL, outcome TEXT,
    yield INTEGER);
CREATE TABLE IF NOT EXISTS steps (run_id TEXT, step TEXT, seconds REAL, entered INTEGER);
CREATE TABLE IF NOT EXISTS events (run_id TEXT, at REAL, kind TEXT, detail TEXT);
CREATE TABLE IF NOT EXISTS passes (run_id TEXT, pass TEXT, seconds REAL, clicks INTEGER, z INTEGER,
    no_asteroid INTEGER, reason TEXT, frame_lag_median REAL);
"""
DETAIL_TABLES = ("rocks", "steps", "events", "passes")


def connect(db=DB):
    db = Path(db)
    db.parent.mkdir(parents=True, exist_ok=True)
    connection = sqlite3.connect(db)
    connection.executescript(SCHEMA)
    return connection


def reports(logs):
    """Each run's report.json: a mode's own, not a scan pass's or the start-up weapon read's."""
    for report in sorted(Path(logs).rglob("report.json")):
        name = report.parent.name
        if not name.startswith("scan-") and name != "loadout":
            yield report


def load(connection, report):
    data = json.loads(report.read_text(encoding="utf-8"))
    run_id = data.get("run_id") or str(report.parent)
    manifest = report.parent / "manifest.json"
    started = json.loads(manifest.read_text(encoding="utf-8")).get("started_utc") if manifest.exists() else None
    result = data.get("result") or {}
    for table in ("runs",) + DETAIL_TABLES:
        connection.execute(f"DELETE FROM {table} WHERE run_id = ?", (run_id,))
    connection.execute("INSERT INTO runs VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                       (run_id, data.get("mode"), str(report.parent), started, data.get("ended_utc"),
                        result.get("state"), result.get("reason"), report.stat().st_mtime))
    connection.executemany("INSERT INTO rocks VALUES (?, ?, ?, ?, ?, ?)",
        [(run_id, rock.get("identity"), rock.get("resource"), rock.get("distance"), rock.get("outcome"),
          rock.get("yield")) for rock in result.get("targets") or ()])
    timeline = report.parent / "timeline.jsonl"
    if timeline.exists():
        connection.executemany("INSERT INTO steps VALUES (?, ?, ?, ?)",
            [(run_id, row["step"], row["seconds"], row["entered"]) for row in steps(timeline)["steps"]])
        rows = [json.loads(line) for line in timeline.read_text(encoding="utf-8").splitlines() if line.strip()]
        connection.executemany("INSERT INTO events VALUES (?, ?, ?, ?)",
            [(run_id, row["at"], row["decision"],
              json.dumps({k: v for k, v in row.items() if k not in ("at", "decision")}))
             for row in rows if "decision" in row])
    # A mining run's scan passes sit beside its mining/ folder.
    connection.executemany("INSERT INTO passes VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        [(run_id, p["pass"], p["seconds"], p["clicks"], p["z"], p["no_asteroid"], p["reason"],
          p["frame_lag_median"]) for p in (scan_pass(folder) for folder in sorted(report.parent.parent.glob("scan-*")))]
        if report.parent.name == "mining" else [])


def ingest(logs=LOGS, db=DB):
    """Load every run whose report is new or changed since it was last loaded; returns how many."""
    connection = connect(db)
    known = dict(connection.execute("SELECT folder, loaded_mtime FROM runs"))
    loaded = 0
    with connection:
        for report in reports(logs):
            if known.get(str(report.parent)) == report.stat().st_mtime:
                continue
            try:
                load(connection, report)
                loaded += 1
            except (OSError, ValueError, KeyError) as exc:
                print(f"skipped {report}: {type(exc).__name__}: {exc}", file=sys.stderr)
    connection.close()
    return loaded


def daily(db=DB, days=7):
    """Per local day, newest first: runs, rocks mined per resource with their yield, mining
    hours (Auto-mine runs from start to end) and rocks per 12 minutes over them."""
    connection = connect(db)
    out = []
    for day, runs, hours in connection.execute("""
            SELECT date(started_utc, 'localtime') AS day, count(*),
                   sum((julianday(ended_utc) - julianday(started_utc)) * 24)
            FROM runs WHERE mode LIKE '%mining' AND started_utc IS NOT NULL AND ended_utc IS NOT NULL
            GROUP BY day ORDER BY day DESC LIMIT ?""", (days,)):
        mined = {resource: {"rocks": rocks, "yield": amount or 0} for resource, rocks, amount in connection.execute("""
            SELECT rocks.resource, count(*), sum(rocks.yield) FROM rocks JOIN runs USING (run_id)
            WHERE rocks.outcome = 'mined' AND date(runs.started_utc, 'localtime') = ?
            GROUP BY rocks.resource""", (day,))}
        total = sum(row["rocks"] for row in mined.values())
        out.append({"day": day, "runs": runs, "hours": round(hours or 0, 2), "mined": mined,
                    "rocks_per_12_min": round(total / (hours * 5), 1) if hours else None})
    connection.close()
    return out


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--db", type=Path, default=DB)
    sub = p.add_subparsers(dest="command", required=True)
    sub.add_parser("ingest").add_argument("--logs", type=Path, default=LOGS)
    sub.add_parser("daily").add_argument("--days", type=int, default=7)
    args = p.parse_args(argv)
    out = {"loaded": ingest(args.logs, args.db)} if args.command == "ingest" else daily(args.db, args.days)
    json.dump(out, sys.stdout, indent=1)
    print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
