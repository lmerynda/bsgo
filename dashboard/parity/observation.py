"""Dump observation_api / game_observation / live_frame results for tests/observation.rs.

The cases are the provider variants of tools/offline-bot/tests/test_observation_api.py,
test_selected_scan_display.py and test_selected_scan_resources.py (finite values only:
JSON cannot carry NaN or infinity), plus shared-snapshot projections. Bodies are written
exactly as the API writes them, with generated_at_utc replaced by "<utc>".

Run with the dashboard's Python environment from the repo root:
    PYTHONPATH=tools/offline-bot python dashboard/parity/observation.py
"""
import copy
import json
from pathlib import Path

from bsgo_offline.game_observation import game_state_view, snapshot_payload
from bsgo_offline.observation_api import OBSERVATION_SCHEMA, observation_snapshot
from bsgo_offline.state import FieldValue, Snapshot

OUT = Path(__file__).resolve().parents[1] / "tests" / "goldens" / "observation.json"


def dump(value):
    return json.dumps(value, ensure_ascii=False, allow_nan=False)


def providers():
    field = lambda value: {"value": value, "valid": True, "fresh": True, "observed_at": 99.8}
    startup = {"phase": "connected", "instance_id": "fixture"}
    mode = {"actual_mode": "manual", "requested_mode": "manual", "pending": False}
    actions = {"attached_controller": "fixture",
        "ownership": {"owner": None, "state": "idle"},
        "current_observation": {"sequence": 7, "acquired_at": 99.8, "age_seconds": .2,
            "healthy": True, "fields": {name: field(value) for name, value in {
                "speed": 0, "distance": 4500, "asteroid_selected": True,
                "target_identity": "asteroid:fixture", "hull_current": 5005,
                "hull_max": 5005, "target_current_hp": 4618, "target_max_hp": 4618}.items()}},
        "assessment_context": {"token": "not-an-observation-permission", "context_key": "same-target",
            "expires_at": 114.8, "observation_sequence": 7, "wheel_point": [1280, 400]},
        "routines": {"approach_current_target": {"available": True, "ready": True,
            "active": False, "state": "canceled", "phase": "canceled", "reason": None}},
        "last_input_delivery": {"outcome": "injected"}, "last_confirmed_effect": None}
    return startup, mode, actions


def telemetry(actions, **changes):
    value = {"display_only": True, "speed": 25.7, "hull_current": 4684, "hull_max": 5005,
             "energy_current": 671, "energy_max": 800, "reasons": {}, **changes}
    actions["current_observation"]["fields"]["ship_telemetry"] = {
        "value": value, "valid": True, "fresh": True, "observed_at": 99.8}


observation_cases = []


def case(name, change=None, *, collected_at=100, started_at=99.9, **extra):
    startup, mode, actions = providers()
    if change:
        change(startup, mode, actions)
    inputs = copy.deepcopy((startup, mode, actions))
    result = observation_snapshot(startup, mode, actions, collected_at=collected_at, started_at=started_at, **extra)
    result["generated_at_utc"] = "<utc>"
    observation_cases.append({"name": name, "startup": inputs[0], "mode": inputs[1], "actions": inputs[2],
        "collected_at": collected_at, "started_at": started_at,
        "actions_collected_at": extra.get("actions_collected_at"), "source_errors": extra.get("source_errors"),
        "expected": dump(result)})


def fields(actions):
    return actions["current_observation"]["fields"]


case("fresh_zero_speed_unclamped_distance_and_assessment")
case("float_collection_times", collected_at=100.25, started_at=100)


def survive(startup, mode, actions):
    telemetry(actions)
    for name, field in fields(actions).items():
        if name != "ship_telemetry":
            field.update(value=None, valid=False, reason="selected_panel_anchor_missing_or_ambiguous")
    mode["actual_mode"] = "autopilot"


case("general_ship_readings_survive_missing_asteroid_and_autopilot_mode", survive)
for index, changes in enumerate(({"speed": True}, {"hull_current": None}, {"energy_max": 0},
                                 {"energy_current": 900}, {"reasons": {"hull": "complete_ratio_not_verified"}},
                                 {"speed": -1}, {"energy_max": "800"}, {"reasons": {"layout": "moved"}})):
    case(f"bad_ship_instrument_{index}", lambda s, m, a, c=changes: telemetry(a, **c))
