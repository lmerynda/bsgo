"""Wingman's history in SQLite: every run's files loaded into one database, for daily stats.

  python -m bsgo_offline.stats ingest [--logs DIR] [--db FILE]   # load new and changed runs
  python -m bsgo_offline.stats daily [--days 7] [--db FILE]      # totals per day, newest first
  python -m bsgo_offline.stats runs [--last 10]                  # each mining run: rocks per hour
  python -m bsgo_offline.stats sectors                           # totals and pace per sector
  python -m bsgo_offline.stats periods [--hours 4]               # sums per window of local time
  python -m bsgo_offline.stats farm [--days 7] [--last 10]        # farm runs per sector: drones per minute
  python -m bsgo_offline.stats rewards [--days 7]                # what the combat log paid, per day, mode and item
  python -m bsgo_offline.stats stops [--days 7] [--last 20] [--auto]  # how runs ended: manual or auto, and why
  python -m bsgo_offline.stats bench [--since T] [--until T] [--days 7]  # Auto-mine's rocks per hour, with stops

A run is a mode's report.json (Auto-mine's mining/, Spectris farm's, and so on) under the
logs folder. Loaded per run:
- runs: mode, sector (a misread top bar, "H?IR", taken as the one known sector it is close to,
  else none), folder, start and end (UTC), state and reason; how it was stopped (stop:
  manual by the user, or auto by Wingman or the run itself), stopped_by and cause, from the
  stop.json the dashboard writes beside the mode's folder (none for runs outside the dashboard);
- rocks: each rock Auto-mine took on: resource, distance, outcome, yield, when it broke;
- steps: seconds spent per step (mining/timeline.jsonl);
- events: every decision, with its time;
- passes: each scan pass: seconds, clicks, Z presses, clicks on no asteroid, frame lag;
- rewards: each "+ <amount> X <item>" line a run saw in the combat log (rewards.jsonl beside its folder);
- drones and platforms: what a Spectris farm run killed (its report's counts).
The run folders stay the record: a changed one is loaded again, and the database can be
deleted and rebuilt from them at any time; it is, whenever its layout changes (SCHEMA_VERSION).
The view run_stats has each run's minutes, rocks, yield and pace (rocks per hour and per 12
minutes) with its sector; farm_stats each Spectris farm run's sector (Bonamist, Spectris, Gemino
farms are all spectris_farm), minutes, kills and drones per minute (target: at least 1).
"""
import argparse
import bisect
import json
from pathlib import Path
import sqlite3
import sys

from .run_timing import scan_pass, steps

