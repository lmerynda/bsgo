"""Manual mission ownership with one asynchronous, temporary input lease."""
from collections import deque
from collections.abc import Mapping
from datetime import datetime, timezone
import hashlib
import json
import math
from pathlib import Path
from threading import Event, Lock, Thread
import time
from uuid import uuid4

from . import event_log
from .artifacts import plain
from .selected_scan_toggle import SelectedScanToggle, ScanToggleDecision


ROUTINES = {"scan_nearby_unscanned": ("toggle", "selection_and_scanner"),
            "auto_scan_selected": ("toggle", "scanner"),
            "scan_selected": ("once", "scanner"),
            "approach_current_target": ("once", "navigation"),
            # Experimental: squad-target/G loop gated on the target card; see npc_fight.py.
            "npc_fight": ("toggle", "targeting_and_weapons"),
            # Scan this view, move a little, repeat; see field_scan.py.
            "scan_field": ("toggle", "selection_scanner_and_navigation"),
            # Mine scanned asteroids of the chosen resources; see mining.py.
            "auto_mine": ("toggle", "selection_navigation_and_weapons"),
            # Rocket two parked-beside platforms, then small drones; see spectris_farm.py.
            "spectris_farm": ("toggle", "targeting_and_weapons"),
            # Beacon jump in the own sector, dock, command another ship, undock; see ship_change.py.
            "ship_change": ("toggle", "navigation_and_station"),
            # Galaxy-map jumps to a named sector, hop by hop; see travel.py.
            "travel": ("toggle", "navigation"),
            # A scripted look at a screen: clicks and keys, a frame after each; see ui_probe.py.
            "ui_probe": ("toggle", "station"),
            # Docked gear changes in the Item Shop (install / uninstall by drag); see gear.py.
            "gear_change": ("toggle", "station")}
# Scanning and mining run while the hull regenerates; below half they stop.
HULL_FLOOR = .5


def hull_ok(current, maximum):
    return 0 < current <= maximum and current >= HULL_FLOOR * maximum


# Routines armed with no scene token: they read their own images; pause, ownership and focus still gate them.
TOKENLESS = ("npc_fight", "spectris_farm", "ship_change", "travel", "auto_mine", "ui_probe", "gear_change")
# Routines armed by a still-scene token rather than a selected target.
VISIBLE_SCANS = ("scan_nearby_unscanned", "scan_field")
# Repeatable loops that may start again after a Windows interruption (a half-done gear change,
# ship change or jump may not: it restarts from a state it did not expect).
RESUMABLE = ("auto_mine", "npc_fight", "spectris_farm")
RESUME_LIMIT, RESUME_WINDOW = 3, 30 * 60
NAVIGATION_ROUTINES =("approach_current_target", "scan_field", "auto_mine")
MINING_RESOURCES = ("Tylium", "Water", "Titanium")
FARM_TARGETS = ("Platforms", "Drones")
TARGET_FIELDS = ("speed", "distance", "asteroid_selected", "target_identity",
                 "target_portrait", "target_max_hp", "hull_current", "hull_max")


def scan_scene_reading(snapshot, now, *, allow_selected=False):
    """Read a fresh stopped, full-hull scene; target verification is separate."""
    if snapshot is None or not snapshot.healthy or not 0 <= now - snapshot.acquired_at < 2:
        return None
    selected = snapshot.fields.get("asteroid_selected")
    if (not selected or not selected.valid or selected.observed_at != snapshot.acquired_at
            or (selected.value is not False and not (allow_selected and selected.value is True))):
        return None
    from .stationary_scan import stationary_scan_values
    scanner = stationary_scan_values(snapshot, now) or {}
    values = {}
    for name in ("speed", "hull_current", "hull_max"):
        field = snapshot.fields.get(name)
        if field and field.valid and field.observed_at == snapshot.acquired_at:
            values[name] = field.value
        elif name in scanner:
            values[name] = scanner[name]
        else:
            return None
    if (any(type(value) not in (int, float) or not math.isfinite(value) for value in values.values())
            or values["speed"] != 0 or values["hull_current"] <= 0
            or not hull_ok(values["hull_current"], values["hull_max"])):
        return None
    return {**values, "context": plain(snapshot.context), "sequence": snapshot.sequence,
            "acquired_at": snapshot.acquired_at, "scan_scope": "stopped_scene"}


def target_reading(snapshot, now, *, require_stopped=True, require_hull=True, for_scan=False):
    if snapshot is None:
        return None, "no_current_image"
    if not snapshot.healthy or not 0 <= now - snapshot.acquired_at < 2:
        return None, "unhealthy_or_stale_current_image"
    values = {}
    scanner_only = False
    from .stationary_scan import stationary_scan_values
    scanner = stationary_scan_values(snapshot, now) if for_scan else None
    for name in TARGET_FIELDS:
        field = snapshot.fields.get(name)
        if (field is None or not field.valid or field.observed_at != snapshot.acquired_at
                or not 0 <= now - field.observed_at < 2):
            if scanner is not None and name in scanner:
                values[name] = scanner[name]
                scanner_only = True
                continue
            if name == "speed" and not require_stopped:
                values[name] = None  # flying: speed is not needed, and blinks out at times
                continue
            return None, "invalid_or_stale_" + name
        values[name] = field.value
    if (require_stopped or values["speed"] is not None) and (
            type(values["speed"]) not in (int, float) or not math.isfinite(values["speed"])
            or values["speed"] < 0 or require_stopped and values["speed"] != 0):
        return None, "stationary_ship_required"
    if (values["asteroid_selected"] is not True or not isinstance(values["target_identity"], str)
            or not values["target_identity"] or not isinstance(values["target_portrait"], tuple)
            or len(values["target_portrait"]) != 144
            or any(type(value) is not int or not 0 <= value <= 7 for value in values["target_portrait"])):
        return None, "fresh_selected_asteroid_required"
    for name in ("distance", "target_max_hp", "hull_current", "hull_max"):
        if type(values[name]) not in (int, float) or not math.isfinite(values[name]) or values[name] <= 0:
            return None, "invalid_" + name
    if values["hull_current"] > values["hull_max"]:
        return None, "invalid_hull_current"
    if require_hull and not hull_ok(values["hull_current"], values["hull_max"]):
        return None, "hull_below_half"
    track = snapshot.fields.get("selection_track_id")
    if track and (not track.valid or track.observed_at != snapshot.acquired_at
                  or type(track.value) is not int or track.value < 1):
        return None, "local_selection_continuity_unverified"
    for name in ("view_revision", "selection_revision"):
        revision = snapshot.fields.get(name)
        if revision and (not revision.valid or revision.observed_at != snapshot.acquired_at
                or type(revision.value) is not int or revision.value < 0):
            return None, "invalid_or_stale_" + name
    return {**values, **({'scanner_only': True} if scanner_only else {}), "context": plain(snapshot.context), "sequence": snapshot.sequence,
        "acquired_at": snapshot.acquired_at,
        **{name: snapshot.fields[name].value if snapshot.fields.get(name)
            and snapshot.fields[name].valid and snapshot.fields[name].observed_at == snapshot.acquired_at
            else None for name in ("view_revision", "selection_revision", "selection_track_id")}}, None


