"""Bounded diagnostic run package. Disk and image writes stay off control workers."""
from collections import deque
from datetime import datetime, timezone
import hashlib
import json
import math
from pathlib import Path
import shutil
import subprocess
from threading import Condition, Event, Thread, Lock
import time

from .artifacts import plain
from .execution_status import ExecutionStatus
from .state import freeze
from .trace import TraceJournal


# Derived selected-scan display fields: unknown is their normal state whenever
# no world label/scan texture is visible (for example a distant rock), not a
# rejected read. Archiving them saved every frame, about 1 GB per 5 minutes live.
DISPLAY_ONLY_FIELDS = frozenset({"selected_marker_scan_state", "selected_scan_resource"})
# Fields that do not apply at this client size: no read was attempted. Live, every frame of
# a 4K scan pass was archived as failed for hud_layout's "measured_hud_scale".
NOT_APPLICABLE = frozenset({"measured_hud_scale", "native_client_size_required"})


def recognition_failures(snapshot):
    """Actual rejected image reads, excluding declared unimplemented fields."""
    reasons = {name: field.reason or "invalid_image_read"
               for name, field in snapshot.fields.items() if not field.valid
               and name not in DISPLAY_ONLY_FIELDS and field.reason not in NOT_APPLICABLE
               and not (field.reason or "").startswith("mining_recognizer_not_validated:")}
    # An explicitly absent asteroid panel is a valid classification, not a
    # failed attempt to recognize its identity/portrait/HP.
    selected = snapshot.fields.get("asteroid_selected")
    if selected and selected.valid and selected.value is False:
        reasons = {name: reason for name, reason in reasons.items()
                   if reason != "asteroid_title_not_verified"}
    if not snapshot.healthy:
        reasons["observation"] = snapshot.reason or "unhealthy_image_observation"
    return reasons


def _write_json(path, payload):
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(plain(payload), indent=2, allow_nan=False), encoding="utf-8")
    # A Windows reader can briefly deny replacement while its file handle is
    # open. Retry on the writer/sampler only; capture and control never call it.
    for attempt in range(5):
        try:
            temporary.replace(path)
            break
        except PermissionError:
            if attempt == 4:
                raise
            time.sleep(.01)


def _finite_observation_value(value):
    """Malformed numeric reads stay unknown and cannot break status cleanup."""
    value = plain(value)
    if isinstance(value, float) and not math.isfinite(value):
        return None, False
    if isinstance(value, dict):
        rows = {key: _finite_observation_value(item) for key, item in value.items()}
        return {key: row[0] for key, row in rows.items()}, all(row[1] for row in rows.values())
    if isinstance(value, list):
        rows = [_finite_observation_value(item) for item in value]
        return [row[0] for row in rows], all(row[1] for row in rows)
    return value, True


def _terminal_result_summary(result):
    """Keep the terminal journal event bounded; report.json holds full result."""
    if not isinstance(result, dict):
        return {"available": result is not None}
    names = ("state", "reason", "mining_ready", "final_stop_observed",
             "cancel_requested", "brake_reason", "scan_effect_verified",
             "selection_effect_verified", "firing_effect_verified")
    summary = {}
    for name in names:
        value = result.get(name)
        if type(value) in (str, int, float, bool) or value is None:
            summary[name] = value[:512] if isinstance(value, str) else value
    rejection = result.get("first_rejection")
    if isinstance(rejection, dict):
        compact = {}
        for name in ("observation_sequence", "acquisition_sequence",
                     "snapshot_healthy"):
            value = rejection.get(name)
            if type(value) in (int, bool) or value is None:
                compact[name] = value
        for name in ("read_error", "image_reference", "sidecar_reference",
                     "snapshot_reason"):
            value = rejection.get(name)
            if isinstance(value, str) or value is None:
                compact[name] = value[:256] if isinstance(value, str) else None
        fields = rejection.get("fields")
        if isinstance(fields, dict):
            compact["fields"] = {}
            for name, field in list(fields.items())[:8]:
                if not isinstance(name, str) or not isinstance(field, dict):
                    continue
                compact["fields"][name[:48]] = {
                    key: field[key] for key in ("present", "valid", "fresh")
                    if type(field.get(key)) is bool}
                reason = field.get("reason")
                if isinstance(reason, str) or reason is None:
                    compact["fields"][name[:48]]["reason"] = (
                        reason[:160] if isinstance(reason, str) else None)
        summary["first_rejection"] = compact
    return summary