for index, (raw_changes, field_changes, telemetry_changes, extra) in enumerate((
        ({"age_seconds": 2}, {}, {}, {}), ({"age_seconds": -1}, {}, {}, {}), ({"age_seconds": None}, {}, {}, {}),
        ({"healthy": False}, {}, {}, {}), ({}, {"valid": False}, {}, {}), ({}, {"fresh": False}, {}, {}),
        ({}, {"observed_at": 99.7}, {}, {}), ({"acquired_at": None}, {"observed_at": None}, {}, {}),
        ({}, {}, {"display_only": False}, {}), ({}, {}, {}, {"actions_collected_at": 98}))):
    def change(s, m, a, r=raw_changes, f=field_changes, t=telemetry_changes):
        telemetry(a, **t)
        fields(a)["speed"].update(value=None, valid=False)
        fields(a)["ship_telemetry"].update(f)
        a["current_observation"].update(r)
    case(f"general_ship_requires_current_image_{index}", change, **extra)
for source in ("startup", "actions", "mode", None):
    def change(s, m, a, source=source):
        telemetry(a)
        if source is None:
            s["phase"] = "blocked"
    case(f"disconnection_and_source_errors_{source}", change,
         source_errors={source: "fixture failure"} if source else {})


def partial(s, m, a):
    fields(a)["target_current_hp"].update(value=12, valid=False, reason="incomplete_glyph")
    fields(a)["distance"]["value"] = -2
    fields(a)["speed"]["observed_at"] = 99.7


case("rejected_partial_semantic_and_wrong_image_fields", partial)
for index, changes in enumerate(({"age_seconds": 2}, {"age_seconds": -1}, {"healthy": False}, {"age_seconds": None})):
    case(f"stale_unhealthy_missing_{index}", lambda s, m, a, c=changes: a["current_observation"].update(c))
case("missing_speed_field", lambda s, m, a: fields(a).pop("speed"))


def pending(s, m, a):
    m.update(pending=True, requested_mode="autopilot")
    a["routines"]["auto_scan_selected"] = {"active": True, "state": "waiting",
        "phase": "waiting", "processing": "observing selected target", "waiting_for": "stationary ship",
        "expected_next_step": "scan selected target once", "available": True, "ready": False}


def faulted(s, m, a):
    pending(s, m, a)
    s.update(phase="blocked", reason="source_occluded")
    a["ownership"].update(owner="approach_current_target", state="faulted")
    a["routines"]["approach_current_target"].update(active=True, phase="faulted",
        waiting_for="proved stop", expected_next_step="human recovery")


case("pending_mode_waiting_toggle", pending)
case("disconnected_retained_owner", faulted)
case("expired_assessment_context", lambda s, m, a: a["assessment_context"].update(expires_at=99.99))
case("delayed_actions_collection", actions_collected_at=98)
case("unattached", lambda s, m, a: (s.clear(), m.clear(), a.clear()))
case("no_wheel_point", lambda s, m, a: a["assessment_context"].pop("wheel_point"))
case("evidence_and_synthetic", lambda s, m, a: (a.update(last_input_intent={"kind": "press"}, synthetic_demo=True,
                                                         app_control_enabled=True, routine_decisions_enabled=False),
                                                 s.update(game="BSGO", retry_available=True),
                                                 m.update(autopilot_available=True, mission_decisions_owner="core")))
for change_name in ("none", "wrong_frame", "non_asteroid", "invalid_target", "stale_target", "unsupported"):
    def change(s, m, a, change_name=change_name):
        a["current_observation"]["frame_size"] = [2560, 1440]
        f = fields(a)
        f["selected_marker_scan_state"] = {**f["speed"], "value": "scanned"}
        if change_name == "wrong_frame":
            f["selected_marker_scan_state"]["observed_at"] = 99.7
        elif change_name == "unsupported":
            f["selected_marker_scan_state"]["value"] = "unscanned"
        elif change_name == "non_asteroid":
            f["asteroid_selected"]["value"] = False
        elif change_name in ("invalid_target", "stale_target"):
            f["asteroid_selected"]["valid" if change_name == "invalid_target" else "fresh"] = False
    case(f"selected_marker_{change_name}", change)
