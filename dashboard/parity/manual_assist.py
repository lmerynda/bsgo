"""Dump ManualAssistController.actions_snapshot() bodies for tests/manual_assist_parity.rs.

Each case is a scene (fields as [name, value, observed_at, valid, reason]), a fixed clock and the
runner's capabilities; the golden holds the API body text json.dumps(state, ensure_ascii=False)
wrote, so token hashes, key order and number forms are compared byte for byte.
    PYTHONPATH=tools/offline-bot python dashboard/parity/manual_assist.py
"""
import json
from pathlib import Path
import tempfile

from bsgo_offline.manual_assist import ManualAssistController
from bsgo_offline.state import FieldValue, Snapshot
from bsgo_offline.tracking import SelectionTrack

OUT = Path(__file__).resolve().parents[1] / "tests" / "goldens" / "manual_assist.json"
AT = 100.0


def target(at=AT, **changes):
    values = {"speed": 0, "distance": 1000, "asteroid_selected": True, "target_identity": "asteroid:hp:3900",
              "target_portrait": [3] * 144, "target_max_hp": 3900, "hull_current": 5005, "hull_max": 5005,
              "view_revision": 1, "selection_track_id": 1, **changes}
    return [[name, value, at, True, None] for name, value in values.items()]


def scene(fields, *, sequence=7, at=AT, frame=(4, 3), healthy=True):
    return {"sequence": sequence, "at": at, "frame": list(frame), "healthy": healthy, "fields": fields}


def replaced(fields, name, value, observed_at=AT, valid=True, reason=None):
    rows = [row for row in fields if row[0] != name]
    return rows + [[name, value, observed_at, valid, reason]]


stopped = replaced(replaced(target(), "asteroid_selected", False), "target_identity", None, valid=False, reason="no_target")
scanner = target()
for name in ("speed", "hull_current", "hull_max"):
    scanner = replaced(scanner, name, None, valid=False, reason="translucent_native_text")
scanner = replaced(scanner, "stationary_scan_evidence", {
    "profile": "native-stationary-scanner-v1", "input_scope": "scanner_only", "frame_size": [2560, 1440],
    "stationary_verified": True, "full_hull_verified": True, "speed": 0.0, "hull_current": 5005, "hull_max": 5005})
calibrated = replaced(replaced(replaced(target(distance=181.5, speed=0.0), "hud_scale", {"status": "registered", "scale": 0.865}),
    "ocr_evidence", {"startup_calibration": {"status": "registered", "method": "measured_hud_scale"}}),
    "target_current_hp", None, valid=False, reason="synthetic_incomplete_glyph")

CASES = [
    {"name": "selected_target", "scene": scene(target()), "clock": 100.25, "supports": None},
    {"name": "selected_target_runner", "scene": scene(target()), "clock": 100.25,
     "supports": ["visible_scan", "npc_fight", "auto_mine"], "wheel_point": [2, 1], "track": True},
    {"name": "stopped_scene", "scene": scene(stopped), "clock": 100.5, "supports": ["visible_scan"], "track": True},
    {"name": "scanner_only", "scene": scene(scanner, frame=(2560, 1440)), "clock": 100.0, "supports": []},
    {"name": "calibrated_unknown_hp", "scene": scene(calibrated, sequence=12), "clock": 101.75, "supports": ["spectris_farm"]},
    {"name": "out_of_range", "scene": scene(target(distance=4500)), "clock": 100.0, "supports": []},
    {"name": "below_half_hull", "scene": scene(target(hull_current=2000)), "clock": 100.0, "supports": []},
    {"name": "flying", "scene": scene(target(speed=12)), "clock": 100.0, "supports": [], "track": True},
    {"name": "stale", "scene": scene(target()), "clock": 103.0, "supports": []},
    {"name": "unhealthy", "scene": scene(target(), healthy=False), "clock": 100.0, "supports": []},
    {"name": "no_image", "scene": None, "clock": 100.0, "supports": []},
]


def build(spec):
    if spec is None:
        return None
    fields = {name: FieldValue(tuple(value) if name == "target_portrait" and isinstance(value, list) else value,
                               observed_at, valid, reason)
              for name, value, observed_at, valid, reason in spec["fields"]}
    return Snapshot(spec["sequence"], 1, spec["sequence"], spec["at"], spec["at"], "largehud-20261003",
                    tuple(spec["frame"]), fields, spec["healthy"], window_id="42:17")


def track(snapshot):
    fields = snapshot.fields
    return SelectionTrack(fields["selection_track_id"].value, snapshot.context, snapshot.acquired_at,
                          snapshot.acquired_at, fields["target_identity"].value, fields["target_portrait"].value, None)


rows = []
with tempfile.TemporaryDirectory() as temporary:
    for case in CASES:
        snapshot = build(case["scene"])
        runner = None
        if case["supports"] is not None:
            def runner(name, **kwargs):
                raise AssertionError("no run in a snapshot")
            for name in case["supports"]:
                setattr(runner, "supports_" + name, True)
        controller = ManualAssistController(Path(temporary) / case["name"], snapshot_provider=lambda: snapshot,
            runner=runner, clock=lambda: case["clock"], wheel_point=case.get("wheel_point"),
            selection_track_provider=track if case.get("track") else None)
        body = json.dumps(controller.actions_snapshot(), ensure_ascii=False, allow_nan=False)
        rows.append({**case, "body": body})
OUT.write_text(json.dumps({"cases": rows}, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(OUT, len(rows), OUT.stat().st_size)
