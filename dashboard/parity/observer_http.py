"""Raw responses of the Python dashboard server (observer_ui.make_server) for tests/observer_http_parity.rs.

Every route and every refusal path is sent as raw bytes to a server on a free port, with
deterministic fakes for the adapters, and the raw response is recorded. A response keeps its
status line, headers and body; the Server and Date lines are dropped, values that change from
run to run (clocks, uuids, the runs root path, status ages) are replaced by placeholders and
Content-Length is recomputed from the normalised body. Large bodies are kept as a SHA-256.

The fakes, the runs-root tree and the request sequence are written into the golden too, so the
Rust test rebuilds the same tree and fakes from it.

Run from the repo root with the dashboard's Python environment:
    PYTHONPATH=tools/offline-bot python dashboard/parity/observer_http.py
"""
import builtins
import copy
import hashlib
import json
import os
import re
import socket
import tempfile
from pathlib import Path
from threading import Thread

from bsgo_offline import observer_ui
from bsgo_offline.live_frame import LiveImageError

REPO = Path(__file__).resolve().parents[2]
OUT = REPO / "dashboard" / "tests" / "goldens" / "observer_http.json"
BODY_LIMIT = 2048
VOLATILE = ("server_monotonic", "server_utc", "at_utc", "status_age_seconds", "instance_id",
            "connection_id", "generated_at_utc", "collected_at", "collection_started_at",
            "collection_seconds", "actions_collected_at", "started_at", "observed_at", "age_seconds",
            "started_monotonic", "finished_monotonic", "valid_for_seconds")
STAMP = 1_765_000_000_123_456_789


def tree():
    """The runs root: [relative path, latin-1 text, mtime_ns or None] rows and empty dirs."""
    files, dirs = [], []

    def package(name, *, finished=False, synthetic=False, report=None, stamp=STAMP):
        for folder in ("", "/frames", "/failed-recognition"):
            dirs.append(name + folder)
        manifest = {"mode": "fixture_probe", "code_revision": "abc123", "run_id": name}
        if synthetic:
            manifest["synthetic"] = True
        status = {"run_id": name, "mode": "fixture_probe", "worker": {"running": True},
                  "execution": {"phase": "capturing", "processing": "fresh image",
                                "waiting_for": "range 800", "expected_next_step": "PageDown",
                                "first_blocker": None, "last_input_intent": {"kind": "wheel"},
                                "last_input_delivery": {"outcome": "injected"},
                                "last_confirmed_effect": {"speed": 5.0}},
                  "observation": {"sequence": 2, "fields": {"speed": {"value": 5.0, "valid": True,
                                  "fresh": True, "observed_in_current_image": True}}},
                  "last_retained_frame": {"path": "frames/observation-00000002.png", "state": "written"},
                  "note": "café → ok"}
        files.append([f"{name}/manifest.json", json.dumps(manifest), stamp])
        files.append([f"{name}/status.json", json.dumps(status), stamp + 1000])
        files.append([f"{name}/frames/observation-00000001.png", "\x89PNG\r\n\x1a\nolder", None])
        files.append([f"{name}/frames/observation-00000002.png", "\x89PNG\r\n\x1a\nlatest", None])
        files.append([f"{name}/frames/notes.txt", "not an image", None])
        files.append([f"{name}/failed-recognition/observation-00000001.png", "\x89PNG\r\n\x1a\nfailed", None])
        files.append([f"{name}/failed-recognition/observation-00000001.json", json.dumps(
            {"recognition_failures": {"speed": "bad_glyph"},
             "snapshot": {"fields": {"speed": {"valid": False, "reason": "bad_glyph"},
                                     "distance": {"valid": True}}}}), None])
        if finished:
            files.append([f"{name}/report.json", json.dumps(report or {
                "lifecycle": "finalized", "complete_diagnostics": True,
                "result": {"state": "proved", "reason": "done", "motion": [1, 2],
                           "deliveries": [1, 2, 3], "wheel_requests": "x"},
                "shutdown": {"worker": True}}), None])

    package("alpha", stamp=STAMP + 5_000_000_000)
    package("older", finished=True)
    package("synthetic-demo", synthetic=True, stamp=STAMP + 9_000_000_000)
    package("rejected", finished=True, stamp=STAMP + 1_000_000, report={
        "lifecycle": "finalized", "result": {"state": "blocked", "first_blocker": "invalid_target_identity",
            "first_rejection": {"read_error": "RuntimeError: invalid_target_identity",
                "image_reference": "failed-recognition/observation-00000001.png",
                "sidecar_reference": "failed-recognition/observation-00000001.json",
                "observation_sequence": 7,
                "fields": {"target_current_hp": {"reason": "invalid_target_hp_separator"},
                           "speed": {"valid": True}}}}})
    dirs.append("not a run")
    dirs.append("no-manifest")
    files.append(["secret.png", "secret", None])
    files.append(["sidecar-list/manifest.json", "[]", STAMP - 7_000_000_000])
    dirs.append("sidecar-list")
    files.append(["sidecar-list/status.json", "[1, 2]", STAMP - 7_000_000_000])
    return {"dirs": dirs, "files": files}