LOGS = Path(__file__).resolve().parents[3] / "logs"
DB = LOGS / "wingman.sqlite"
SCHEMA_VERSION = 7
SCHEMA = """
CREATE TABLE IF NOT EXISTS runs (run_id TEXT PRIMARY KEY, mode TEXT, sector TEXT, folder TEXT, started_utc TEXT,
    ended_utc TEXT, state TEXT, reason TEXT, loaded_mtime REAL, drones INTEGER, platforms INTEGER,
    stop TEXT, stopped_by TEXT, cause TEXT);
CREATE TABLE IF NOT EXISTS rocks (run_id TEXT, identity TEXT, resource TEXT, distance REAL, outcome TEXT,
    yield INTEGER, mined_at REAL);
CREATE TABLE IF NOT EXISTS steps (run_id TEXT, step TEXT, seconds REAL, entered INTEGER);
CREATE TABLE IF NOT EXISTS events (run_id TEXT, at REAL, kind TEXT, detail TEXT);
CREATE TABLE IF NOT EXISTS passes (run_id TEXT, pass TEXT, seconds REAL, clicks INTEGER, z INTEGER,
    no_asteroid INTEGER, reason TEXT, frame_lag_median REAL);
CREATE TABLE IF NOT EXISTS rewards (run_id TEXT, at REAL, amount INTEGER, item TEXT);
CREATE VIEW IF NOT EXISTS run_stats AS
    SELECT runs.run_id, runs.mode, coalesce(runs.sector, 'unknown') AS sector, runs.started_utc, runs.ended_utc,
           (julianday(runs.ended_utc) - julianday(runs.started_utc)) * 1440 AS minutes,
           count(rocks.mined_at) AS rocks, coalesce(sum(rocks.yield), 0) AS yield,
           count(rocks.mined_at) / ((julianday(runs.ended_utc) - julianday(runs.started_utc)) * 24) AS rocks_per_hour,
           count(rocks.mined_at) / ((julianday(runs.ended_utc) - julianday(runs.started_utc)) * 120) AS rocks_per_12_min
    FROM runs LEFT JOIN rocks ON rocks.run_id = runs.run_id AND rocks.outcome = 'mined'
    WHERE runs.started_utc IS NOT NULL AND runs.ended_utc > runs.started_utc
    GROUP BY runs.run_id;
CREATE VIEW IF NOT EXISTS farm_stats AS
    SELECT run_id, coalesce(sector, 'unknown') AS sector, started_utc, ended_utc,
           (julianday(ended_utc) - julianday(started_utc)) * 1440 AS minutes,
           coalesce(drones, 0) AS drones, coalesce(platforms, 0) AS platforms,
           coalesce(drones, 0) / ((julianday(ended_utc) - julianday(started_utc)) * 1440) AS drones_per_minute,
           reason
    FROM runs WHERE mode LIKE '%spectris_farm' AND started_utc IS NOT NULL AND ended_utc > started_utc;
"""
DETAIL_TABLES = ("rocks", "steps", "events", "passes", "rewards")


def connect(db=DB):
    db = Path(db)
    db.parent.mkdir(parents=True, exist_ok=True)
    connection = sqlite3.connect(db)
    if connection.execute("PRAGMA user_version").fetchone()[0] != SCHEMA_VERSION:
        # A new layout: start empty; the next ingest loads every run again from its files.
        for table in ("runs",) + DETAIL_TABLES:
            connection.execute(f"DROP TABLE IF EXISTS {table}")
        connection.execute("DROP VIEW IF EXISTS run_stats")
        connection.execute("DROP VIEW IF EXISTS farm_stats")
        connection.execute(f"PRAGMA user_version = {SCHEMA_VERSION}")
    connection.executescript(SCHEMA)
    return connection


