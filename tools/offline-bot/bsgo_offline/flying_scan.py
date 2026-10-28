"""One Z for the asteroid the player selected, at any speed: the scan aid.

The player flies; this presses Z once while the same selected asteroid is still
in scanner range, then watches the selected marker for the scan colour. It reads
the dashboard's live observations (like Auto-fight), so it owns no capture. A
colour is display evidence only, not proof that this Z caused it.
"""
from pathlib import Path
import time

from .artifacts import plain
from .diagnostics import DiagnosticRun, _write_json
from .input import RecordingInputBackend
from .manual_assist import same_target, target_reading


def run_flying_scan(output, *, dispatcher_factory, configuration, profile, frame_size, cancel_file,
                    observe, expected_target, scope="native", scanner_range=4000,
                    result_seconds=6., delivery_timeout=1.5):
    if scope not in ("native", "synthetic"):
        raise ValueError("scope")
    cancel_path = Path(cancel_file).resolve()
    diagnostic = DiagnosticRun(output, mode=scope + "_flying_scan",
        configuration={**configuration, "scanner_range": scanner_range, "result_seconds": result_seconds,
                       "cancel_file": str(cancel_path)}, frame_capacity=1, max_frames=1)
    backend = RecordingInputBackend(session_id="flying-scan-" + diagnostic.journal.run_id,
        layout_id=profile, width=frame_size[0], height=frame_size[1], journal=diagnostic.journal)
    result = {"state": "blocked", "reason": "not_started", "scan_inputs_sent": 0,
              "scan_state": None, "resource": None, "distance": expected_target.get("distance"),
              "scan_effect_verified": False,
              "unverified": ["scan_effect", "resource_quantity"]}
    shutdown, error, dispatcher = {}, None, None

    def canceled():
        try:
            return cancel_path.exists()
        except OSError:
            return True

    def reading():
        """The selected asteroid now, moving or not, or None."""
        try:
            snapshot = observe()
        except Exception:
            return None, None
        current, reason = target_reading(snapshot, time.monotonic(), require_stopped=False,
                                         require_full_hull=False, for_scan=True)
        return snapshot, None if reason else current

    def still_ours(current):
        return bool(current and same_target(expected_target, current) and current["distance"] <= scanner_range)

    # Z goes down only while this is still the player's asteroid in range; the up always may.
    backend.set_delivery_contract(lambda record: record.key == "Z" and (
        record.kind == "key_up" or not canceled() and still_ours(reading()[1])))

    def field(snapshot, name):
        value = snapshot.fields.get(name)
        return value.value if value and value.valid and value.observed_at == snapshot.acquired_at else None

    try:
        diagnostic.attach(worker=None, store=None, coordinator=None, backend=backend)
        dispatcher = dispatcher_factory(backend, diagnostic.journal)
        diagnostic.attach_dispatcher(dispatcher)
        dispatcher.start()
        if not still_ours(reading()[1]):
            raise RuntimeError("selected_asteroid_changed_or_out_of_range")
        down, up = backend.press_key("Z", reason="flying_scan_selected_asteroid")
        deadline = time.monotonic() + delivery_timeout
        while True:
            done = {row.request_sequence: row for row in dispatcher.deliveries()}
            if dispatcher.error:
                raise RuntimeError(dispatcher.error)
            if down.sequence in done and up.sequence in done:
                if done[down.sequence].outcome != "injected":
                    raise RuntimeError("scan_not_delivered: " + done[down.sequence].outcome)
                scanned_at = done[up.sequence].at
                break
            if time.monotonic() >= deadline:
                raise RuntimeError("scan_delivery_timeout")
            time.sleep(.01)
        result.update(scan_inputs_sent=1, state="recorded", reason="scan_sent_result_unverified")
        until = time.monotonic() + result_seconds
        while time.monotonic() < until and not canceled():
            snapshot, current = reading()
            if snapshot is not None and snapshot.acquired_at > scanned_at and still_ours(current):
                if field(snapshot, "selected_marker_scan_state") == "scanned":
                    result.update(reason="scan_color_observed", scan_state="scanned",
                                  resource=field(snapshot, "selected_scan_resource"),
                                  distance=current["distance"])
                    break
            time.sleep(.1)
    except Exception as exc:
        error = f"{type(exc).__name__}: {exc}"
        result.update(state="blocked", reason=error)
    finally:
        if dispatcher:
            try:
                shutdown["dispatcher"] = dispatcher.stop(2)
            except Exception as exc:
                shutdown["dispatcher"] = False
                error = error or f"dispatcher_stop_failure: {type(exc).__name__}: {exc}"
        else:
            shutdown["dispatcher"] = True
        try:
            backend.cancel(reason="flying_scan_finished")
            backend.flush_journal()
        except Exception as exc:
            error = error or f"input_cancel_failure: {type(exc).__name__}: {exc}"
        shutdown["input_idle"] = not backend.pending_requests and not backend.held_keys
        shutdown["recognition"] = shutdown["source"] = True  # reads the dashboard's observations
    result["cancel_requested"] = canceled()
    report = diagnostic.close(shutdown=shutdown, result=result, error=error)
    report["result"] = plain(result)
    _write_json(diagnostic.directory / "report.json", report)
    return {**result, "run_id": diagnostic.journal.run_id, "shutdown": shutdown,
            "complete_diagnostics": report["complete_diagnostics"]}