def build(root, spec):
    for folder in spec["dirs"]:
        (root / folder).mkdir(parents=True, exist_ok=True)
    for relative, text, stamp in spec["files"]:
        path = root / relative
        path.write_bytes(text.encode("utf-8"))
        if stamp is not None:
            os.utime(path, ns=(stamp, stamp))


class Fake:
    """An adapter whose methods are exactly the script's keys."""


def fake(script):
    def method(name):
        def call(self, *args, **kwargs):
            spec = self.script[name]
            if "raise" in spec:
                if spec["raise"] == "LiveImageError":
                    raise LiveImageError(spec["code"], spec["reason"])
                raise getattr(builtins, spec["raise"])("fake")
            if name == "live_frame_image":
                return spec["data"].encode("latin-1"), spec["mime"]
            value = copy.deepcopy(spec["return"])
            if spec.get("echo"):
                value["echo"] = list(args) + list(kwargs.values())
            return value
        return call
    cls = type("Fake", (Fake,), {name: method(name) for name in script})
    obj = cls()
    obj.script = script
    return obj


SNAPSHOT_IDLE = {"actual_mode": "manual", "app_control_enabled": False,
                 "ownership": {"owner": None, "state": "idle", "input_scope": None, "run_id": "fake"},
                 "routines": {"scan_selected": {"available": True, "ready": True, "active": False},
                              "auto_mine": {"available": True, "ready": True, "active": False, "kind": "toggle"},
                              "approach_current_target": {"available": False, "ready": False,
                                                          "reason": "no_target_selected"},
                              "scan_field": {"available": True, "ready": False}},
                 "current_observation": {"healthy": True, "age_seconds": 0.5, "sequence": 3,
                                         "fields": {"distance": {"value": 800, "valid": True, "fresh": True}}},
                 "action_artifacts": {"directory": "<RUN alpha>", "status": "x"}}
STARTED = {"accepted": True, "reason": "started", "state": {"pending": False}}

CONFIGS = {}


def config(name, roles, script, steps, tailnet=None):
    CONFIGS[name] = {"roles": roles, "script": script, "steps": steps, "tailnet": tailnet}


def get(path, headers=(), host="127.0.0.1:{port}", version="HTTP/1.1"):
    lines = [f"GET {path} {version}"]
    if host is not None:
        lines.append(f"Host: {host}")
    lines += list(headers)
    return "\r\n".join(lines) + "\r\n\r\n"


def post(path, body, headers=(), origin="http://127.0.0.1:{port}", ctype="application/json",
         host="127.0.0.1:{port}", length=None):
    data = body if isinstance(body, str) else json.dumps(body)
    lines = [f"POST {path} HTTP/1.1"]
    if host is not None:
        lines.append(f"Host: {host}")
    if origin is not None:
        lines.append(f"Origin: {origin}")
    if ctype is not None:
        lines.append(f"Content-Type: {ctype}")
    if length != "omit":
        lines.append(f"Content-Length: {len(data.encode('latin-1')) if length is None else length}")
    lines += list(headers)
    return "\r\n".join(lines) + "\r\n\r\n" + data


ACTIVITY = "activities"  # cases that need the ported ActivitySwitch