def known_sector(text):
    """The galaxy map's name for a sector the top bar read, misread or not ("H?IR" -> "HATIR",
    "NUNINN" -> "MUNINN"); None when too little was read to tell ("H???? ??") or when two sectors
    are as close. Live, 1 in 3 of Hatir's mining runs filed under a misread name."""
    import difflib
    from .galaxy_map import SECTORS
    text = (text or "").strip().upper()
    if text in SECTORS:
        return text
    letters = text.replace("?", "")
    scores = sorted(((difflib.SequenceMatcher(None, letters, name).ratio(), name) for name in SECTORS), reverse=True)
    if letters and scores[0][0] >= .6 and scores[0][0] - scores[1][0] >= .1:
        return scores[0][1]
    return None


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
    counts = result.get("counts") or {}
    stop_file = report.parent.parent / "stop.json"
    stop = json.loads(stop_file.read_text(encoding="utf-8")) if stop_file.exists() else {}
    connection.execute("INSERT INTO runs VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                       (run_id, data.get("mode"), known_sector(result.get("sector")), str(report.parent), started,
                        data.get("ended_utc"), result.get("state"), result.get("reason"), report.stat().st_mtime,
                        counts.get("drones"), counts.get("platforms"),
                        stop.get("stop"), stop.get("stopped_by"), stop.get("cause")))
    timeline = report.parent / "timeline.jsonl"
    rows = ([json.loads(line) for line in timeline.read_text(encoding="utf-8").splitlines() if line.strip()]
            if timeline.exists() else [])
    # Runs from before rocks kept the time they broke: the run's "mined" decisions, in order per resource.
    broke = {}
    for row in rows:
        if row.get("decision") == "mined":
            broke.setdefault(row.get("resource"), []).append(row["at"])
    rocks = []
    for rock in result.get("targets") or ():
        at = rock.get("mined_at")
        if at is None and rock.get("outcome") == "mined" and broke.get(rock.get("resource")):
            at = broke[rock.get("resource")].pop(0)
        rocks.append((run_id, rock.get("identity"), rock.get("resource"), rock.get("distance"), rock.get("outcome"),
                      rock.get("yield"), at))
    connection.executemany("INSERT INTO rocks VALUES (?, ?, ?, ?, ?, ?, ?)", rocks)
    if timeline.exists():
        connection.executemany("INSERT INTO steps VALUES (?, ?, ?, ?)",
            [(run_id, row["step"], row["seconds"], row["entered"]) for row in steps(timeline)["steps"]])
        connection.executemany("INSERT INTO events VALUES (?, ?, ?, ?)",
            [(run_id, row["at"], row["decision"],
              json.dumps({k: v for k, v in row.items() if k not in ("at", "decision")}))
             for row in rows if "decision" in row])
    # What the run saw in the combat log sits beside its own folder.
    paid = report.parent.parent / "rewards.jsonl"
    if paid.exists():
        lines = [json.loads(line) for line in paid.read_text(encoding="utf-8").splitlines() if line.strip()]
        connection.executemany("INSERT INTO rewards VALUES (?, ?, ?, ?)",
            [(run_id, row["at"], row["amount"], row.get("item")) for row in lines if "amount" in row])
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


def runs(db=DB, last=10):
    """The latest mining runs, newest first, with their pace."""
    connection = connect(db)
    names = ("run_id", "sector", "started_utc", "minutes", "rocks", "yield", "rocks_per_hour", "rocks_per_12_min")
    out = [dict(zip(names, (row[0], row[1], row[2], *(round(v, 1) if v is not None else None for v in row[3:]))))
           for row in connection.execute(f"""SELECT {", ".join(names)} FROM run_stats WHERE mode LIKE '%mining'
                                             ORDER BY started_utc DESC LIMIT ?""", (last,))]
    connection.close()
    return out


def periods(db=DB, hours=4):
    """Mining per window of `hours` local time (starting at midnight), oldest first: rocks and
    yield per resource by when each rock broke, and the minutes Auto-mine ran in the window."""
    from datetime import datetime, timedelta
    connection = connect(db)
    width = timedelta(hours=hours)
    def window(moment):
        return moment.replace(hour=moment.hour - moment.hour % hours, minute=0, second=0, microsecond=0)
    out = {}
    def row(start):
        return out.setdefault(start, {"start": start.strftime("%Y-%m-%d %H:%M"),
                                      "end": (start + width).strftime("%Y-%m-%d %H:%M"),
                                      "rocks": 0, "yield": 0, "mined": {}, "minutes": 0.})
    for at, resource, amount in connection.execute("""SELECT mined_at, resource, coalesce(yield, 0) FROM rocks
            WHERE outcome = 'mined' AND mined_at IS NOT NULL"""):
        entry = row(window(datetime.fromtimestamp(at)))
        entry["rocks"] += 1
        entry["yield"] += amount
        mined = entry["mined"].setdefault(resource, {"rocks": 0, "yield": 0})
        mined["rocks"] += 1
        mined["yield"] += amount
    for started, ended in connection.execute("""SELECT started_utc, ended_utc FROM runs
            WHERE mode LIKE '%mining' AND started_utc IS NOT NULL AND ended_utc > started_utc"""):
        begin = datetime.fromisoformat(started).astimezone().replace(tzinfo=None)
        finish = datetime.fromisoformat(ended).astimezone().replace(tzinfo=None)
        start = window(begin)
        while start < finish:
            overlap = (min(finish, start + width) - max(begin, start)).total_seconds()
            if overlap > 0:
                row(start)["minutes"] += overlap / 60
            start += width
    connection.close()
    rows = [out[start] for start in sorted(out)]
    for entry in rows:
        entry["minutes"] = round(entry["minutes"], 1)
        entry["rocks_per_hour"] = round(entry["rocks"] / (entry["minutes"] / 60), 1) if entry["minutes"] else None
    return rows


