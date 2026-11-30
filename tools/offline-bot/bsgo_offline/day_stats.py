"""Today's totals for the panels: Auto-mine's rocks and Auto-fight's kills and Cubits, live.

A Wingman day starts at 08:00 on this PC's clock (Austin time). The user, 2026-11-29: "Since I
usually play around the midnight, the daily counter should zero at 8am Austin time".

Mining and Cubits are read from the run folders as they are written: each Auto-mine run's
mining/timeline.jsonl ("mined" decisions carry the resource and amount) and each run's
rewards.jsonl (the combat log's "+ <amount> X Cubits" lines), so a running run counts too.
"""
from datetime import datetime, timedelta
import json
from pathlib import Path
import time

DAY_START_HOUR = 8
NPC_FOLDERS = ("npc_fight", "spectris_farm")  # Auto-fight and the farms; their Cubits are NPC pay


def day_of(epoch):
    """The Wingman day an instant belongs to, "YYYY-MM-DD" (the date its 08:00 start fell on)."""
    return (datetime.fromtimestamp(epoch) - timedelta(hours=DAY_START_HOUR)).strftime("%Y-%m-%d")


def day_start(epoch):
    """When the Wingman day holding `epoch` began, as an epoch."""
    day = datetime.strptime(day_of(epoch), "%Y-%m-%d")
    return (day + timedelta(hours=DAY_START_HOUR)).timestamp()


def _rows(path):
    try:
        lines = Path(path).read_text(encoding="utf-8").splitlines()
    except OSError:
        return []
    rows = []
    for line in lines:
        try:
            row = json.loads(line)
        except ValueError:
            continue  # a line still being written
        if isinstance(row, dict) and isinstance(row.get("at"), (int, float)):
            rows.append(row)
    return rows


def _fresh(path, since):
    try:
        return path.stat().st_mtime >= since
    except OSError:
        return False


def mining_today(runs_root, since, now):
    """Rocks Auto-mine broke since `since`, per resource with the amount, and its running time."""
    resources, runs, seconds = {}, 0, 0.
    for timeline in Path(runs_root).glob("*/mining/timeline.jsonl"):
        if not _fresh(timeline, since):
            continue
        rows = [row for row in _rows(timeline) if since <= row["at"] <= now]
        if not rows:
            continue
        runs += 1
        seconds += rows[-1]["at"] - rows[0]["at"]
        for row in rows:
            if row.get("decision") == "mined" and isinstance(row.get("resource"), str):
                place = resources.setdefault(row["resource"], {"rocks": 0, "amount": 0})
                place["rocks"] += 1
                place["amount"] += int(row.get("amount") or 0)
    rocks = sum(place["rocks"] for place in resources.values())
    return {"runs": runs, "minutes": round(seconds / 60), "rocks": rocks,
            "rocks_per_hour": round(rocks * 3600 / seconds, 1) if seconds >= 60 else None,
            "resources": dict(sorted(resources.items()))}


def cubits_today(runs_root, since, now):
    """Cubits the combat log paid since `since` in Auto-fight and farm runs."""
    total = 0
    for rewards in Path(runs_root).glob("*/rewards.jsonl"):
        if not _fresh(rewards, since) or not any((rewards.parent / name).is_dir() for name in NPC_FOLDERS):
            continue
        total += sum(int(row.get("amount") or 0) for row in _rows(rewards)
                     if row.get("item") == "Cubits" and since <= row["at"] <= now)
    return total


def today(runs_root, npc_directory, *, now=None):
    """The panels' Today: {day, since, mining, npc}; never raises on missing or partial files."""
    from .npc_stats import daily_summary
    now = time.time() if now is None else now
    since = day_start(now)
    npc = daily_summary(npc_directory, now=now)
    npc.pop("date", None)
    return {"day": day_of(now), "since": since, "mining": mining_today(runs_root, since, now),
            "npc": {**npc, "cubits": cubits_today(runs_root, since, now)}}