unattached = [
    get("/"), get("/dock"), get("/npc-farm.js"), get("/dashboard"), get("/missing"),
    get("/?x=1#frag"), get("http://127.0.0.1:{port}/api/auto-repair"), get("api:x"),
    get("/api/runs"), get("/api/status"), get("/api/status?run=older"), get("/api/status?run=rejected"),
    get("/api/status?run=synthetic-demo"), get("/api/status?run=..%2Fsecret"), get("/api/status?run=nope"),
    get("/api/status?run=sidecar-list"), get("/api/status?run="), get("/api/status?run=alpha&run=older"),
    get("/api/status?run=older;x=1"), get("/api/status?run=old%65r"), get("/api/status?run=old%2Ber"),
    get("/api/image?run=alpha&path=frames%2Fobservation-00000002.png"),
    get("/api/image?run=alpha&path=failed-recognition/observation-00000001.png"),
    get("/api/image?run=alpha&path=.%2Fframes%2F%2Fobservation-00000001.png%2F"),
    get("/api/image?run=alpha&path=..%2Fsecret.png"), get("/api/image?run=alpha&path=report.json"),
    get("/api/image?run=alpha&path=frames%5Cobservation-00000001.png"),
    get("/api/image?run=alpha&path=%2Fframes%2Fobservation-00000001.png"),
    get("/api/image?run=alpha&path=frames%2Fnotes.txt"), get("/api/image?path=frames%2Fobservation-00000001.png"),
    get("/api/image?run=alpha&path=frames%2Fobservation-00000009.png"),
    get("/api/sidecar?run=alpha&path=failed-recognition%2Fobservation-00000001.json"),
    get("/api/sidecar?run=alpha&path=frames%2Fobservation-00000001.json"), get("/api/sidecar?run=x"),
    get("/api/startup"), get("/api/manual-actions"), get("/api/control-mode"),
    get("/api/mining-resources"), get("/api/auto-repair"), get("/api/ammo-restock"),
    get("/api/live-frame"), get("/api/live-frame?x=1"), get("/api/live-image"),
    get("/api/live-image?identity=" + "a" * 32 + "&version=12"),
    get("/api/live-image?identity=" + "A" * 32 + "&version=12"),
    get("/api/live-image?identity=" + "a" * 32 + "&version=0"),
    get("/api/live-image?identity=" + "a" * 32 + "&version=1&x=2"),
    get("/api/game-state"), get("/api/game-state?"), get("/api/game-state?x=1"), get("/api/today"),
    get("/api/features"), get("/api/npc-farm?x"), get("/api/observation"),
    get("/api/observation/schema"), get("/api/observation?x=1"), get("/api/dock"), get("/api/dock?x=1"),
    get("/api/dock?x"),
    get("/api/runs", host=None), get("/api/runs", host="localhost:{port}"),
    get("/api/runs", headers=["Host: 127.0.0.1:{port}"]),
    get("/api/runs", headers=["X-Forwarded-Host: box.tail1234.ts.net"]),
    get("/api/runs", headers=["Tailscale-User-Login: someone@example.com"]),
    get("/api/runs", headers=["Sec-Fetch-Site: cross-site"]),
    get("/", headers=["Sec-Fetch-Site: cross-site", "Sec-Fetch-Mode: navigate", "Sec-Fetch-Dest: document"]),
    get("/api/runs", headers=["Sec-Fetch-Site: same-origin"]),
    "PUT /api/runs HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",
    "HEAD /api/runs HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",
    post("/api/nope", {"mode": "manual"}), post("/api/control-mode", {"mode": "manual"}, origin=None),
    post("/api/control-mode", {"mode": "manual"}, origin="http://bad.example"),
    post("/api/control-mode", {"mode": "manual"}, headers=["Origin: http://127.0.0.1:{port}"]),
    post("/api/control-mode", {"mode": "manual"}, headers=["Sec-Fetch-Site: cross-site"]),
    post("/api/control-mode", {"mode": "manual"}, ctype="application/json; charset=utf-8"),
    post("/api/control-mode", {"mode": "manual"}, ctype=None),
    post("/api/control-mode", {"mode": "manual"}, length="omit"),
    post("/api/control-mode", {"mode": "manual"}, length=""),
    post("/api/control-mode", {"mode": "manual"}, length=" +18 "),
    post("/api/control-mode", {"mode": "manual"}, length="1_8"),
    post("/api/control-mode", "", length=0), post("/api/control-mode", "{", length=None),
    post("/api/control-mode", "x" * 1025), post("/api/control-mode", " " * 1000 + '{"mode": "manual"}'),
    post("/api/control-mode", '﻿{"mode": "manual"}'.encode("utf-8").decode("latin-1")),
    post("/api/control-mode", '{"mode": "manual"}'.encode("utf-16").decode("latin-1")),
    post("/api/control-mode", '{"mode": "manual"}'.encode("utf-16-le").decode("latin-1")),
    post("/api/control-mode", '{"mode": "manual"}'.encode("utf-32").decode("latin-1")),
    post("/api/control-mode", '{"mode": "manual"} x'), post("/api/control-mode", "\xff\xfe"),
    post("/api/control-mode", '{"mode": "manual", "mode": "autopilot"}'),
    post("/api/control-mode", {"mode": "autopilot"}), post("/api/control-mode", {"mode": "other"}),
    post("/api/control-mode", ["manual"]), post("/api/control-mode", {"mode": "manual"}),
    get("/api/control-mode"),
    post("/api/manual-actions", {"action": "mine", "routine": "scan_selected"}),
    post("/api/manual-actions", {"action": "start", "routine": "unlisted"}),
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected", "request": []}),
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected"}),
    post("/api/manual-actions", {"action": "stop", "routine": "scan_selected"}),
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected", "pad": "x" * 3900}),
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected", "pad": "x" * 4100}),
    post("/api/startup", {"action": "retry_connection"}), post("/api/startup", {"action": "stop_everything"}),
    post("/api/startup", {"action": "set_focus_handover", "enabled": True}),
    post("/api/startup", {"action": "set_focus_handover", "enabled": "true"}),
    post("/api/startup", {"action": "fit_game_window"}), post("/api/startup", {"action": "stop_movement"}),
    post("/api/startup", {"action": "close_map"}), post("/api/startup", {"action": "enable"}),
    post("/api/startup", "[]"),
    post("/api/features", {"feature": "mining", "enabled": True}),
    post("/api/features", {"feature": "mining", "enabled": 1}),
    post("/api/features", {"feature": "fights", "enabled": True}),
    post("/api/npc-farm", {"action": "pause"}), post("/api/npc-farm", {"action": "reset", "x": 1}),
    post("/api/npc-farm", {"action": "jump"}), post("/api/npc-farm", "7"),
    post("/api/npc-farm", {"action": "start", "scenario": "nope"}),
    post("/api/mining-resources", {"resources": ["Water", "Tylium"]}), get("/api/mining-resources"),
    post("/api/mining-resources", {"resources": []}), post("/api/mining-resources", {"resources": ["Gold"]}),
    post("/api/mining-resources", {"resources": ["Water"], "x": 1}),
    post("/api/auto-repair", {"enabled": False}), get("/api/auto-repair"),
    post("/api/auto-repair", {"enabled": 0}), post("/api/ammo-restock", {"enabled": False}),
    get("/api/ammo-restock"), post("/api/ammo-restock", {"enabled": "no"}),
    get("/api/manual-actions"),
    post("/api/dock", {"action": "claim_hotkey", "sequence": 1}),
    post("/api/dock", {"action": "claim_hotkey", "sequence": True}),
    [ACTIVITY, post("/api/activity", {"activity": 3})],
    [ACTIVITY, post("/api/activity", {"activity": "a", "sector": "b"})],
    [ACTIVITY, post("/api/activity", {"ship": "x"})], [ACTIVITY, post("/api/activity", [])],
    [ACTIVITY, get("/api/activity")], [ACTIVITY, post("/api/activity", {"activity": "no_such_activity"})],
    [ACTIVITY, post("/api/activity", {"sector": "Nowhere"})],
    "GET /api/runs HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: keep-alive\r\n\r\n",
]
config("unattached", {}, {}, unattached)