def farm(db=DB, days=7, last=10):
    """Farm runs: per local day (newest first) and sector their runs, minutes, drones, platforms and
    drones per minute; then the latest runs the same way. The user's starting target: 1 drone a minute."""
    connection = connect(db)
    def pace(drones, minutes):
        return round(drones / minutes, 2) if minutes else None
    by_day = [{"day": day, "sector": sector, "runs": count, "minutes": round(minutes, 1), "drones": drones,
               "platforms": platforms, "drones_per_minute": pace(drones, minutes)}
              for day, sector, count, minutes, drones, platforms in connection.execute("""
                  SELECT date(started_utc, 'localtime') AS day, sector, count(*), sum(minutes), sum(drones),
                         sum(platforms)
                  FROM farm_stats WHERE date(started_utc, 'localtime') IN (SELECT DISTINCT date(started_utc,
                      'localtime') FROM farm_stats ORDER BY 1 DESC LIMIT ?)
                  GROUP BY day, sector ORDER BY day DESC, sector""", (days,))]
    latest = [{"run_id": run_id, "sector": sector, "started_utc": started, "minutes": round(minutes, 1),
               "drones": drones, "platforms": platforms, "drones_per_minute": pace(drones, minutes), "reason": reason}
              for run_id, sector, started, minutes, drones, platforms, reason in connection.execute("""
                  SELECT run_id, sector, started_utc, minutes, drones, platforms, reason FROM farm_stats
                  ORDER BY started_utc DESC LIMIT ?""", (last,))]
    connection.close()
    return {"target_drones_per_minute": 1, "days": by_day, "runs": latest}


def rewards(db=DB, days=7):
    """What the combat log paid per local day, mode and item, newest first, and per hour over all
    of that mode's runs that day. `item` None: a name not learnt yet (its run keeps reward-lines/)."""
    connection = connect(db)
    minutes = {(day, mode): total for day, mode, total in connection.execute("""
        SELECT date(started_utc, 'localtime'), mode, sum(julianday(ended_utc) - julianday(started_utc)) * 1440
        FROM runs WHERE started_utc IS NOT NULL AND ended_utc > started_utc GROUP BY 1, 2""")}
    out = [{"day": day, "mode": mode, "item": item, "lines": lines, "amount": amount,
            "minutes": round(minutes.get((day, mode), 0), 1),
            "per_hour": round(amount * 60 / minutes[(day, mode)]) if minutes.get((day, mode)) else None}
           for day, mode, item, lines, amount in connection.execute("""
               SELECT date(runs.started_utc, 'localtime') AS day, runs.mode, rewards.item, count(*), sum(rewards.amount)
               FROM rewards JOIN runs USING (run_id)
               WHERE day IN (SELECT DISTINCT date(started_utc, 'localtime') FROM runs JOIN rewards USING (run_id)
                             ORDER BY 1 DESC LIMIT ?)
               GROUP BY 1, 2, 3 ORDER BY 1 DESC, 2, 5 DESC""", (days,))]
    connection.close()
    return out