def source_manifest():
    package = Path(__file__).resolve().parent
    sources = {"bsgo_offline/" + path.name: hashlib.sha256(path.read_bytes()).hexdigest()
               for path in sorted(package.glob("*.py"))}
    telemetry_calibration = package / "ship-telemetry-calibration.json"
    sources["bsgo_offline/ship-telemetry-calibration.json"] = hashlib.sha256(
        telemetry_calibration.read_bytes()).hexdigest()
    reader = package.parents[1] / "hud-reader" / "hud_reader.py"
    sources["hud-reader/hud_reader.py"] = hashlib.sha256(reader.read_bytes()).hexdigest()
    for name in ("templates.json", "restart-calibration.json", "largehud-calibration.json", "large_hud_reader.py"):
        calibration = reader.parent / name
        sources["hud-reader/" + name] = hashlib.sha256(calibration.read_bytes()).hexdigest()
    try:
        revision = subprocess.run(["git", "rev-parse", "HEAD"], cwd=package,
            capture_output=True, text=True, timeout=2, check=True).stdout.strip()
    except (OSError, subprocess.SubprocessError):
        revision = "unknown"
    return {"code_revision": revision, "source_sha256": sources,
            "source_identity": "startup file hashes; revision alone may omit working edits"}


class DiagnosticRun:
    """Owns a journal, bounded frame writer and independent live status sampler.

    Native frames contain immutable RGB bytes; enqueueing one neither encodes an
    image nor touches disk. Saved replay paths are copied asynchronously and are
    labeled as source copies rather than native acquisition bytes. Budget skips,
    backpressure and writer errors are distinct and visible. Use a new directory.
    """
    def __init__(self, directory, *, mode, configuration, frame_capacity=3,
                 max_frames=64, max_failed_frames=32, max_frame_bytes=32*1024*1024,
                 status_interval=.5, report_filename="report.json"):
        for name, value in (("frame_capacity", frame_capacity),
                            ("max_frame_bytes", max_frame_bytes)):
            if type(value) is not int or value < 1:
                raise ValueError(name)
        for name, value in (("max_frames", max_frames), ("max_failed_frames", max_failed_frames)):
            if value is not None and (type(value) is not int or value < 1):
                raise ValueError(name)
        if type(status_interval) not in (int, float) or not 0 < status_interval <= 60:
            raise ValueError("status_interval")
        if report_filename not in ("report.json", "diagnostics-report.json"):
            raise ValueError("report_filename")
        self.report_filename = report_filename
        self.directory = Path(directory).resolve()
        self.directory.mkdir(parents=True, exist_ok=True)
        if any(self.directory.iterdir()):
            raise ValueError("diagnostic_directory_must_be_empty")
        self.manifest = {"schema_version": 1, "mode": mode,
            "synthetic": mode.startswith("synthetic_") or configuration.get("synthetic") is True,
            "started_utc": datetime.now(timezone.utc).isoformat(),
            "configuration": plain(freeze(configuration)), **source_manifest(),
            "retention": {"frame_queue_capacity": frame_capacity, "max_frames": max_frames,
                          "failed_recognition_frames": max_failed_frames, "failed_recognition_format": "raw pixels and JSON sidecar",
                          "max_frame_bytes": max_frame_bytes, "status_interval_real_seconds": status_interval},
            "time_domains": {"observations": "component control clock", "worker_durations": "real monotonic",
                             "utc": "wall clock"},
            "lifecycle": "started; report.json confirms finalized shutdown"}
        _write_json(self.directory / "manifest.json", self.manifest)
        self.journal = TraceJournal(self.directory / "trace")
        self.frame_capacity, self.max_frames, self.max_frame_bytes = frame_capacity, max_frames, max_frame_bytes
        # A run that fails to read every frame once wrote all of them: 158 sessions filled 879 GB.
        self.max_failed_frames = max_failed_frames
        self._condition, self._status_lock = Condition(), Lock()
        self._queue = deque()
        self._closing = self._finished = False
        self._accepted = self._written = self._dropped = self._skipped = self._unavailable = 0
        self._routine_accepted = 0
        self._failed_observed = self._failed_accepted = self._failed_written = self._failed_dropped = 0
        self._failed_skipped = 0
        self._frame_error = None
        self._status_errors = 0
        self._status_error = None
        self._journal_dropped = 0
        self._event_cursor = 0
        self._store = self._worker = self._coordinator = self._backend = None
        self._dispatcher = None
        self._last_retained_frame = None
        self._control_status = None
        self.execution = ExecutionStatus()
        self._capabilities = None
        self._status_interval = status_interval
        self._sampler_stop = Event()
        self._sampler = None
        self._writer = Thread(target=self._write_frames, name="bsgo-frame-writer", daemon=True)
        self._writer.start()

    def submit(self, event):
        try:
            accepted = self.journal.submit(plain(event))
        except Exception:
            accepted = False
        if not accepted:
            with self._condition:
                self._journal_dropped += 1
        return accepted

    def attach(self, *, worker, store, coordinator, backend, capabilities=None):
        if self._sampler is not None or self._closing:
            raise RuntimeError("diagnostics_already_attached_or_closed")
        self._worker, self._store, self._coordinator, self._backend = worker, store, coordinator, backend
        self._capabilities = capabilities
        self._sampler = Thread(target=self._sample_status, name="bsgo-status-sampler", daemon=True)
        self._sampler.start()

    def frame_stats(self):
        with self._condition:
            return {"accepted": self._accepted, "written": self._written, "pending": len(self._queue),
                "unwritten": self._accepted - self._written, "dropped": self._dropped,
                "budget_skipped": self._skipped, "pixels_unavailable": self._unavailable,
                "queue_capacity": self.frame_capacity, "max_frames": self.max_frames,
                "error": self._frame_error, "writer_running": self._writer.is_alive(),
                "failed_recognition": {"observed": self._failed_observed,
                    "accepted": self._failed_accepted, "written": self._failed_written,
                    "missing": self._failed_observed - self._failed_written - self._failed_skipped,
                    "dropped": self._failed_dropped, "budget_skipped": self._failed_skipped,
                    "count_budget": self.max_failed_frames,
                    "complete": self._finished and self._failed_observed == self._failed_written + self._failed_skipped
                        and not self._frame_error},
                # A routine frame past `max_frames` is skipped by choice, not lost: it does not
                # make the run incomplete (live, scan passes kept 640 frames each to stay complete).
                "write_complete": self._finished and self._accepted == self._written
                    and not self._dropped and not self._frame_error}

    def attach_dispatcher(self, dispatcher):
        """Expose insertion records to the sampler, without altering delivery."""
        self._dispatcher = dispatcher

    def update_execution(self, **values):
        self.execution.update(**values)

    def set_control_status(self, values):
        """Publish a caller's explicit control contract; never attach a controller."""
        copied = plain(freeze(values))
        with self._condition:
            self._control_status = copied

    def _observation_status(self, snapshot, now):
        if snapshot is None:
            return None
        maximum_age = self.manifest["configuration"].get("maximum_image_age", 2.)
        evidence = snapshot.fields.get("ocr_evidence")
        evidence = evidence.value if evidence and evidence.valid else {}
        fields = {}
        for name, field in snapshot.fields.items():
            age = now - field.observed_at
            value, finite = _finite_observation_value(field.value)
            confidence = evidence.get("target_hp_confidence" if name == "target_max_hp"
                else name + "_confidence") if evidence else None
            if type(confidence) not in (int, float) or not math.isfinite(confidence):
                confidence = None
            fields[name] = {"value": value if finite else None, "valid": field.valid and finite,
                "reason": field.reason or (None if finite else "nonfinite_observation_value"),
                "source_valid": field.valid, "observed_at": field.observed_at,
                "age_seconds": age, "fresh": 0 <= age < maximum_age,
                "observed_in_current_image": field.observed_at == snapshot.acquired_at,
                "confidence": confidence}
        return {"sequence": snapshot.sequence,
            "acquisition_sequence": snapshot.acquisition_sequence,
            "acquired_at": snapshot.acquired_at, "published_at": snapshot.published_at,
            "age_seconds": now - snapshot.acquired_at, "context": plain(snapshot.context),
            "healthy": snapshot.healthy, "reason": snapshot.reason,
            "maximum_image_age_seconds": maximum_age, "fields": fields}

    def _retain_frame(self, snapshot, sample):
        failures = recognition_failures(snapshot)
        reference = {"observation_sequence": snapshot.sequence,
                     "acquisition_sequence": snapshot.acquisition_sequence, "context": plain(snapshot.context),
                     "recognition_failures": failures}
        with self._condition:
            self._failed_observed += bool(failures)
        native = isinstance(getattr(sample, "rgb", None), bytes)
        path = getattr(sample, "path", None)
        if not native and path is None:
            with self._condition:
                self._unavailable += 1
            return {**reference, "state": "unavailable", "reason": "source_has_no_pixels"}
        folder = "failed-recognition" if failures else "frames"
        relative = f"{folder}/observation-{snapshot.sequence:08d}." + ("png" if native else "source")
        with self._condition:
            if self._closing or self._frame_error or len(self._queue) >= self.frame_capacity:
                self._dropped += 1
                state, reason = "dropped", "frame_writer_unavailable_or_queue_full"
            elif (not failures and self.max_frames is not None
                  and self._routine_accepted >= self.max_frames):
                self._skipped += 1
                state, reason = "skipped", "frame_retention_budget"
            elif (failures and self.max_failed_frames is not None
                  and self._failed_accepted >= self.max_failed_frames):
                self._failed_skipped += 1
                return {**reference, "state": "skipped", "reason": "failed_frame_retention_budget"}
            elif native and len(sample.rgb) > self.max_frame_bytes:
                self._dropped += 1
                state, reason = "dropped", "frame_byte_limit"
            else:
                self._accepted += 1
                self._failed_accepted += bool(failures)
                self._routine_accepted += not failures
                reference.update(path=relative, provenance="native_rgb" if native else "saved_source_copy")
                self._queue.append((reference, sample, native, snapshot))
                self._condition.notify()
                return {**reference, "state": "queued"}
            if failures:
                self._failed_dropped += 1
        return {**reference, "state": state, "reason": reason}

    def observation(self, snapshot, events, sample, timings):
        frame = self._retain_frame(snapshot, sample)
        if self._store is not None:
            view = self._store.read(self._event_cursor)
            events = view.events.events
            self._event_cursor = view.events.next_cursor
        return self.submit({"event": "observation", "snapshot": snapshot,
                            "observed_events": events, "frame": frame,
                            "durations_real_seconds": timings})

    def _write_frames(self):
        try:
            (self.directory / "frames").mkdir()
            (self.directory / "failed-recognition").mkdir()
            while True:
                with self._condition:
                    self._condition.wait_for(lambda: self._queue or self._closing)
                    if not self._queue:
                        break
                    reference, sample, native, snapshot = self._queue.popleft()
                target = self.directory / reference["path"]
                if native:
                    sample.to_image().save(target, format="PNG")
                else:
                    # Reject huge files on the writer, never on the capture worker.
                    if Path(sample.path).stat().st_size > self.max_frame_bytes:
                        raise ValueError("saved_frame_byte_limit")
                    shutil.copyfile(sample.path, target)
                digest = hashlib.sha256(target.read_bytes()).hexdigest()
                retained = {"event": "frame_retained", **reference, "sha256": digest}
                if reference["recognition_failures"]:
                    sidecar = target.with_suffix(".json")
                    _write_json(sidecar, {"run_id": self.journal.run_id,
                        "saved_utc": datetime.now(timezone.utc).isoformat(),
                        **retained, "snapshot": plain(snapshot),
                        "source_sha256": self.manifest["source_sha256"]})
                    retained["sidecar"] = str(sidecar.relative_to(self.directory))
                with self._condition:
                    self._written += 1
                    self._failed_written += bool(reference["recognition_failures"])
                    self._last_retained_frame = {**retained, "state": "written"}
                self.submit(retained)
        except Exception as error:
            with self._condition:
                self._frame_error = f"{type(error).__name__}: {error}"
            self.submit({"event": "frame_writer_failure", "reason": self._frame_error})
        finally:
            with self._condition:
                self._finished = True

    def read_status(self):
        snapshot = self._store.latest() if self._store else None
        requests = self._backend.records() if self._backend else ()
        delivery_error = None
        try:
            deliveries = self._dispatcher.deliveries() if self._dispatcher else ()
        except Exception as exc:
            deliveries = ()
            delivery_error = f"{type(exc).__name__}: {exc}"
        with self._condition:
            retained = self._last_retained_frame
            control = self._control_status
        return plain({"run_id": self.journal.run_id, "mode": self.manifest["mode"],
            "sampled_utc": datetime.now(timezone.utc).isoformat(),
            "sampled_monotonic": time.monotonic(),
            "execution": self.execution.read(intent=requests[-1] if requests else None,
                                             delivery=deliveries[-1] if deliveries else None),
            "observation": self._observation_status(snapshot, time.monotonic()),
            "last_retained_frame": retained,
            "control": control,
            "runtime": self._coordinator.read_status() if self._coordinator else None,
            "preflight": self._coordinator.read_preflight(self._capabilities) if self._coordinator else None,
            "worker": self._worker.metrics() if self._worker else None,
            "latest_observation_sequence": snapshot.sequence if snapshot else None,
            "input_pending": self._backend.pending_requests if self._backend else 0,
            "input_history": self._backend.history_stats() if self._backend else None,
            "input_delivery_read_error": delivery_error,
            "actions": self._coordinator.executor.telemetry_stats() if self._coordinator else None,
            "frames": self.frame_stats(), "trace": self.journal.stats(),
            "diagnostic_journal_dropped": self._journal_dropped,
            "status_write_errors": self._status_errors, "status_write_error": self._status_error})

    def _publish_status(self):
        with self._status_lock:
            status = self.read_status()
            _write_json(self.directory / "status.json", status)
            return status

    def _sample_status(self):
        while not self._sampler_stop.is_set():
            try:
                self._publish_status()
            except Exception as error:
                self._status_errors += 1
                self._status_error = f"{type(error).__name__}: {error}"
            self._sampler_stop.wait(self._status_interval)

    def close(self, *, shutdown, result=None, error=None, timeout=2):
        """Caller stops its runtime components first; incomplete joins stay visible."""
        self._sampler_stop.set()
        if self._sampler:
            self._sampler.join(timeout)
        sampler_stopped = not self._sampler or not self._sampler.is_alive()
        with self._condition:
            self._closing = True
            self._condition.notify()
        self._writer.join(timeout)
        shutdown = {**shutdown, "status_sampler": sampler_stopped,
                    "frame_writer": not self._writer.is_alive()}
        self.submit({"event": "run_shutdown", "run_id": self.journal.run_id,
                     "shutdown": shutdown, "result_summary": _terminal_result_summary(result),
                     "full_result": {"file": self.report_filename,
                                     "json_pointer": "/result"},
                     "error": str(error)[:512] if error is not None else None})
        shutdown["trace_writer"] = self.journal.close(timeout)
        status = self.read_status()
        telemetry_complete = (all(shutdown.values()) and status["trace"]["write_complete"]
            and status["frames"]["write_complete"] and not self._journal_dropped
            and not self._status_errors
            and not (status["worker"] or {}).get("diagnostic_dropped", 0)
            and not (status["actions"] or {}).get("journal_dropped", 0)
            and not status["input_delivery_read_error"]
            and not (status["input_history"] or {}).get("logging_gaps", 0))
        result_data = result if isinstance(result, dict) else {}
        reason = error or result_data.get("first_blocker") or result_data.get("reason")
        if result_data.get("cancel_requested"):
            phase = "canceled"
        elif (error or not telemetry_complete or result_data.get("state") == "blocked"
              or result_data.get("capture_published") is False
              or result_data.get("dispatcher_error")):
            phase = "blocked"
            reason = reason if error or result_data.get("state") == "blocked" else "incomplete_diagnostic_evidence"
            if telemetry_complete and result_data.get("capture_published") is False and not error:
                reason = "capture_not_verified"
        else:
            phase = "completed"
        warnings = [result_data["warning"]] if result_data.get("warning") else []
        if result_data.get("firing_state_after_probe"):
            warnings.append("firing_state_after_probe: " + result_data["firing_state_after_probe"])
        self.update_execution(phase=phase, reason=reason, terminal=True,
            blocker=reason if phase in ("blocked", "canceled") else None,
            warnings=warnings)
        status["execution"] = self.execution.read(
            intent=status["execution"]["last_input_intent"],
            delivery=status["execution"]["last_input_delivery"])
        report = {**status, "result": plain(result), "error": error, "shutdown": shutdown,
                  "complete_diagnostics": telemetry_complete,
                  "input_requests": plain(self._backend.records()) if self._backend else [],
                  "lifecycle": "finalized", "ended_utc": datetime.now(timezone.utc).isoformat()}
        _write_json(self.directory / self.report_filename, report)
        _write_json(self.directory / "status.json", report)
        return report