attached_script = {
    "actions_snapshot": {"return": SNAPSHOT_IDLE},
    "start_action": {"return": STARTED, "echo": True},
    "stop_action": {"return": {"accepted": False, "reason": "not_yours"}, "echo": True},
    "stop_everything": {"return": {"accepted": True, "reason": "stopping"}, "echo": True},
    "close_map": {"return": {"accepted": True, "reason": "map_closed"}},
    "stop_movement": {"return": {"accepted": False, "reason": "already_stopped", "state": "kept"}},
    "live_frame_snapshot": {"return": {"available": True, "identity": "a" * 32, "version": 3}},
    "live_frame_image": {"data": "\x89PNG\r\n\x1a\nframe\x00\xff", "mime": "image/png"},
    "game_state_snapshot": {"return": {"ship": {"hull": 5}, "observation": {"healthy": True},
                                       "source": "fake", "extra": 1}},
    "startup_snapshot": {"return": {"protocol": "bsgo-manual-assist-launcher-v1", "phase": "connected",
                                    "reason": None, "game": {"connection_id": "g"},
                                    "focus_handover": {"enabled": False}}},
    "retry_connection": {"return": {"accepted": True, "reason": "checked"}},
    "set_focus_handover": {"return": {"accepted": True, "reason": "focus_preference_updated"}, "echo": True},
    "fit_game_window": {"return": {"accepted": True, "reason": "fitted"}},
    "today_snapshot": {"return": {"day": "2026-11-29", "npc": {"kills": 9}, "name": "été"}},
    "features_snapshot": {"return": {"mining": True}},
    "set_feature": {"return": {"accepted": True, "reason": "saved"}, "echo": True},
    "snapshot": {"return": {"actual_mode": "manual", "requested_mode": "manual", "pending": False,
                            "reason": None, "app_control_enabled": "yes"}},
    "request": {"return": {"accepted": False, "reason": "pending_ack", "state": {"x": 1}}, "echo": True},
    "dock_snapshot": {"return": {"hotkeys": {"sequence": 0}, "window": None}},
    "claim_hotkey": {"return": {"accepted": True, "reason": "claimed"}, "echo": True},
}
ALL_ROLES = {"actions": True, "startup": True, "mode": True, "dock": True, "observations": True}
attached = [
    get("/api/startup"), get("/api/manual-actions"), get("/api/control-mode"), get("/api/live-frame"),
    get("/api/live-image?identity=" + "a" * 32 + "&version=12"), get("/api/game-state"),
    get("/api/today"), get("/api/features"), get("/api/dock"), get("/api/observation"),
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected", "request": {"b": 1}}),
    post("/api/manual-actions", {"action": "start", "routine": "auto_mine", "request": {"a": 1}}),
    post("/api/manual-actions", {"action": "start", "routine": "auto_mine",
                                 "request": {"resources": ["Titanium", "Water"], "z": 2}}),
    post("/api/manual-actions", {"action": "start", "routine": "auto_mine", "request": {"resources": ["Gold"]}}),
    post("/api/manual-actions", {"action": "start", "routine": "approach_current_target"}),
    post("/api/manual-actions", {"action": "start", "routine": "scan_field"}),
    {"set": {"actions_snapshot": {"return": {**SNAPSHOT_IDLE, "routines": {
        **SNAPSHOT_IDLE["routines"], "npc_fight": "weird"}}}}},
    post("/api/manual-actions", {"action": "start", "routine": "npc_fight"}),
    {"set": {"actions_snapshot": {"return": SNAPSHOT_IDLE}}},
    post("/api/manual-actions", {"action": "stop", "routine": "scan_selected", "source": "panel switch"}),
    post("/api/startup", {"action": "retry_connection"}),
    post("/api/startup", {"action": "stop_everything", "source": "p" * 50}),
    post("/api/startup", {"action": "stop_everything", "source": ""}),
    post("/api/startup", {"action": "stop_everything", "source": 5}),
    post("/api/startup", {"action": "set_focus_handover", "enabled": False}),
    post("/api/startup", {"action": "fit_game_window"}), post("/api/startup", {"action": "stop_movement"}),
    post("/api/startup", {"action": "close_map"}),
    post("/api/features", {"feature": "mining", "enabled": False}),
    post("/api/control-mode", {"mode": "autopilot"}),
    post("/api/dock", {"action": "claim_hotkey", "sequence": 4}),
    post("/api/dock", {"action": "claim_hotkey", "sequence": 4.0}),
    post("/api/dock", {"action": "claim", "sequence": 4}),
    {"set": {"start_action": {"return": {"accepted": False, "reason": "waiting"}, "echo": True},
             "actions_snapshot": {"return": {**SNAPSHOT_IDLE, "pending": True}}}},
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected"}),
    {"set": {"start_action": {"return": ["not", "a", "dict"]},
             "actions_snapshot": {"return": {**SNAPSHOT_IDLE, "pending": 0}}}},
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected"}),
    {"set": {"actions_snapshot": {"return": {**SNAPSHOT_IDLE, "ownership": {"owner": "scan_selected"},
                                             "routines": {"scan_selected": {"active": True}}}}}},
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected"}),
    post("/api/manual-actions", {"action": "stop", "routine": "scan_selected", "source": ["x"]}),
    post("/api/manual-actions", {"action": "stop", "routine": "auto_mine"}),
    {"set": {"actions_snapshot": {"return": {**SNAPSHOT_IDLE, "ownership": {"owner": "none"},
                                             "routines": {"auto_mine": {"active": True, "kind": "toggle"},
                                                          "scan_selected": {"ready": True, "available": True}}}}}},
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected"}),
    post("/api/manual-actions", {"action": "stop", "routine": "auto_mine"}),
    {"set": {"actions_snapshot": {"return": {**SNAPSHOT_IDLE, "ownership": "busy"}}}},
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected"}),
    {"set": {"actions_snapshot": {"return": {**SNAPSHOT_IDLE, "routines": ["x"]}}}},
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected"}),
    {"set": {"set_feature": {"return": {"accepted": False, "reason": "refused", "state": {"pending": 1}}}}},
    post("/api/features", {"feature": "mining", "enabled": True}),
    {"set": {"set_feature": {"return": {"accepted": False, "reason": "refused"}}}},
    post("/api/features", {"feature": "mining", "enabled": True}),
    {"set": {"set_feature": {"return": {"accepted": 1, "reason": "truthy"}}}},
    post("/api/features", {"feature": "mining", "enabled": True}),
]
config("attached", ALL_ROLES, attached_script, attached)


