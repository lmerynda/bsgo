"""Write tests/goldens/diagnostics.json: Python's recognition_failures,
_terminal_result_summary and _observation_status on seeded random inputs, and one
DiagnosticRun session (frames, sidecars, journal events, report) with the
run-, clock- and machine-dependent values taken out.

Run with PYTHONPATH=<repo>/tools/offline-bot from the dashboard folder.
"""
import json
import random
import tempfile
from pathlib import Path
from types import SimpleNamespace

from PIL import Image

from bsgo_offline.diagnostics import DiagnosticRun, _terminal_result_summary, recognition_failures
from bsgo_offline.state import FieldValue, Snapshot
from bsgo_offline.trace import iter_trace_events

rng = random.Random(1212)
REASONS = [None, "", "glyphs_unread", "asteroid_title_not_verified", "measured_hud_scale", "native_client_size_required",
           "mining_recognizer_not_validated:hp", "x" * 3]
NAMES = ["speed", "distance", "asteroid_selected", "target_identity", "selected_marker_scan_state", "selected_scan_resource",
         "target_max_hp", "ocr_evidence", "hull"]


def spec(sequence, at, fields, healthy=True, reason=None):
    return {"sequence": sequence, "session_epoch": 1, "acquisition_sequence": sequence, "acquired_at": at, "published_at": at,
            "layout": "original", "frame_size": [2560, 1440], "healthy": healthy, "reason": reason, "window_id": "synthetic:1",
            "fields": fields}


def snapshot(row):
    fields = {name: FieldValue(value, at, valid, reason) for name, (value, at, valid, reason) in row["fields"].items()}
    return Snapshot(row["sequence"], row["session_epoch"], row["acquisition_sequence"], row["acquired_at"], row["published_at"],
                    row["layout"], tuple(row["frame_size"]), fields, healthy=row["healthy"], reason=row["reason"],
                    window_id=row["window_id"])


def random_snapshot(sequence):
    at = 10.0
    fields = {}
    for name in rng.sample(NAMES, rng.randint(0, len(NAMES))):
        valid = rng.random() < 0.6
        value = {"speed": rng.choice([0, 3.5]), "distance": 1200, "asteroid_selected": rng.choice([True, False]),
                 "target_identity": "asteroid:a", "selected_marker_scan_state": "unknown", "selected_scan_resource": None,
                 "target_max_hp": 1250, "hull": [1, 2.5, {"a": None}],
                 "ocr_evidence": rng.choice([{}, {"speed_confidence": 0.75, "target_hp_confidence": 1, "distance_confidence": True,
                                                  "hull_confidence": "high"}])}[name]
        observed = rng.choice([at, at, at - 1.5, at - 3])
        fields[name] = [value if valid else None, observed, valid, None if valid else rng.choice(REASONS)]
    healthy = rng.random() < 0.85
    return spec(sequence, at, fields, healthy, None if healthy else rng.choice([None, "", "capture_failed"]))


def random_result():
    if rng.random() < 0.1:
        return rng.choice([None, "text", 3])
    result = {}
    for name in ["state", "reason", "mining_ready", "final_stop_observed", "cancel_requested", "brake_reason", "other"]:
        if rng.random() < 0.6:
            result[name] = rng.choice(["blocked", "y" * 600, True, 0, 1.5, None, [1], {"a": 1}])
    if rng.random() < 0.7:
        rejection = {}
        for name in ["observation_sequence", "acquisition_sequence", "snapshot_healthy", "read_error", "image_reference",
                     "sidecar_reference", "snapshot_reason"]:
            if rng.random() < 0.7:
                rejection[name] = rng.choice([4, True, 2.5, None, "r" * 300, "ok", [1]])
        if rng.random() < 0.7:
            rejection["fields"] = {f"field-{i}-" + "n" * rng.choice([0, 60]): rng.choice([
                {"present": True, "valid": False, "fresh": 1, "reason": rng.choice(["z" * 200, None, 5])},
                {"present": False}, "not a dict"]) for i in range(rng.randint(0, 11))}
        result["first_rejection"] = rejection
    return result


class Native:
    def __init__(self, width, height, rgb):
        self.width, self.height, self.rgb = width, height, rgb

    def to_image(self):
        return Image.frombytes("RGB", (self.width, self.height), self.rgb)


def session():
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        saved = folder / "saved.png"
        saved.write_bytes(b"\x89PNG fake saved frame bytes")
        run = DiagnosticRun(folder / "run", mode="synthetic_session", configuration={"maximum_image_age": 1.5, "note": "Ä"},
                            frame_capacity=10, max_frames=2, max_failed_frames=1)
        good = {"speed": [0, 10.0, True, None]}
        bad = {"speed": [None, 10.0, False, "glyphs_unread"]}
        plan = [(good, "saved"), (bad, "saved"), (good, "native"), (bad, "saved"), (good, "saved"), (good, "none"), (bad, "none")]
        rows = []
        for index, (fields, source) in enumerate(plan, start=1):
            row = spec(index, 10.0 + index, {k: [v[0], 10.0 + index, v[2], v[3]] for k, v in fields.items()})
            rows.append({"snapshot": row, "source": source})
            sample = {"saved": SimpleNamespace(path=saved),
                      "native": Native(2, 1, bytes([255, 0, 0, 0, 0, 255])),
                      "none": SimpleNamespace()}[source]
            run.observation(snapshot(row), [], sample, {"recognition": 0.25})
        report = run.close(shutdown={"runtime": True}, result={"state": "completed", "warning": "slow disk",
                                                                  "firing_state_after_probe": "off"})
        run_id = run.journal.run_id
        events = [event["payload"] for event in iter_trace_events(run.directory / "trace", run_id)]
        files = sorted(p.relative_to(run.directory).as_posix() for p in run.directory.rglob("*")
                       if p.is_file() and not p.relative_to(run.directory).as_posix().startswith("trace/"))
        sidecars = {p.relative_to(run.directory).as_posix(): json.loads(p.read_text(encoding="utf-8"))
                    for p in (run.directory / "failed-recognition").glob("*.json")}
        manifest = json.loads((run.directory / "manifest.json").read_text(encoding="utf-8"))
    return {"rows": rows, "saved_sha256": __import__("hashlib").sha256(b"\x89PNG fake saved frame bytes").hexdigest(),
            "report": report, "events": events, "files": files, "sidecars": sidecars, "manifest": manifest}


def main():
    failures = []
    for index in range(200):
        row = random_snapshot(index + 1)
        failures.append({"snapshot": row, "failures": recognition_failures(snapshot(row))})
    summaries = []
    for _ in range(200):
        result = random_result()
        summaries.append({"result": result, "summary": _terminal_result_summary(result)})
    statuses = []
    for index in range(80):
        row = random_snapshot(index + 1)
        config = rng.choice([{}, {"maximum_image_age": 1}, {"maximum_image_age": 2.5}])
        holder = SimpleNamespace(manifest={"configuration": config})
        now = rng.choice([10.0, 10.5, 12.25])
        statuses.append({"snapshot": row, "configuration": config, "now": now,
                         "status": DiagnosticRun._observation_status(holder, snapshot(row), now)})
    golden = {"recognition_failures": failures, "terminal_result_summary": summaries, "observation_status": statuses,
              "session": session()}
    out = Path(__file__).resolve().parent.parent / "tests" / "goldens" / "diagnostics.json"
    out.write_text(json.dumps(golden, indent=None, ensure_ascii=False), encoding="utf-8")
    print(out.name, out.stat().st_size)


main()