for change_name in (None, "stale", "other_image", "no_target", "no_scan", "bad_scan", "bad_resource", "geometry"):
    def change(s, m, a, change_name=change_name):
        f = fields(a)
        a["current_observation"]["frame_size"] = [2560, 1440]
        f["selected_marker_scan_state"] = {**f["speed"], "value": "scanned"}
        f["selected_scan_resource"] = {**f["speed"], "value": "Water"}
        if change_name == "stale":
            a["current_observation"]["age_seconds"] = 3
        elif change_name == "other_image":
            f["selected_scan_resource"]["observed_at"] -= .1
        elif change_name == "no_target":
            f["asteroid_selected"]["value"] = False
        elif change_name == "no_scan":
            del f["selected_marker_scan_state"]
        elif change_name == "bad_scan":
            f["selected_marker_scan_state"]["valid"] = False
        elif change_name == "bad_resource":
            f["selected_scan_resource"]["value"] = "Copper"
        elif change_name == "geometry":
            a["current_observation"]["frame_size"] = [1920, 1080]
    case(f"selected_scan_resource_{change_name}", change)


snapshot_cases = []
TARGET = {"present": True, "kind": "asteroid", "distance": 1421, "current_hp": 4674, "max_hp": 5000, "reason": None}
SHIP = {"display_only": True, "speed": 25.7, "hull_current": 4684, "hull_max": 5005,
        "energy_current": 671, "energy_max": 800, "reasons": {}}


def snapshot_case(name, field_specs, *, now=10.5, acquired_at=10.0, healthy=True, reason=None, none=False):
    spec = {"sequence": 4, "session_epoch": 2, "acquisition_sequence": 9, "acquired_at": acquired_at,
            "published_at": acquired_at + .01, "layout": "fixture", "frame_size": [3096, 1704],
            "healthy": healthy, "reason": reason, "window_id": "17",
            "fields": {k: {"value": v[0], "observed_at": v[1], "valid": v[2], "reason": v[3]} for k, v in field_specs.items()}}
    snapshot = None if none else Snapshot(spec["sequence"], spec["session_epoch"], spec["acquisition_sequence"],
        acquired_at, spec["published_at"], "fixture", (3096, 1704),
        {k: FieldValue(v[0], v[1], v[2], v[3]) for k, v in field_specs.items()}, healthy, reason, window_id="17")
    snapshot_cases.append({"name": name, "snapshot": None if none else spec, "now": now,
                           "payload": dump(snapshot_payload(snapshot, now)), "game_state": dump(game_state_view(snapshot, now))})


snapshot_case("no_snapshot", {}, none=True)
snapshot_case("ship_and_target", {"ship_telemetry": (SHIP, 10.0, True, None), "selected_target": (TARGET, 10.0, True, None)})
snapshot_case("stale_target", {"selected_target": (TARGET, 10.0, True, None)}, now=12.1)
snapshot_case("future_image", {"selected_target": (TARGET, 10.0, True, None)}, now=9.9)
snapshot_case("unhealthy", {"selected_target": (TARGET, 10.0, True, None)}, healthy=False, reason="occluded")
snapshot_case("invalid_target_field", {"selected_target": (None, 10.0, False, "card_missing")})
snapshot_case("old_target_field", {"selected_target": (TARGET, 9.5, True, None)})
for index, change in enumerate(({"kind": "planetoid"}, {"current_hp": 5001}, {"max_hp": 0}, {"distance": -1},
                                {"present": None}, {"reason": "card_partial"}, {"current_hp": True},
                                {"distance": 12.5, "max_hp": 4674.0})):
    snapshot_case(f"target_variant_{index}", {"selected_target": ({**TARGET, **change}, 10.0, True, None)})
snapshot_case("hud_layout_reported", {"hud_layout": ({"status": "moved", "reason": "panel_shift", "message": "HUD moved",
    "consecutive_mismatch_frames": 3, "required_frames": 5}, 10.0, True, None)})
snapshot_case("hud_layout_not_dict", {"hud_layout": ("moved", 10.0, True, None)})
snapshot_case("layout_calibration", {"ocr_evidence": ({"startup_calibration": {"scale": 0.76, "origin": [1, 2]}}, 10.0, True, None)})
snapshot_case("ship_not_display_only", {"ship_telemetry": ({**SHIP, "display_only": False}, 10.0, True, None)})
snapshot_case("ship_ratio_missing", {"ship_telemetry": ({**SHIP, "energy_max": None}, 10.0, True, None)})

OUT.write_text(json.dumps({"observation": observation_cases, "snapshots": snapshot_cases,
                           "schema": dump(OBSERVATION_SCHEMA)}, ensure_ascii=False, indent=1) + "\n", encoding="utf-8", newline="\n")
print(f"{len(observation_cases)} observation and {len(snapshot_cases)} snapshot cases -> {OUT}")