def raising(kind):
    return {"raise": kind}


raising_script = {name: raising(kind) for name, kind in (
    ("actions_snapshot", "RuntimeError"), ("start_action", "KeyError"), ("stop_action", "TypeError"),
    ("stop_everything", "OSError"), ("close_map", "ValueError"), ("stop_movement", "IndexError"),
    ("live_frame_snapshot", "ZeroDivisionError"), ("game_state_snapshot", "KeyError"),
    ("startup_snapshot", "PermissionError"), ("retry_connection", "TimeoutError"),
    ("set_focus_handover", "AttributeError"), ("fit_game_window", "LookupError"),
    ("snapshot", "ConnectionError"), ("request", "NotImplementedError"),
    ("set_feature", "ArithmeticError"))}
raising_script["live_frame_image"] = {"raise": "LiveImageError", "code": 409, "reason": "frame_replaced"}
raising_script["dock_snapshot"] = {"return": {"ok": True}}
raising_steps = [
    get("/api/startup"), get("/api/manual-actions"), get("/api/control-mode"), get("/api/live-frame"),
    get("/api/live-image?identity=" + "b" * 32 + "&version=7"), get("/api/game-state"), get("/api/observation"),
    get("/api/dock"),
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected"}),
    post("/api/startup", {"action": "retry_connection"}), post("/api/startup", {"action": "stop_everything"}),
    post("/api/startup", {"action": "set_focus_handover", "enabled": True}),
    post("/api/startup", {"action": "fit_game_window"}), post("/api/startup", {"action": "stop_movement"}),
    post("/api/startup", {"action": "close_map"}), post("/api/control-mode", {"mode": "manual"}),
    post("/api/features", {"feature": "mining", "enabled": True}),
    post("/api/dock", {"action": "claim_hotkey", "sequence": 1}),
    {"set": {"live_frame_image": {"raise": "MemoryError"},
             "game_state_snapshot": {"return": {"ship": 1}},
             "actions_snapshot": {"return": SNAPSHOT_IDLE}, "startup_snapshot": {"return": ["x"]},
             "snapshot": {"return": {"actual_mode": "manual"}}}},
    get("/api/live-image?identity=" + "b" * 32 + "&version=7"), get("/api/observation"), get("/api/startup"),
    get("/api/manual-actions"), get("/api/control-mode"),
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected"}),
    post("/api/manual-actions", {"action": "stop", "routine": "scan_selected"}),
]
config("raising", ALL_ROLES, raising_script, raising_steps)

