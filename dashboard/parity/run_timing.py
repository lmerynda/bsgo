"""Dump run_timing.timing() on a synthetic run folder for tests/run_timing_parity.rs.

The golden holds every input file's text and the JSON text Python printed (indent=1),
so the Rust test rebuilds the folder and compares bytes.
    PYTHONPATH=tools/offline-bot python dashboard/parity/run_timing.py
"""
import json
from pathlib import Path
import tempfile

from bsgo_offline.run_timing import timing

OUT = Path(__file__).resolve().parents[1] / "tests" / "goldens" / "run_timing.json"


def lines(rows):
    return "".join(json.dumps(row) + "\n" for row in rows)


files = {
    "mining/timeline.jsonl": lines([
        {"at": 1764400000.25, "step": "choosing"}, {"at": 1764400003.5, "step": "scanning"},
        {"at": 1764400010.125, "decision": "chose", "target": "a"},
        {"at": 1764400011.0, "step": "turning"}, {"at": 1764400013.75, "step": "mining"},
        {"at": 1764400060.0, "decision": "mined", "resource": "Water", "amount": 3268},
        {"at": 1764400061.0, "step": "choosing"}, {"at": 1764400064.05, "step": "mining"},
        {"at": 1764400090.0, "decision": "mined", "resource": "Tylium", "amount": 1200},
        {"at": 1764400100.0, "decision": "mined", "resource": "Water", "amount": 500},
        {"at": 1764400101.3, "step": "ended"}]) + "\n   \n",
    "scan-0001/trace/trace-aa-000001.jsonl": lines([
        {"journal_sequence": 1, "payload": {"event": "observation", "snapshot": {"acquired_at": 10.0, "published_at": 10.07}}},
        {"journal_sequence": 2, "payload": {"event": "input_request", "record": {"at": 10.5}}},
        {"journal_sequence": 3, "payload": {"event": "observation", "snapshot": {"acquired_at": 11.0, "published_at": 11.31}}},
        {"journal_sequence": 4, "payload": {"event": "other"}},
        {"journal_sequence": 5, "payload": {"event": "observation", "snapshot": {"acquired_at": 12.0, "published_at": 12.115}}},
        {"journal_sequence": 6, "payload": {"event": "observation", "snapshot": {"acquired_at": 13.0, "published_at": 13.2}}},
        {"journal_sequence": 7, "payload": {"event": "input_request", "record": {"at": 14.75}}}]) + "{torn\n",
    "scan-0001/trace/trace-aa-000002.jsonl": lines([
        {"journal_sequence": 8, "payload": {"event": "input_request", "record": {"at": 99.0}}}]),
    "scan-0001/visible-scan.json": json.dumps({"reason": "scan_complete", "visible_scan": {
        "clicks_sent": 7, "scan_inputs_sent": 3, "rows": [{"status": "selection_unverified"}, {"status": "scanned"},
                                                          {"status": "selection_unverified"}]}}),
    "scan-0002/visible-scan.json": json.dumps({"reason": "speed_zero_required", "visible_scan": None}),
    "Scan-0003/visible-scan.json": "{not json",
}
with tempfile.TemporaryDirectory() as directory:
    run = Path(directory) / "manual-assist-x"
    for name, text in files.items():
        path = run / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    out = json.dumps(timing(run), indent=1)
OUT.write_text(json.dumps({"files": files, "out": out}, indent=1), encoding="utf-8")
print(out)