def request_stop(cancel, text):
    """Write a run's stop request once: the first stopper's text is the run's cause (a later
    "dashboard closing" does not hide the user's own stop, nor the reverse)."""
    try:
        with open(cancel, "x", encoding="utf-8") as out:
            out.write(text)
    except FileExistsError:
        pass


def same_target(first, current):
    return bool(first and current and first["context"] == current["context"]
        and first["target_identity"] == current["target_identity"]
        and first["target_max_hp"] == current["target_max_hp"]
        and all(first.get(name) == current.get(name) for name in
                ("view_revision", "selection_revision", "selection_track_id"))
        and sum(abs(a-b) for a, b in zip(first["target_portrait"], current["target_portrait"])) / 144 <= .75)


class ManualAssistController:
    """Never queues a second input job or promotes Manual to Autopilot.

    The injected runner owns guarded subflows. The controller owns cancellation,
    fresh human assessment tokens and the input lease until cleanup is evidenced.
    Nearby automatic discovery remains explicitly unsupported.
    """
    def __init__(self, directory, *, snapshot_provider, runner=None,
                 activation_ready=None, pause_file=None, paused=False,
                 clock=time.monotonic, arming_seconds=15., wheel_point=None,
                 focus_handover=None, selection_track_provider=None, action_output_root=None,
                 focus_handover_capability=None, wheel_point_description=None):
        if type(arming_seconds) not in (int, float) or not 0 < arming_seconds <= 15:
            raise ValueError("arming_seconds")
        self.directory = Path(directory).resolve()
        self.directory.mkdir(parents=True, exist_ok=True)
        self.action_output_root = Path(action_output_root).resolve() if action_output_root else self.directory
        self.action_output_root.mkdir(parents=True, exist_ok=True)
        self.snapshot_provider, self.runner = snapshot_provider, runner
        self.activation_ready = activation_ready or (lambda: None)
        self.pause_file = Path(pause_file).resolve() if pause_file is not None else None
        self.paused, self.clock, self.arming_seconds = paused, clock, arming_seconds
        self.focus_handover = focus_handover
        self.focus_handover_capability = focus_handover_capability or focus_handover
        self.wheel_point_description = wheel_point_description
        self.selection_track_provider = selection_track_provider
        # Called on its own thread with each run_ended detail (escalate.py hands failures to Claude Code).
        self.on_run_end = None
        # Restarts after a Windows interruption: routine -> start clocks, and pending ones the user can stop.
        self._resumed, self._resuming = {}, {}
        # The F11 toggle is the scan aid while the player flies (flying_scan).
        self._toggle = SelectedScanToggle(require_stopped=False)
        self._toggle_stop = Event()
        self._toggle_thread = None
        self._toggle_progress = None
        self._toggle_focus = None
        self._last_status_path = None
        self.wheel_point = tuple(wheel_point) if wheel_point is not None else None
        self._lock = Lock()
        self._job = None
        self._last = {}
        self._tokens = deque(maxlen=32)
        self._closed = False
        self._requested_mode = "manual"
        self._last_ack = None
        self._pause_nonce = uuid4().hex
        self._pause_revision = 0
        self._acknowledged_pause = None

    def _pause_marker(self):
        if self.pause_file is None:
            return None, None
        try:
            stat = self.pause_file.stat()
            if stat.st_size > 4096:
                return None, "pause_marker_exceeds_bounded_read"
            contents = self.pause_file.read_bytes()
            after = self.pause_file.stat()
            def metadata(row):
                return (row.st_ino,row.st_size,row.st_mtime_ns,row.st_ctime_ns)
            if metadata(stat) != metadata(after):
                return None, "pause_marker_changed_during_read"
            return (*metadata(after),hashlib.sha256(contents).hexdigest()), None
        except FileNotFoundError:
            return None, None
        except OSError:
            return None, "pause_channel_unavailable"

    def _pause_reason(self):
        if self.paused:
            return "session_paused"
        marker, error = self._pause_marker()
        if error:
            return error
        if marker is not None and marker != self._acknowledged_pause:
            return "mining_pause_marker_changed" if self._acknowledged_pause else "mining_pause_marker_present"
        return None

    def action_control_snapshot(self):
        marker, error = self._pause_marker()
        with self._lock:
            closed, paused, revision = self._closed,self.paused,self._pause_revision
            acknowledgment = self._acknowledged_pause
            owned_fault = bool(self._job and self._job["state"] == "faulted")
        reason = error
        if marker is not None and marker != acknowledgment:
            reason = reason or ("mining_pause_marker_changed" if acknowledgment else "mining_pause_marker_present")
        if paused:
            reason = "session_paused"
        if owned_fault:
            reason = "cleanup_unresolved"
        if closed:
            reason = "controller_closed"
        fingerprint = hashlib.sha256(json.dumps(marker).encode()).hexdigest() if marker else None
        token = None if closed or error else hashlib.sha256(
            (self._pause_nonce+str(revision)+json.dumps(marker)).encode()).hexdigest()
        return {"enabled": reason is None,"paused": reason is not None,"pause_reason": reason,
            "global_pause_present": marker is not None if not error else None,
            "pause_fingerprint": fingerprint,"global_pause_acknowledged": bool(marker and marker == acknowledgment),
            "acknowledgment_token": token,"acknowledgment_required": reason is not None,
            "resume_starts_routine": False,"legacy_pause_file_preserved": True}

    def resume_actions(self, *, acknowledgment_token=None):
        current = self.action_control_snapshot()
        if acknowledgment_token != current["acknowledgment_token"] or acknowledgment_token is None:
            event_log.emit("controller", "enable_refused", reason="current_pause_acknowledgment_token_required",
                           pause_reason=current["pause_reason"])
            return {"accepted":False,"reason":"current_pause_acknowledgment_token_required","state":current}
        marker, error = self._pause_marker()
        with self._lock:
            expected = hashlib.sha256((self._pause_nonce+str(self._pause_revision)+json.dumps(marker)).encode()).hexdigest()
            reason = error or ("controller_closed" if self._closed else None)
            if self._job is not None:
                reason = reason or "action_cleanup_or_ownership_in_progress"
            if self._toggle.enabled or self._toggle_thread and self._toggle_thread.is_alive():
                reason = reason or "stop_selected_scan_toggle_before_resume"
            if expected != acknowledgment_token:
                reason = reason or "pause_marker_changed_refresh_acknowledgment"
            if reason is None:
                self._acknowledged_pause = marker
                self.paused = False
                self._pause_revision += 1
        event_log.emit("controller", "actions_enabled" if reason is None else "enable_refused",
                       reason=reason, pause_reason=current["pause_reason"])
        return {"accepted":reason is None,"reason":reason or "manual_actions_enabled",
                "state":self.action_control_snapshot()}

    def pause_actions(self, source="pause"):
        """The user's pause (F8, the panel, `wingman pause`); `source` says which."""
        with self._lock:
            if self._job:
                # Before the pause watch sees the pause: the run's cause is who paused, not "paused".
                try:
                    request_stop(self._job["cancel"], event_log.USER_STOP + source)
                except OSError:
                    pass
            self.paused = True
            self._pause_revision += 1
            self._tokens.clear()
            self._toggle.stop()
            self._toggle_stop.set()
            owner = self._job["name"] if self._job else None
        event_log.emit("controller", "actions_paused", owner=owner, source=source)
        if owner:
            self.stop_action(owner,focus_requested=False,source=source)
        return {"accepted":True,"reason":"manual_actions_paused","state":self.action_control_snapshot()}

    def focus_handover_snapshot(self):
        return {"enabled":self.focus_handover is not None,"available":self.focus_handover_capability is not None,
                "reason":None if self.focus_handover_capability else "focus_handover_not_attached"}

    def set_focus_handover(self, enabled):
        with self._lock:
            reason = "invalid_focus_handover_setting" if type(enabled) is not bool else None
            if self._closed or self._job is not None or self._toggle.enabled:
                reason = reason or "stop_current_routine_before_changing_focus_handover"
            if enabled and self.focus_handover_capability is None:
                reason = reason or "focus_handover_not_attached"
            if reason is None:
                self.focus_handover = self.focus_handover_capability if enabled else None
        return {"accepted":reason is None,"reason":reason or "focus_handover_setting_updated",
                "state":self.focus_handover_snapshot()}

    def _scaled_hud(self):
        """True when the newest image is read at a measured HUD factor, not the native boxes."""
        try:
            snapshot = self.snapshot_provider()
        except Exception:
            return False
        field = snapshot.fields.get("hud_scale") if snapshot is not None else None
        value = field.value if field is not None and field.valid else None
        return isinstance(value, Mapping) and value.get("status") != "native"

    def _current(self, *, for_scan=False, for_visible=False):
        try:
            snapshot = self.snapshot_provider()
        except Exception as exc:
            return None, None, f"snapshot_provider_failure: {type(exc).__name__}: {exc}", None
        now = self.clock()
        reading, reason = target_reading(snapshot, now, for_scan=for_scan)
        token_reading = (scan_scene_reading(snapshot, now, allow_selected=True) if for_visible else
            reading or (scan_scene_reading(snapshot, now) if for_scan else None))
        observation = None
        token = None
        if snapshot is not None:
            fields = {name: {"value": plain(field.value) if field.valid
                    and not (type(field.value) is float and not math.isfinite(field.value)) else None,
                "valid": field.valid, "reason": field.reason, "observed_at": field.observed_at,
                "fresh": 0 <= now - field.observed_at < 2}
                for name, field in snapshot.fields.items()
                if name in TARGET_FIELDS or name in ("hud_scale", "target_current_hp", "ship_telemetry", "stationary_scan_evidence", "selected_scan_result", "selected_marker_scan_state", "selection_track_id", "selected_scan_resource")}
            observation = {"sequence": snapshot.sequence, "acquired_at": snapshot.acquired_at,
                "age_seconds": now - snapshot.acquired_at, "healthy": snapshot.healthy,
                "window_id": snapshot.window_id, "frame_size": list(snapshot.frame_size), "fields": fields,
                **{name: fields.get(name, {}).get("value") for name in ("target_identity", "distance", "speed")}}
            evidence = snapshot.fields.get("ocr_evidence")
            if evidence and evidence.valid and isinstance(evidence.value, Mapping):
                calibration = evidence.value.get("startup_calibration")
                if isinstance(calibration, Mapping):
                    observation["layout_calibration"] = plain(calibration)
        if token_reading:
            scene = token_reading.get("scan_scope") == "stopped_scene"
            # The portrait raster varies between captures of one unchanged
            # target, so it is compared with same_target's tolerance at start
            # rather than hashed exactly into the scene key.
            names = ("context", "hull_max", "scan_scope") if scene else ("context", "target_identity", "target_max_hp",
                "hull_max", "view_revision", "selection_revision", "selection_track_id")
            stable = {name: token_reading[name] for name in names}
            key = hashlib.sha256(json.dumps(stable, sort_keys=True).encode()).hexdigest()
            token_id = hashlib.sha256((key + str(snapshot.sequence) + str(snapshot.acquired_at)).encode()).hexdigest()
            token = {"token": token_id, "context_key": key, "observation_sequence": snapshot.sequence,
                "acquired_at": snapshot.acquired_at, "expires_at": snapshot.acquired_at + self.arming_seconds,
                "window_id": snapshot.window_id, "target_identity": token_reading.get("target_identity"),
                "scan_scope": "stopped_scene" if scene else "selected_target",
                "wheel_point": self.wheel_point,
                "flight_point_description":self.wheel_point_description,
                "flight_point_assessed":False,
                "view_assurance": "image_view_revision" if stable.get("view_revision") is not None
                    else "supervisor_assessment_only"}
            with self._lock:
                if not any(row["token"]["token"] == token_id for row in self._tokens):
                    self._tokens.append({"token": token, "reading": token_reading})
        return observation, reading, reason, token

    def actions_snapshot(self):
        observation, reading, reason, token = self._current(for_scan=True)
        visible_token = self._current(for_scan=True, for_visible=True)[3] if getattr(self.runner, 'supports_visible_scan', False) else None
        scan_reading, scan_reason = reading, reason
        if reading and reading.get('scanner_only'):
            reason = 'calibrated_navigation_evidence_required'
        pause = self._pause_reason()
        with self._lock:
            job = dict(self._job) if self._job else None
            last = dict(self._last)
            closed = self._closed
            toggle_enabled = self._toggle.enabled
            toggle_draining = bool(self._toggle_thread and self._toggle_thread.is_alive() and not toggle_enabled)
            toggle_progress = self._toggle_progress
            toggle_status = self._toggle.status()
            toggle_status["native_input_owned"] = bool(job and job["name"] == "auto_scan_selected"
                and job["input_acknowledged"])
            toggle_status["observation_worker_running"] = bool(self._toggle_thread and self._toggle_thread.is_alive())
            toggle_focus = self._toggle_focus
            resuming = set(self._resuming)
            status_path = job.get("status_path") if job and job.get("status_path") else self._last_status_path
        owner = job["name"] if job else None
        state = job["state"] if job else "idle"
        control = bool(job and job["input_acknowledged"])
        status = None
        if status_path:
            try:
                path = Path(status_path)
                if path.stat().st_size <= 8 * 1024 * 1024:
                    status = json.loads(path.read_text(encoding="utf-8"))
            except (OSError, ValueError):
                pass
        execution = (status or {}).get("execution") or {}
        routines = {}
        for name, (kind, scope) in ROUTINES.items():
            blocked = pause or ("controller_closed" if closed else None)
            if self.runner is None:
                blocked = blocked or "controller_not_attached"
            if owner is not None:
                blocked = blocked or ("input_owner_conflict" if owner != name else
                    "cleanup_unresolved" if state == "faulted" else
                    "cleanup_in_progress" if state == "stopping" else "already_active")
            if toggle_enabled and name != "auto_scan_selected":
                blocked = blocked or "stop_selected_scan_toggle_before_other_action"
            if toggle_draining:
                blocked = blocked or "selected_scan_toggle_stopping"
            if name in TOKENLESS:
                blocked = blocked or (None if getattr(self.runner, "supports_" + name, False)
                                      else name + "_not_available")
                waiting = None
                active = owner == name
            elif name in VISIBLE_SCANS:
                capable = getattr(self.runner, "supports_visible_scan", False)
                try:
                    scene = scan_scene_reading(self.snapshot_provider(), self.clock(), allow_selected=True)
                except Exception:
                    scene = None
                blocked = blocked or (None if capable else "nearby_target_discovery_not_available")
                blocked = blocked or (None if scene and visible_token else "fresh_stopped_scene_required")
                waiting = None
                active = owner == name
            elif name == "auto_scan_selected":
                blocked = blocked or ("selected_scan_continuity_provider_not_attached"
                    if self.selection_track_provider is None else None)
                # Enable on a stopped image; once ON the toggle waits during
                # human flight without ever requesting braking or thrust.
                blocked = blocked or (None if token and token.get("scan_scope") == "stopped_scene" else scan_reason)
                if token is None:
                    blocked = blocked or "fresh_selected_image_context_required"
                active = toggle_enabled or toggle_draining or owner == name
                waiting = toggle_progress.reason if active and toggle_progress else None
            else:
                blocked = blocked or (scan_reason if name == "scan_selected" else reason)
                if name == "scan_selected" and scan_reading and scan_reading["distance"] > 4000:
                    blocked = blocked or "selected_target_outside_scanner_range"
                waiting = None
                active = owner == name
            if name in resuming:
                # Bringing the game forward to start again: still on, and the user's stop reaches it.
                active, waiting = True, "resuming"
            item = last.get(name, {})
            routines[name] = {"kind": kind, "input_scope": scope,
                "available": self.runner is not None and (name not in VISIBLE_SCANS or getattr(self.runner, "supports_visible_scan", False))
                    and (name not in TOKENLESS or getattr(self.runner, "supports_" + name, False))
                    and (name != "auto_scan_selected" or self.selection_track_provider is not None), "ready": blocked is None,
                "start_allowed": not pause and not closed and self.runner is not None
                    and owner is None and blocked is None and not toggle_enabled,
                "reason": blocked, "active": active,
                "state": state if owner == name else "waiting" if active else item.get("state", "idle"),
                "phase": execution.get("phase") if owner == name else item.get("phase"),
                "processing": execution.get("processing") if owner == name else None,
                "waiting_for": execution.get("waiting_for") if owner == name else waiting,
                "expected_next_step": execution.get("expected_next_step") if owner == name else
                    "wait for fresh stationary selected target; do not move or retarget the ship" if active else None,
                "result": item.get("result"), "error": item.get("error"),
                "loop": execution.get("loop") if owner == name else None,
                "visible_scan": execution.get("visible_scan") if owner == name else (item.get("result") or {}).get("probe_evidence", {}).get("visible_scan")}
            if name == "auto_scan_selected" and active and owner != name:
                routines[name].update(phase="waiting", processing="observing the human-selected target",
                    state="waiting",waiting_for=waiting,
                    expected_next_step="scan at most once per continuous selected track when stopped; no braking or retargeting")
                if toggle_draining:
                    routines[name].update(state="stopping",phase="cleanup",
                        processing="draining the stopped selected-target observer",
                        waiting_for="the prior observation worker to finish",
                        expected_next_step="release observer lifecycle after its worker drains; no further scan can be reserved")
            if owner == name and state == "arming":
                routines[name].update(phase="awaiting_game_focus", processing="arming the explicitly requested action",
                    waiting_for=job.get("waiting_for", "game window focus and a fresh unchanged target"),
                    expected_next_step="start only after revalidation before the 15-second arming deadline")
            if owner == name and state in ("stopping", "faulted") and job.get("waiting_for"):
                routines[name]["waiting_for"] = job["waiting_for"]
            if owner == name and state == "faulted":
                routines[name].update(phase="faulted", processing="action cleanup remains unresolved",
                    waiting_for="fresh image-verified stop and drained input ownership",
                    expected_next_step="human intervention or explicit recovery is required; new actions remain blocked")
        return {"actual_mode": "manual", "paused": bool(pause), "pause_reason": pause,
            "action_control": self.action_control_snapshot(),
            "focus_handover_enabled": self.focus_handover is not None,
            "app_control_enabled": control, "decisions_enabled": False,
            "routine_decisions_enabled": state == "active", "attached_controller": "manual_assist",
            "ownership": {"owner": owner, "state": state, "run_id": job["id"] if job else None,
                          "input_scope": ROUTINES[owner][1] if owner else None},
            "routines": routines, "current_observation": observation, "assessment_context": token,
            "visible_assessment_context": visible_token,
            "selected_scan_toggle": toggle_status,
            "action_artifacts": {"status": str(status_path), "directory": str(Path(status_path).parent)} if status_path else None,
            "focus_handover": job.get("focus_handover") if job else toggle_focus if toggle_enabled else None,
            **{name: execution.get(name) for name in
               ("last_input_intent", "last_input_delivery", "last_confirmed_effect")}}

    def snapshot(self):
        state = self.actions_snapshot()
        return {"actual_mode": "manual", "requested_mode": self._requested_mode, "pending": False,
            "app_control_enabled": state["app_control_enabled"], "decisions_enabled": False,
            "attached_controller": "manual_assist", "autopilot_available": False,
            "reason": "manual_assist_only", "last_ack": self._last_ack}

    def request(self, mode):
        self._requested_mode = mode
        self._last_ack = {"requested_mode": mode, "accepted": mode == "manual",
            "reason": None if mode == "manual" else "autopilot_not_attached",
            "at_utc": datetime.now(timezone.utc).isoformat()}
        return {"accepted": mode == "manual", "reason": self._last_ack["reason"], "state": self.snapshot()}

    def start_action(self, name, request=None):
        if name not in ROUTINES:
            return {"accepted": False, "reason": "unknown_routine", "state": self.actions_snapshot()}
        request = request or {}
        if not isinstance(request, dict):
            return {"accepted": False, "reason": "invalid_action_request", "state": self.actions_snapshot()}
        if name in TOKENLESS:
            return self._start_tokenless(name, request)
        observation, reading, reason, token = self._current(for_scan=name in ('scan_selected','auto_scan_selected',*VISIBLE_SCANS),
            for_visible=name in VISIBLE_SCANS)
        rejection = self._pause_reason()
        if name == "approach_current_target" and self._scaled_hud():
            # Approach's flight checks have native readers only.
            rejection = rejection or "approach_requires_native_hud_scale"
        with self._lock:
            if self._closed:
                rejection = rejection or "controller_closed"
            if self._job is not None:
                rejection = rejection or "input_owner_conflict"
            if self._toggle.enabled:
                rejection = rejection or "selected_scan_toggle_already_active"
            elif self._toggle_thread and self._toggle_thread.is_alive():
                rejection = rejection or "selected_scan_toggle_stopping"
            if self.runner is None:
                rejection = rejection or "controller_not_attached"
            issued = next((row for row in self._tokens if row["token"]["token"] == request.get("assessment_token")), None)
        if name not in VISIBLE_SCANS or getattr(self.runner, "supports_visible_scan", False):
            scene_watch = name == "auto_scan_selected" and token and token.get("scan_scope") == "stopped_scene"
            if name in VISIBLE_SCANS:
                reading = scan_scene_reading(self.snapshot_provider(), self.clock(), allow_selected=True)
                scene_watch = reading is not None
            rejection = rejection or (None if scene_watch else reason)
            if name == "auto_scan_selected" and self.selection_track_provider is None:
                rejection = rejection or "selected_scan_continuity_provider_not_attached"
            if (issued is None or not token or issued["token"]["context_key"] != token["context_key"]
                    or not 0 <= self.clock() - issued["token"]["acquired_at"] < self.arming_seconds
                    or token.get("scan_scope") == "selected_target" and not (reading and same_target(issued["reading"], reading))):
                rejection = rejection or "fresh_target_assessment_token_required"
            assessment = request.get("supervisor_assessment", {})
            required = ("clear_corridor", "aligned_heading", "safe_stopped_scene", "flight_point") if name == "approach_current_target" else ("safe_stopped_scene",)
            if not isinstance(assessment, dict) or any(assessment.get(key) is not True for key in required):
                rejection = rejection or "fresh_supervisor_assessments_required"
            if name == "scan_selected" and reading and reading["distance"] > 4000:
                rejection = rejection or "selected_target_outside_scanner_range"
        else:
            rejection = rejection or "nearby_target_discovery_not_available"
        if rejection:
            event_log.emit("controller", "start_refused", routine=name, reason=rejection)
            return {"accepted": False, "reason": rejection, "state": self.actions_snapshot()}
        if name == "auto_scan_selected":
            with self._lock:
                if (self._job is not None or self._closed or self._toggle.enabled
                        or self._toggle_thread and self._toggle_thread.is_alive()):
                    busy = True
                else:
                    busy = False
                    self._toggle.start()
                    self._toggle_stop = Event()
                    self._toggle_thread = Thread(target=self._run_toggle,
                        args=(issued["reading"]["context"],dict(assessment),self._toggle_stop),
                        daemon=True,name="manual-selected-scan-toggle")
                    self._toggle_thread.start()
            if busy:
                event_log.emit("controller", "start_refused", routine=name, reason="input_owner_conflict")
                return {"accepted":False,"reason":"input_owner_conflict","state":self.actions_snapshot()}
            event_log.emit("controller", "toggle_on", routine=name)
            return {"accepted":True,"reason":"selected_scan_toggle_enabled","state":self.actions_snapshot()}
        with self._lock:
            # Recheck inside the reservation lock: concurrent API requests have
            # one winner even if each checked readiness before either reserved.
            if (self._job is not None or self._closed or self._toggle.enabled
                    or self._toggle_thread and self._toggle_thread.is_alive()):
                busy = True
            else:
                busy = False
                job_id = "manual-assist-" + uuid4().hex
                cancel = self.directory / (job_id + ".cancel")
                job = {"name": name, "id": job_id, "state": "arming", "cancel": cancel,
                    "stop": Event(), "input_acknowledged": False, "status_path": None,
                    "pin": reading, "assessment": dict(assessment),
                    "deadline": issued["token"]["expires_at"]}
                self._job = job
                job["thread"] = Thread(target=self._run, args=(job,), daemon=True,
                                       name="manual-assist-" + name)
                job["thread"].start()
        if busy:
            event_log.emit("controller", "start_refused", routine=name, reason="input_owner_conflict")
            return {"accepted": False, "reason": "input_owner_conflict", "state": self.actions_snapshot()}
        return {"accepted": True, "reason": "arming", "state": self.actions_snapshot()}

    def _start_tokenless(self, name, request=None):
        """No scene token: the routine reads its own images; pause, ownership and focus still gate it."""
        rejection = self._pause_reason()
        assessment = {}
        if name == "spectris_farm":
            # The player's target toggles, as Auto-mine's resources.
            chosen = (request or {}).get("targets")
            if not isinstance(chosen, list) or not chosen or any(item not in FARM_TARGETS for item in chosen):
                rejection = rejection or "farm_targets_required"
            else:
                assessment = {"targets": list(dict.fromkeys(chosen))}
            # Optional: blue prey hunts Colonial NPCs; max_hp bounds what is fired at; platform_hp
            # is the spot's platform (Bonamist's Medium Interdiction Platform: 4250).
            prey = (request or {}).get("prey", "yellow")
            limits = {key: (request or {}).get(key) for key in ("max_hp", "platform_hp")}
            all_rockets = (request or {}).get("all_rockets", False)
            if prey not in ("yellow", "blue") or type(all_rockets) is not bool or any(
                    value is not None and (type(value) is not int or value < 1) for value in limits.values()):
                rejection = rejection or "farm_options_invalid"
            else:
                assessment.update(prey=prey, **{key: value for key, value in limits.items() if value},
                                  **({"all_rockets": True} if all_rockets else {}))
        if name == "auto_mine":
            # The player's resource toggles. No still-scene token: the run brakes and mends itself.
            chosen = (request or {}).get("resources")
            if not isinstance(chosen, list) or not chosen or any(item not in MINING_RESOURCES for item in chosen):
                rejection = rejection or "mining_resources_required"
            else:
                assessment = {"resources": list(dict.fromkeys(chosen))}
        if name == "ship_change":
            from .ship_change import SHIPS
            chosen = (request or {}).get("ship")
            if (request or {}).get("dock") is True and chosen is None:
                # Dock only, or (undock: true) only undock the ship commanded now.
                assessment = {"ship": None, "undock": (request or {}).get("undock") is True}
            elif chosen not in SHIPS:
                rejection = rejection or "ship_required"
            else:
                assessment = {"ship": chosen, "undock": (request or {}).get("undock", True) is not False}
        if name == "gear_change":
            from .gear import parse_ops
            try:
                parse_ops((request or {}).get("ship"), (request or {}).get("ops"))
                assessment = {"ship": request["ship"], "ops": request["ops"]}
            except ValueError:
                rejection = rejection or "gear_ops_required"
        if name == "ui_probe":
            from .ui_probe import parse_steps
            steps = (request or {}).get("steps")
            try:
                parse_steps(steps)  # checked here, so a bad script is refused before it owns input
                assessment = {"steps": steps}
            except ValueError:
                rejection = rejection or "steps_required"
        if name == "travel":
            from .galaxy_map import SECTORS
            chosen = (request or {}).get("sector")
            if chosen not in SECTORS:
                rejection = rejection or "sector_required"
            else:
                assessment = {"sector": chosen}
        with self._lock:
            if self._closed:
                rejection = rejection or "controller_closed"
            if self.runner is None or not getattr(self.runner, "supports_" + name, False):
                rejection = rejection or name + "_not_available"
            if self._job is not None or self._toggle.enabled or self._toggle_thread and self._toggle_thread.is_alive():
                rejection = rejection or "input_owner_conflict"
            if rejection is None:
                job_id = "manual-assist-" + uuid4().hex
                job = {"name": name, "id": job_id, "state": "arming",
                    "cancel": self.directory / (job_id + ".cancel"), "stop": Event(),
                    "input_acknowledged": False, "status_path": None, "pin": None, "assessment": assessment,
                    "deadline": self.clock() + self.arming_seconds, "request": dict(request or {})}
                self._job = job
                job["thread"] = Thread(target=self._run, args=(job,), daemon=True, name="manual-assist-" + name)
                job["thread"].start()
        if rejection:
            event_log.emit("controller", "start_refused", routine=name, reason=rejection)
            return {"accepted": False, "reason": rejection, "state": self.actions_snapshot()}
        return {"accepted": True, "reason": "arming", "state": self.actions_snapshot()}

    def _run(self, job):
        with event_log.run(job["id"]):
            self._run_job(job)

    def _run_job(self, job):
        result = None
        error = None
        ran = False
        monitor_stop = Event()
        event_log.emit("controller", "run_arming", job["id"], routine=job.get("runner_name", job["name"]),
                       assessment=job["assessment"], owner=job["name"])
        def monitor():
            while not monitor_stop.wait(.05):
                pause = self._pause_reason()
                if pause:
                    if not job["stop"].is_set():
                        event_log.emit("controller", "stop_requested", job["id"], routine=job["name"],
                                       source="pause: " + pause)
                    job["stop"].set()
                    try:
                        request_stop(job["cancel"], event_log.PAUSED + pause)
                    except OSError:
                        pass
        monitor_thread = Thread(target=monitor, daemon=True, name="manual-assist-pause-watch")
        try:
            handed_over = False
            while True:
                if job["stop"].is_set() or self._pause_reason():
                    raise RuntimeError("action_canceled_before_input")
                if job['name'] in TOKENLESS:
                    pass  # no scene token; foreground and pause are still required below
                elif job['name'] in VISIBLE_SCANS:
                    current = scan_scene_reading(self.snapshot_provider(), self.clock(), allow_selected=True)
                    if not current or current['context'] != job['pin']['context']:
                        raise RuntimeError('requested_stopped_scene_changed')
                elif job.get('runner_name') == 'scan_flying':
                    # The player flies: the range changes, the asteroid must not.
                    current, reason = target_reading(self.snapshot_provider(), self.clock(), require_stopped=False,
                                                     require_hull=False, for_scan=True)
                    if reason or not same_target(job["pin"], current) or current["distance"] > 4000:
                        raise RuntimeError(reason or "requested_target_or_context_changed")
                else:
                    _, current, reason, _ = self._current(for_scan=job['name'] in ('scan_selected','auto_scan_selected'))
                    if reason or not same_target(job["pin"], current) or abs(current["distance"] - job["pin"]["distance"]) > 5:
                        raise RuntimeError(reason or "requested_target_or_context_changed")
                if self.clock() >= job["deadline"]:
                    raise RuntimeError("arming_expired_before_input")
                if self.focus_handover is not None and not handed_over and job.get("focus_requested", True):
                    job["focus_handover"] = self.focus_handover("start")
                    handed_over = True
                    # Focus change can coincide with a target/camera change;
                    # validate the next current image before entering a probe.
                    continue
                waiting = self.activation_ready()
                if waiting is None:
                    break
                with self._lock:
                    if job.get("waiting_for") != waiting:
                        event_log.emit("controller", "arming_waits", job["id"], waiting_for=waiting)
                    job["waiting_for"] = waiting
                job["stop"].wait(.05)
            with self._lock:
                job["state"] = "active"
            event_log.emit("controller", "run_active", job["id"], routine=job["name"])
            monitor_thread.start()
            def progress(path):
                with self._lock:
                    job["status_path"] = str(Path(path) / "status.json")
            def acknowledge(record, outcome):
                if outcome in ("injected", "partial"):
                    with self._lock:
                        job["input_acknowledged"] = True
            ran = True
            result = self.runner(job.get("runner_name",job["name"]), output=self.action_output_root / job["id"],
                cancel_file=job["cancel"], expected_target=job["pin"],
                assessment=job["assessment"], on_progress=progress, on_delivery=acknowledge,
                may_deliver=lambda: not job["stop"].is_set() and not self._pause_reason()
                    # A routine armed by a scene token must act on it in time; a tokenless one
                    # reads its own scene and may wait (live: Spectris farm found its first drone
                    # after 20 s and every click was refused).
                    and (job["input_acknowledged"] or job["name"] in TOKENLESS or self.clock() < job["deadline"]))
        except Exception as exc:
            error = f"{type(exc).__name__}: {exc}"
            event_log.error("controller", "run_error", exc, job["id"], routine=job["name"], ran=ran)
        finally:
            monitor_stop.set()
            if monitor_thread.ident is not None:
                monitor_thread.join(.2)
            result = result or {"state": "blocked", "reason": error,
                                "shutdown": {}, "complete_diagnostics": True}
            shutdown = result.get("shutdown", {})
            clean = bool(all(shutdown.values()) and (not ran or
                all(shutdown.get(name) is True for name in ("input_idle", "dispatcher", "recognition", "source"))))
            # An exception after an input acknowledgment cannot certify drain.
            if error and job["input_acknowledged"]:
                clean = False
            # Input all shut down means the run is over, seen stop or not. Live: holding on to it kept
            # the Auto-mine switch on and every other routine and mode locked out, with nothing left
            # to stop. Each start checks for itself that the ship is still.
            if (job["name"] in NAVIGATION_ROUTINES and job["input_acknowledged"]
                    and result.get("final_stop_observed") is not True):
                error = error or "navigation_stop_not_observed"
            with self._lock:
                driver_error = job.get("driver_error")
                if job.get("status_path"):
                    self._last_status_path = job["status_path"]
                canceled = (job["stop"].is_set() or result.get("cancel_requested") is True) and not driver_error
                terminal = "faulted" if not clean else "blocked" if driver_error else "canceled" if canceled else result.get("state", "blocked")
                try:
                    cancel_text = job["cancel"].read_text(encoding="utf-8").strip() or None
                except OSError:
                    cancel_text = None
                # Manual (the user stopped it) or auto (Wingman did, or the run ended itself), with the
                # concrete cause: live, a dashboard whose capture failed stopped a farm as "explicit_stop".
                stop, cause = event_log.classify(cancel_text if canceled else None,
                                                 driver_error or error or result.get("reason"))
                reason = driver_error or (("explicit_stop" if stop == "manual" else cause) if canceled and clean
                                          else result.get("reason"))
                self._last[job["name"]] = {"state": terminal,
                    "phase": terminal if terminal in ("blocked", "canceled", "faulted") else "completed",
                    "result": {"state": terminal, "reason": reason, "stop": stop, "stopped_by": cancel_text,
                               "cause": cause, "probe_evidence": plain(result)}, "error": driver_error or error}
                ended = self._last[job["name"]]
                detail = dict(stop=stop, cause=cause,
                    routine=job["name"], state=terminal, reason=reason, error=ended["error"],
                    stopped_by=cancel_text, routine_state=result.get("state"), routine_reason=result.get("reason"),
                    input_acknowledged=job["input_acknowledged"], clean=clean, shutdown=result.get("shutdown"),
                    ownership="released" if clean else "kept: cleanup unresolved")
                event_log.emit("controller", event_log.RUN_END, job["id"], **detail)
                if clean:
                    if job.get("toggle_request_id"):
                        self._toggle.record_result(job["toggle_request_id"],delivered=job["input_acknowledged"])
                    if self._job is job:
                        self._job = None
                else:
                    job["state"] = "faulted"
            if callable(self.on_run_end):
                Thread(target=self.on_run_end, args=({**plain(detail), "run_id": job["id"],
                       "run_folder": str(Path(job["status_path"]).parent) if job.get("status_path") else None},),
                       daemon=True, name="run-end-hand-over").start()
            if clean and stop == "auto" and job["name"] in RESUMABLE and event_log.interrupted(cause):
                self._resume(job["name"], job.get("request") or {}, cause)

    def _resume(self, name, request, cause):
        """Bring the game forward and start the routine again, at most RESUME_LIMIT times in
        RESUME_WINDOW s each; a stop of the routine meanwhile cancels it."""
        with self._lock:
            now = self.clock()
            starts = [at for at in self._resumed.get(name, []) if now - at < RESUME_WINDOW]
            if len(starts) >= RESUME_LIMIT or self._closed:
                self._resumed[name] = starts
                event_log.emit("controller", "resume_skipped", routine=name, cause=cause,
                               why="limit" if not self._closed else "closed", starts=len(starts))
                return
            self._resumed[name] = starts + [now]
            stop = self._resuming[name] = Event()
        event_log.emit("controller", "resume_planned", routine=name, cause=cause, attempt=len(starts) + 1)
        def run():
            forward = getattr(self.runner, "bring_game_forward", None)
            in_front = forward(stop) if callable(forward) else True
            with self._lock:
                if self._resuming.get(name) is stop:
                    del self._resuming[name]
            if stop.is_set():
                event_log.emit("controller", "resume_skipped", routine=name, cause=cause, why="stopped")
                return
            if not in_front:
                event_log.emit("controller", "resume_skipped", routine=name, cause=cause, why="game_not_in_front")
                return
            reply = self.start_action(name, request)
            event_log.emit("controller", "resumed" if reply["accepted"] else "resume_skipped", routine=name,
                           cause=cause, why=None if reply["accepted"] else reply["reason"])
        Thread(target=run, daemon=True, name="resume-" + name).start()

    def _run_toggle(self, context, assessment, stop_event):
        try:
            self._toggle_loop(context,assessment,stop_event)
        except Exception as exc:
            with self._lock:
                if stop_event.is_set() or stop_event is not self._toggle_stop:
                    return
                self._toggle.stop()
                stop_event.set()
                reason=f"selected_scan_driver_failed: {type(exc).__name__}: {exc}"
                self._toggle_progress=ScanToggleDecision("blocked",reason)
                self._last["auto_scan_selected"]={"state":"blocked","phase":"blocked","error":reason}
                own=bool(self._job and self._job["name"]=="auto_scan_selected")
                if own:
                    self._job["driver_error"] = reason
            if own:
                self.stop_action("auto_scan_selected",focus_requested=False,auto=reason)

    def _toggle_loop(self, context, assessment, stop_event):
        """Intention observation owns no input; each guarded Z takes a lease."""
        if self.focus_handover and not stop_event.is_set() and not self._pause_reason():
            self._toggle_focus = self.focus_handover("start")
        while not stop_event.wait(.1):
            snapshot = self.snapshot_provider()
            track = self.selection_track_provider(snapshot) if snapshot else None
            marker = snapshot.fields.get("selected_marker_scan_state") if snapshot else None
            marker_state = marker.value if marker and marker.valid and marker.observed_at == snapshot.acquired_at else "unknown"
            if marker_state not in ("unknown","unscanned","scanned"):
                marker_state = "unknown"
            with self._lock:
                if (self._closed or not self._toggle.enabled or stop_event.is_set()
                        or stop_event is not self._toggle_stop):
                    break
                pause = self._pause_reason()
                if pause:
                    self._toggle_progress = ScanToggleDecision("wait",pause)
                    continue
                decision = self._toggle.evaluate(snapshot,track,marker_scan_state=marker_state,now=self.clock())
                self._toggle_progress = decision
                if decision.action != "scan":
                    continue
                if pause or self._job is not None or not snapshot or plain(snapshot.context) != context:
                    self._toggle.record_result(decision.request_id,delivered=False)
                    continue
                pin, invalid = target_reading(snapshot,self.clock(),require_stopped=False,
                                              require_hull=False,for_scan=True)
                if invalid:
                    self._toggle.record_result(decision.request_id,delivered=False)
                    continue
                job_id="manual-assist-"+uuid4().hex
                job={"name":"auto_scan_selected","runner_name":"scan_flying","id":job_id,
                    "state":"arming","cancel":self.directory/(job_id+".cancel"),"stop":Event(),
                    "input_acknowledged":False,"status_path":None,"pin":pin,"assessment":assessment,
                    "deadline":snapshot.acquired_at+15.,"focus_requested":False,
                    "toggle_request_id":decision.request_id}
                self._job=job
                job["thread"]=Thread(target=self._run,args=(job,),daemon=True,name="manual-selected-scan-action")
                job["thread"].start()

    def close_map(self):
        close = getattr(self.runner, "close_map", None)
        if not callable(close):
            return {"accepted": False, "reason": "close_map_unavailable"}
        with self._lock:
            if self._closed:
                return {"accepted": False, "reason": "controller_closed"}
            if self._job or self._toggle.enabled or self._toggle_thread and self._toggle_thread.is_alive():
                return {"accepted": False, "reason": "close_map_input_busy"}
            reason = self.activation_ready()
            if reason and self.focus_handover_capability is not None:
                self.focus_handover_capability("close_map")
                reason = self.activation_ready()
            if reason and reason != "fresh_stopped_scene_required":
                return {"accepted": False, "reason": reason}
            self._tokens.clear()
            return close()

    def stop_movement(self):
        brake = getattr(self.runner, "stop_movement", None)
        if not callable(brake):
            return {"accepted": False, "reason": "stop_movement_unavailable"}
        with self._lock:
            if self._closed:
                return {"accepted": False, "reason": "controller_closed"}
            job = self._job
            if job and job["name"] in NAVIGATION_ROUTINES and job["state"] != "faulted":
                navigation = job["name"]
            elif job or self._toggle.enabled or self._toggle_thread and self._toggle_thread.is_alive():
                return {"accepted": False, "reason": "stop_movement_input_busy"}
            else:
                # Braking is an explicit manual action, including while routines are paused.
                reason = self.activation_ready()
                if reason and self.focus_handover_capability is not None:
                    self.focus_handover_capability("stop_movement")
                    reason = self.activation_ready()
                if reason:
                    return {"accepted": False, "reason": reason}
                self._tokens.clear()
                return brake()

        # The navigation routine owns throttle and already brakes on cancellation.
        result = self.stop_action(navigation, source="stop movement")
        return {"accepted": result["accepted"],
                "reason": "stopping_navigation" if result["accepted"] else result["reason"]}

    def stop_action(self, name, *, focus_requested=True, source=None, auto=None):
        """The user's stop (`source`: panel switch, F9, cli, ...), or Wingman's own with its cause (`auto`)."""
        if name not in ROUTINES:
            return {"accepted": False, "reason": "unknown_routine", "state": self.actions_snapshot()}
        with self._lock:
            resuming = self._resuming.pop(name, None)
            if resuming is not None:
                resuming.set()
            if name == "auto_scan_selected":
                self._toggle.stop()
                self._toggle_stop.set()
            job = self._job
            if name in VISIBLE_SCANS and (not job or job["name"] != name):
                job = None
            if job and job["name"] != name:
                rejected = True
            else:
                rejected = False
                if job:
                    if job["state"] != "faulted":
                        job["state"] = "stopping"
                    job["stop"].set()
        text = event_log.AUTO_STOP + auto if auto else event_log.USER_STOP + (source or "unknown")
        event_log.emit("controller", "stop_requested", job["id"] if job else None, routine=name,
                       stop="auto" if auto else "manual", source=text, owner=job["name"] if job else None,
                       accepted=not rejected, state=job["state"] if job else None)
        if rejected:
            return {"accepted": False, "reason": "different_input_owner_active", "state": self.actions_snapshot()}
        if job:
            if focus_requested and self.focus_handover is not None:
                try:
                    job["focus_handover"] = self.focus_handover("cancel")
                except Exception as exc:
                    job["focus_handover"] = {"accepted": False, "reason": str(exc)}
            if self.activation_ready() is not None:
                job["waiting_for"] = "waiting_for_game_focus_and_image_verified_stop"
            try:
                request_stop(job["cancel"], text)
            except OSError as exc:
                return {"accepted": False, "reason": "cancel_file_write_failed: " + str(exc),
                        "state": self.actions_snapshot()}
        draining = name == "auto_scan_selected" and self._toggle_thread and self._toggle_thread.is_alive()
        return {"accepted": True, "reason": "stopping" if job or draining else "already_idle",
                "state": self.actions_snapshot()}

    def close(self, timeout=2., reason=None):
        with self._lock:
            self._closed = True
            self._toggle.stop()
            self._toggle_stop.set()
            job = self._job
        event_log.emit("controller", "controller_closed", job["id"] if job else None, reason=reason,
                       owner=job["name"] if job else None)
        if job:
            self.stop_action(job["name"], focus_requested=False,
                             auto="dashboard closing" + (f": {reason}" if reason else ""))
            job["thread"].join(timeout)
        if self._toggle_thread:
            self._toggle_thread.join(min(timeout,2.))
        return (self.actions_snapshot()["ownership"]["owner"] is None
                and not (self._toggle_thread and self._toggle_thread.is_alive()))