pinned_script = {"actions_snapshot": {"return": SNAPSHOT_IDLE},
                 "start_action": {"return": STARTED}, "stop_action": {"return": STARTED},
                 "stop_everything": {"return": {"accepted": True, "reason": "already_idle"}, "echo": True},
                 "focus_handover_snapshot": {"return": {"enabled": True, "available": True}},
                 "set_focus_handover": {"return": {"accepted": True, "reason": "focus_preference_updated"},
                                        "echo": True}}
config("pinned", {"actions": True}, pinned_script, [
    get("/api/startup"), post("/api/startup", {"action": "retry_connection"}),
    post("/api/startup", {"action": "set_focus_handover", "enabled": True}),
    post("/api/startup", {"action": "stop_everything"}), get("/api/control-mode"), get("/api/game-state"),
    get("/api/live-frame"), get("/api/live-image?identity=" + "a" * 32 + "&version=1"), get("/api/today"),
    post("/api/startup", {"action": "fit_game_window"}),
    {"set": {"set_focus_handover": {"return": {"accepted": True}}}},
    {"drop": ["focus_handover_snapshot", "set_focus_handover"]},
    get("/api/startup"), post("/api/startup", {"action": "set_focus_handover", "enabled": False}),
])

TAILNET = ["https://box.tail1234.ts.net", "someone@example.com"]
TS = ["X-Forwarded-Host: box.tail1234.ts.net", "X-Forwarded-Proto: https", "Tailscale-User-Login: someone@example.com"]
TS_ORIGIN = "https://box.tail1234.ts.net"
config("tailnet", {"dock": True}, {"dock_snapshot": {"return": {"ok": True}},
                                    "claim_hotkey": {"return": {"accepted": True}}}, [
    get("/", headers=TS), get("/dashboard", headers=TS), get("/dock", headers=TS), get("/api/dock", headers=TS),
    get("/api/dock?x=1", headers=TS), get("/api/runs", headers=TS), get("/api/runs", headers=TS, host="box.tail1234.ts.net"),
    get("/api/runs", headers=TS, host="box.tail1234.ts.net:443"), get("/api/runs", headers=TS[:2]),
    get("/api/runs", headers=TS[:2] + ["Tailscale-User-Login: other@example.com"]),
    get("/api/runs", headers=["X-Forwarded-Host: box.tail1234.ts.net", "X-Forwarded-Proto: http", TS[2]]),
    get("/api/runs", headers=TS + ["X-Forwarded-Proto: https"]),
    get("/", headers=TS + ["Sec-Fetch-Site: cross-site", "Sec-Fetch-Mode: navigate", "Sec-Fetch-Dest: document"]),
    get("/dashboard", headers=TS + ["Sec-Fetch-Site: cross-site", "Sec-Fetch-Mode: navigate",
                                    "Sec-Fetch-Dest: document"]),
    get("/api/runs", headers=TS + ["Sec-Fetch-Site: cross-site", "Sec-Fetch-Mode: navigate",
                                   "Sec-Fetch-Dest: document"]),
    get("/", headers=TS + ["Sec-Fetch-Site: cross-site", "Sec-Fetch-Mode: cors", "Sec-Fetch-Dest: document"]),
    get("/api/dock"), get("/"),
    post("/api/auto-repair", {"enabled": True}, headers=TS, origin=TS_ORIGIN),
    post("/api/auto-repair", {"enabled": True}, headers=TS),
    post("/api/dock", {"action": "claim_hotkey", "sequence": 1}, headers=TS, origin=TS_ORIGIN),
    post("/api/dock", {"action": "claim_hotkey", "sequence": 1}),
    post("/api/nope", {}, headers=TS, origin=TS_ORIGIN),
], tailnet=TAILNET)