def stops(db=DB, days=7, last=20, auto_only=False):
    """How runs ended. Per local day (newest first), mode, stop (manual: the user; auto: Wingman or
    the run itself) and cause: how many; then the latest runs, each with its stop and cause."""
    connection = connect(db)
    where = "stop IS NOT NULL" + (" AND stop = 'auto'" if auto_only else "")
    counts = [{"day": day, "mode": mode, "stop": stop, "cause": cause, "runs": count}
              for day, mode, stop, cause, count in connection.execute(f"""
                  SELECT date(started_utc, 'localtime') AS day, mode, stop, cause, count(*) FROM runs
                  WHERE {where} AND day IN (SELECT DISTINCT date(started_utc, 'localtime') FROM runs
                                            WHERE {where} ORDER BY 1 DESC LIMIT ?)
                  GROUP BY 1, 2, 3, 4 ORDER BY 1 DESC, 5 DESC""", (days,))]
    latest = [{"run_id": run_id, "mode": mode, "started_utc": started, "ended_utc": ended, "stop": stop,
               "stopped_by": stopped_by, "cause": cause, "reason": reason}
              for run_id, mode, started, ended, stop, stopped_by, cause, reason in connection.execute(f"""
                  SELECT run_id, mode, started_utc, ended_utc, stop, stopped_by, cause, reason FROM runs
                  WHERE {where} ORDER BY ended_utc DESC LIMIT ?""", (last,))]
    connection.close()
    return {"counts": counts, "runs": latest}


def bench(db=DB, since=None, until=None, days=7, lost_cap=60.):
    """Auto-mine against the clock, for comparing one stretch of runs with another (a change's live
    runs with the runs before it). The user, 2026-11-28: what counts is how many rocks we mine per
    time; sound logic that mines a third as many is a big problem.

    Runs started in [`since`, `until`) (local time, "2026-11-28 06:00"; default the last `days`
    days): hours running, rocks, yield, and rocks and yield per hour running. A run Wingman ended
    itself (stop auto) left the ship idle until the next run of any mode started: that gap, up to
    `lost_cap` minutes (the user may have chosen to play instead), counts as lost, and
    `rocks_per_hour_with_lost` spreads the rocks over running plus lost time. Each sector's pace and
    the auto stops' causes come with it."""
    connection = connect(db)
    window, args = [], []
    if since:
        window.append("julianday(run_stats.started_utc) >= julianday(?, 'utc')"), args.append(since)
    if until:
        window.append("julianday(run_stats.started_utc) < julianday(?, 'utc')"), args.append(until)
    if not since and not until:
        window.append("julianday(run_stats.started_utc) >= julianday('now', ?)"), args.append(f"-{days} days")
    rows = connection.execute(f"""
        SELECT run_stats.sector, julianday(run_stats.ended_utc), minutes, rocks, yield, runs.stop, runs.cause
        FROM run_stats JOIN runs USING (run_id)
        WHERE run_stats.mode LIKE '%mining' AND {" AND ".join(window)} ORDER BY run_stats.started_utc""",
        args).fetchall()
    # When any run (of any mode) started: the ship's next use after an auto stop.
    starts = [row[0] for row in connection.execute(
        "SELECT julianday(started_utc) FROM runs WHERE started_utc IS NOT NULL ORDER BY 1")]
    connection.close()
    lost, causes, per_sector = 0., {}, {}
    for sector, ended, minutes, rocks, _, stop, cause in rows:
        place = per_sector.setdefault(sector, {"runs": 0, "minutes": 0., "rocks": 0})
        place.update(runs=place["runs"] + 1, minutes=place["minutes"] + minutes, rocks=place["rocks"] + rocks)
        if stop != "auto":
            continue
        # "field_dry", "RuntimeError: galaxy_map_left_open": an exception's name keeps its message.
        parts = (cause or "unknown").split(":")
        reason = ":".join(parts[:2]).strip() if parts[0].endswith("Error") else parts[0].strip()
        causes[reason] = causes.get(reason, 0) + 1
        following = bisect.bisect_right(starts, ended)
        if following < len(starts):
            lost += min(lost_cap, (starts[following] - ended) * 1440)
    minutes = sum(row[2] for row in rows)
    rocks = sum(row[3] for row in rows)
    amount = sum(row[4] for row in rows)
    hours = minutes / 60
    return {"since": since, "until": until, "days": None if since or until else days, "runs": len(rows),
            "hours_running": round(hours, 2), "rocks": rocks, "yield": amount,
            "rocks_per_hour": round(rocks / hours, 1) if hours else None,
            "yield_per_hour": round(amount / hours) if hours else None,
            "auto_stops": sum(causes.values()), "hours_lost_after_auto_stops": round(lost / 60, 2),
            "rocks_per_hour_with_lost": round(rocks / (hours + lost / 60), 1) if hours else None,
            "auto_stop_causes": dict(sorted(causes.items(), key=lambda item: -item[1])),
            "sectors": {sector or "unknown": {"runs": value["runs"], "hours": round(value["minutes"] / 60, 2),
                                              "rocks": value["rocks"],
                                              "rocks_per_hour": round(value["rocks"] / (value["minutes"] / 60), 1)
                                              if value["minutes"] else None}
                        for sector, value in sorted(per_sector.items(), key=lambda item: -item[1]["minutes"])}}


