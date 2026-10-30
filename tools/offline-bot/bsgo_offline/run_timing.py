"""Where a mining run's time went, worst first: a reading of its saved files only.

  python -m bsgo_offline.run_timing <run folder>     # logs/mining/live-*/manual-assist-*

- steps: seconds per Auto-mine step (choosing, scanning, turning, approaching, mining, ...)
  from mining/timeline.jsonl, with how often each was entered;
- rocks: mined rocks, and the seconds per rock over the run;
- passes: each scan pass's seconds, clicks, Z presses, clicks that found no asteroid
  (selection_unverified) and how late its frames were read (published - acquired).
"""
import argparse, glob, json, statistics, sys
from pathlib import Path


def steps(timeline):
    rows = [json.loads(line) for line in timeline.read_text(encoding="utf-8").splitlines() if line.strip()]
    marks = [row for row in rows if "step" in row]
    totals = {}
    for row, after in zip(marks, marks[1:]):
        total, count = totals.get(row["step"], (0., 0))
        totals[row["step"]] = (total + after["at"] - row["at"], count + 1)
    mined = [row for row in rows if row.get("decision") == "mined"]
    span = (rows[-1]["at"] - rows[0]["at"]) if rows else 0.
    return {"seconds": round(span, 1),
            "steps": sorted(({"step": k, "seconds": round(t, 1), "entered": n} for k, (t, n) in totals.items()),
                            key=lambda row: -row["seconds"]),
            "rocks": {"mined": len(mined), "seconds_per_rock": round(span / len(mined), 1) if mined else None,
                      "by_resource": {r: sum(1 for m in mined if m.get("resource") == r)
                                      for r in sorted({m.get("resource") for m in mined})}}}


def scan_pass(folder):
    acquired, published, events = [], [], []
    for path in glob.glob(str(folder / "trace" / "*-000001.jsonl")):
        for line in Path(path).read_text(encoding="utf-8").splitlines():
            try:
                payload = json.loads(line)["payload"]
            except (ValueError, KeyError):
                continue
            if payload.get("event") == "observation":
                acquired.append(payload["snapshot"]["acquired_at"])
                published.append(payload["snapshot"]["published_at"])
            elif payload.get("event") == "input_request":
                events.append(payload["record"]["at"])
    try:
        scan = json.loads((folder / "visible-scan.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        scan = {}
    rows = (scan.get("visible_scan") or {}).get("rows") or []
    lag = [p - a for a, p in zip(acquired, published)]
    times = acquired + events
    return {"pass": folder.name, "seconds": round(max(times) - min(times), 1) if times else 0.,
            "reason": scan.get("reason"), "clicks": (scan.get("visible_scan") or {}).get("clicks_sent"),
            "z": (scan.get("visible_scan") or {}).get("scan_inputs_sent"),
            "no_asteroid": sum(1 for row in rows if row.get("status") == "selection_unverified"),
            "frame_lag_median": round(statistics.median(lag), 2) if lag else None,
            "frame_lag_max": round(max(lag), 2) if lag else None}


def timing(run):
    run = Path(run)
    out = steps(run / "mining" / "timeline.jsonl") if (run / "mining" / "timeline.jsonl").exists() else {}
    passes = [scan_pass(Path(folder)) for folder in sorted(glob.glob(str(run / "scan-*")))]
    out["passes"] = passes
    out["pass_totals"] = {"seconds": round(sum(p["seconds"] for p in passes), 1),
                          "clicks": sum(p["clicks"] or 0 for p in passes), "z": sum(p["z"] or 0 for p in passes),
                          "no_asteroid": sum(p["no_asteroid"] for p in passes),
                          "blocked": sum(1 for p in passes if p["reason"] and "required" in p["reason"])}
    return out


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("run")
    json.dump(timing(p.parse_args(argv).run), sys.stdout, indent=1); print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