config("controller-mode", {"mode": True}, {
    "snapshot": {"return": {"actual_mode": "autopilot", "pending": True, "reason": "handover"}},
    "request": {"return": {"accepted": True}}}, [
    get("/api/control-mode"), get("/api/manual-actions"), get("/api/observation"),
    post("/api/manual-actions", {"action": "start", "routine": "scan_selected"}),
    post("/api/control-mode", {"mode": "manual"}),
    {"set": {"snapshot": {"return": ["x"]}}},
    get("/api/control-mode"), get("/api/manual-actions"),
    {"set": {"snapshot": {"return": {"actual_mode": "manual"}}, "request": {"return": "nope"}}},
    get("/api/control-mode"), post("/api/control-mode", {"mode": "autopilot"}),
])


def raw(port, text):
    with socket.create_connection(("127.0.0.1", port)) as s:
        s.sendall(text.replace("{port}", str(port)).encode("latin-1"))
        s.shutdown(socket.SHUT_WR)
        chunks = []
        while True:
            data = s.recv(65536)
            if not data:
                break
            chunks.append(data)
    return b"".join(chunks)


def replace_value(text, key):
    """Replace every `"key": <number|string|null>` value with a placeholder."""
    pattern = re.compile(r'"%s": (-?[0-9][0-9.eE+-]*|"(?:[^"\\]|\\.)*"|null)' % re.escape(key))
    return pattern.sub(lambda m: f'"{key}": "<{key}>"' if m.group(1) != "null" else m.group(0), text)