def sectors(db=DB):
    """Per sector: mining runs, hours, rocks and the pace over all of them."""
    connection = connect(db)
    out = [{"sector": sector, "runs": count, "hours": round(minutes / 60, 2), "rocks": rocks, "yield": amount,
            "rocks_per_12_min": round(rocks / (minutes / 12), 1) if minutes else None}
           for sector, count, minutes, rocks, amount in connection.execute("""
               SELECT sector, count(*), sum(minutes), sum(rocks), sum(yield) FROM run_stats
               WHERE mode LIKE '%mining' GROUP BY sector ORDER BY sum(minutes) DESC""")]
    connection.close()
    return out


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--db", type=Path, default=DB)
    sub = p.add_subparsers(dest="command", required=True)
    sub.add_parser("ingest").add_argument("--logs", type=Path, default=LOGS)
    sub.add_parser("daily").add_argument("--days", type=int, default=7)
    sub.add_parser("runs").add_argument("--last", type=int, default=10)
    sub.add_parser("sectors")
    sub.add_parser("periods").add_argument("--hours", type=int, default=4)
    farm_args = sub.add_parser("farm")
    farm_args.add_argument("--days", type=int, default=7)
    farm_args.add_argument("--last", type=int, default=10)
    sub.add_parser("rewards").add_argument("--days", type=int, default=7)
    stop_args = sub.add_parser("stops")
    stop_args.add_argument("--days", type=int, default=7)
    stop_args.add_argument("--last", type=int, default=20)
    stop_args.add_argument("--auto", action="store_true", help="only runs Wingman stopped itself")
    bench_args = sub.add_parser("bench")
    bench_args.add_argument("--since", help='local time, e.g. "2026-11-28 06:00"')
    bench_args.add_argument("--until", help="local time; runs started before it")
    bench_args.add_argument("--days", type=int, default=7, help="without --since/--until: the last this many days")
    bench_args.add_argument("--lost-cap", type=float, default=60., help="most minutes counted lost after one auto stop")
    args = p.parse_args(argv)
    out = ({"loaded": ingest(args.logs, args.db)} if args.command == "ingest" else
           daily(args.db, args.days) if args.command == "daily" else
           runs(args.db, args.last) if args.command == "runs" else
           periods(args.db, args.hours) if args.command == "periods" else
           farm(args.db, args.days, args.last) if args.command == "farm" else
           rewards(args.db, args.days) if args.command == "rewards" else
           stops(args.db, args.days, args.last, args.auto) if args.command == "stops" else
           bench(args.db, args.since, args.until, args.days, args.lost_cap) if args.command == "bench" else
           sectors(args.db))
    json.dump(out, sys.stdout, indent=1)
    print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