def normalise(response, root):
    head, _, body = response.partition(b"\r\n\r\n")
    lines = [line for line in head.decode("latin-1").split("\r\n")
             if not line.startswith(("Server: ", "Date: "))]
    text = body.decode("latin-1")
    if any(line.startswith("Content-Type: application/json") for line in lines):
        text = body.decode("utf-8")
        for spelling in {json.dumps(str(root))[1:-1], json.dumps(str(root), ensure_ascii=False)[1:-1]}:
            text = text.replace(spelling, "<ROOT>")
        for key in VOLATILE:
            text = replace_value(text, key)
        data = text.encode("utf-8")
    else:
        data = body
    lines = [f"Content-Length: {len(data)}" if line.startswith("Content-Length: ") else line for line in lines]
    if len(data) > BODY_LIMIT:
        body_out = {"sha256": hashlib.sha256(data).hexdigest(), "length": len(data)}
    else:
        body_out = data.decode("latin-1")
    return {"head": "\r\n".join(lines), "body": body_out}


def make(name, spec, root):
    roles, script = spec["roles"], materialise(spec["script"], root)
    adapter = fake(script)
    kwargs = {}
    for role, argument in (("actions", "action_adapter"), ("startup", "startup_adapter"),
                           ("mode", "mode_controller"), ("dock", "dock_adapter"),
                           ("observations", "observation_adapter")):
        if roles.get(role):
            kwargs[argument] = adapter
    if spec["tailnet"]:
        kwargs["tailnet"] = observer_ui.TailnetAccess(*spec["tailnet"])
    return observer_ui.make_server(root, 0, **kwargs), adapter


def run_config(name, spec, base):
    root = base / name
    root.mkdir()
    build(root, TREE)
    root = root.resolve()
    server, adapter = make(name, spec, root)
    Thread(target=server.serve_forever, daemon=True).start()
    rows = []
    try:
        for step in spec["steps"]:
            if isinstance(step, dict):
                if "set" in step:
                    for key, value in materialise(step["set"], root).items():
                        assert hasattr(adapter, key), key
                        adapter.script[key] = value
                else:
                    for key in step["drop"]:
                        delattr(type(adapter), key)
                rows.append(None)
                continue
            needs, request = (step[0], step[1]) if isinstance(step, list) else (None, step)
            rows.append(normalise(raw(server.server_port, request), root))
    finally:
        server.shutdown()
        server.server_close()
    return rows


def materialise(value, root):
    """Fake snapshots name the alpha run by its real path."""
    return json.loads(json.dumps(value).replace("<RUN alpha>", json.dumps(str(root / "alpha"))[1:-1]))


TREE = tree()


def main():
    results = {}
    with tempfile.TemporaryDirectory() as first, tempfile.TemporaryDirectory() as second:
        for name, spec in CONFIGS.items():
            runs = []
            for base in (Path(first), Path(second)):
                runs.append(run_config(name, spec, base))
            if runs[0] != runs[1]:
                for step, a, b in zip(spec["steps"], *runs):
                    if a != b:
                        print("unstable:", name, repr(step)[:120], "\n ", a, "\n ", b)
                raise SystemExit("responses differ between two runs: extend VOLATILE")
            results[name] = runs[0]
    cases = {}
    for name, spec in CONFIGS.items():
        steps = []
        for step, response in zip(spec["steps"], results[name]):
            if isinstance(step, dict):
                steps.append(step)
            elif isinstance(step, list):
                steps.append({"needs": step[0], "request": step[1], "response": response})
            else:
                steps.append({"request": step, "response": response})
        cases[name] = {"roles": spec["roles"], "script": spec["script"], "tailnet": spec["tailnet"],
                       "steps": steps}
    golden = {"volatile": list(VOLATILE), "body_limit": BODY_LIMIT, "tree": TREE, "configs": cases}
    OUT.write_text(json.dumps(golden, indent=1, ensure_ascii=False), encoding="utf-8")
    print(OUT, sum(len(c["steps"]) for c in cases.values()), "steps,", OUT.stat().st_size, "bytes")


if __name__ == "__main__":
    main()
