"""Scan field: scan this view, move a little, scan the new view; repeat until stopped.

Each cycle runs the bounded visible pass (visible_scan_probe), then one move of
at most `max_distance` m toward the next dense spot: a left click on empty space
inside the densest cluster of brown (unscanned or out-of-range) rocks steers
the ship there (visible_scan_vision.dense_heading), PageUp gives full throttle,
and the distance is added up from the HUD speed on each fresh image; PageDown
comes `brake_margin` m early for the coast, then two fresh images must read
speed 0 before the next pass. Without a dense spot the ship flies on as it
faces. A hull below half ends the run (it may regenerate while scanning); PageDown is always allowed through,
also after a stop request. It reads the dashboard's live observations, like
Auto-fight, and one fresh frame per move from `frame` for the heading.
"""
from collections import Counter, deque
from pathlib import Path
import time

from .artifacts import plain
from .diagnostics import DiagnosticRun, _write_json
from .input import RecordingInputBackend
from .manual_assist import hull_ok
from .visible_scan_vision import dense_heading

# Pass outcomes after which the run cannot go on (anything else: move and rescan).
FATAL = ("cancel_requested", "fresh_stopped_scene_with_half_hull_required", "energy_reserve_unverified_or_low",
         "input_not_delivered", "input_delivery_timeout")


RETRY = ("view_changed_restart_scan", "fresh_stopped_scene_with_half_hull_required")


class NoHeading(Exception):
    """Nothing dense to steer toward: end the run instead of flying blind."""


def run_field_scan(output, *, pass_runner, dispatcher_factory, observe, configuration, profile, frame_size,
                   cancel_file, scope="native", cycles=None, frame=None, max_distance=1000.,
                   brake_margin=150., max_move_seconds=60., stop_timeout=30., turn_seconds=1.5,
                   delivery_timeout=1.5, moving_state=None, focused=None, focus_wait=300.):
    """`moving_state["on"]` is True from PageUp until the stop is seen, so the
    caller's stop/pause gate still lets the stop key through (as Auto-fight's G)."""
    if scope not in ("native", "synthetic"):
        raise ValueError("scope")
    if type(max_distance) not in (int, float) or not 0 < brake_margin < max_distance <= 1000:
        raise ValueError("max_distance")
    if cycles is not None and (type(cycles) is not int or cycles < 1):
        raise ValueError("cycles")
    output, cancel_path = Path(output), Path(cancel_file).resolve()
    diagnostic = DiagnosticRun(output / "moves", mode=scope + "_field_scan",
        configuration={**configuration, "max_distance": max_distance, "brake_margin": brake_margin,
                       "max_move_seconds": max_move_seconds, "stop_timeout": stop_timeout,
                       "cycles": cycles, "cancel_file": str(cancel_path)}, frame_capacity=1, max_frames=1)
    backend = RecordingInputBackend(session_id="field-scan-" + diagnostic.journal.run_id,
        layout_id=profile, width=frame_size[0], height=frame_size[1], journal=diagnostic.journal)
    totals = Counter()
    result = {"state": "blocked", "reason": "not_started", "cycles": 0, "moves": 0, "passes": [], "legs": [],
              "resources": {}, "final_stop_observed": True, "loop": None,
              "unverified": ["scan_effect", "resource_quantity", "flight_corridor"]}
    shutdown, error, dispatcher = {}, None, None
    moving_state = moving_state if moving_state is not None else {}
    moving_state["on"] = False
    decisions = deque(maxlen=12)  # the panel's decision graph, newest last

    def canceled():
        try:
            return cancel_path.exists()
        except OSError:
            return True

    def field(snapshot, name):
        value = snapshot.fields.get(name) if snapshot is not None else None
        return value.value if value and value.valid and value.observed_at == snapshot.acquired_at else None

    def latest():
        try:
            snapshot = observe()
        except Exception:
            return None
        return snapshot if snapshot is not None and snapshot.healthy else None

    def hull_ok_now(snapshot):
        """At least half the hull, as a share of the maximum (it regenerates while
        working, and an improved hull only changes the maximum)."""
        hull, maximum = field(snapshot, "hull_current"), field(snapshot, "hull_max")
        return type(hull) in (int, float) and type(maximum) in (int, float) and hull_ok(hull, maximum)

    # Steer and thrust only on a fresh image with at least half the hull; the stop key is cleanup and always goes.
    backend.set_delivery_contract(lambda record: record.key == "PageDown" or (
        (record.key == "PageUp" or record.kind == "mouse_click") and not canceled() and hull_ok_now(latest())))

    def decide(kind, **detail):
        decisions.append({"at": round(time.time(), 1), "kind": kind, **detail})

    def publish(step, **extra):
        result["loop"] = {"step": step, "cycle": result["cycles"], "moves": result["moves"],
                          "clicks": totals["clicks"], "scans": totals["scans"],
                          "resources": dict(result["resources"]), "decisions": list(decisions),
                          "limits": {"max_distance": max_distance}, **extra}
        diagnostic.update_execution(phase=step, loop=plain(result["loop"]),
            progress=f"{result['cycles']} views scanned, {result['moves']} moves",
            processing="scanning a view, then moving a little", waiting_for=step,
            expected_next_step="stop with F8 or the panel")

    def delivered(first, last, label):
        deadline = time.monotonic() + delivery_timeout
        while time.monotonic() < deadline:
            done = {row.request_sequence: row for row in dispatcher.deliveries()}
            if dispatcher.error:
                raise RuntimeError(dispatcher.error)
            if first.sequence in done and last.sequence in done:
                if done[first.sequence].outcome != "injected":
                    raise RuntimeError(f"{label}_not_delivered: {done[first.sequence].outcome}")
                return done[last.sequence].at
            time.sleep(.01)
        raise RuntimeError(label + "_delivery_timeout")

    def wait_focus(cleanup=False):
        """Keys need the game in front (the dispatcher refuses them, fatally,
        otherwise): wait for it. Live, the player typed in another window while
        a move ran and the stop key was refused. The stop key waits through a stop."""
        if focused is None or focused():
            return
        until = time.monotonic() + focus_wait
        while time.monotonic() < until and (cleanup or not canceled()):
            publish("waiting_for_game_focus")
            time.sleep(.5)
            if focused():
                time.sleep(.5)
                return
        if not canceled() and not cleanup:
            raise RuntimeError("game_window_not_in_front")

    def press(key):
        wait_focus(cleanup=key == "PageDown")
        down, up = backend.press_key(key, reason="field_scan_" + key.lower())
        return delivered(down, up, key)

    def stopped_after(at):
        """Two fresh images after `at` that read speed 0; False on timeout."""
        deadline, seen, zero = time.monotonic() + stop_timeout, None, 0
        while time.monotonic() < deadline:
            snapshot = latest()
            if snapshot is not None and snapshot.acquired_at > at and snapshot.sequence != seen:
                seen = snapshot.sequence
                zero = zero + 1 if field(snapshot, "speed") == 0 else 0
                if zero >= 2:
                    return True
            time.sleep(.1)
        return False

    def heading():
        """Where the next dense spot is, from one fresh frame; None flies on as the ship faces."""
        if frame is None:
            return None
        try:
            image = frame()
        except Exception:
            return None
        return dense_heading(image, straight=True) if image is not None else None  # along the belt

    def move():
        snapshot = latest()
        if field(snapshot, "speed") != 0 or not hull_ok_now(snapshot):
            raise RuntimeError("stopped_ship_image_required_before_move")
        leg = {"heading": heading(), "travelled_m": 0.}
        if not leg["heading"]:
            # Live: with no heading the ship flew on as it faced, in the middle of
            # a field it had not scanned. No blind moves.
            raise NoHeading("no_dense_rocks_to_move_toward")
        result["legs"].append(leg)
        result["final_stop_observed"] = False
        decide("heading", rocks=leg["heading"].get("rocks"))
        publish("steering", heading=leg["heading"])
        moving_state["on"] = True
        wait_focus()
        pace = backend.click_mouse(leg["heading"]["x"], leg["heading"]["y"], reason="field_scan_heading")
        delivered(pace, pace, "heading_click")
        time.sleep(turn_seconds)  # let the turn start before thrust
        publish("moving", heading=leg["heading"])
        last_at = press("PageUp")
        result["moves"] += 1
        # Add up the distance from each fresh speed reading; brake early enough to coast in.
        until, reason, seen, speed = time.monotonic() + max_move_seconds, None, None, 0.
        while time.monotonic() < until and leg["travelled_m"] < max_distance - brake_margin:
            if canceled():
                reason = "cancel_requested"
                break
            current = latest()
            if current is not None and current.sequence != seen and current.acquired_at > last_at:
                seen = current.sequence
                if field(current, "hull_current") is not None and not hull_ok_now(current):
                    reason = "hull_below_half_while_moving"
                    break
                reading = field(current, "speed")
                speed = reading if type(reading) in (int, float) and reading >= 0 else speed
                leg["travelled_m"] += speed * (current.acquired_at - last_at)
                last_at = current.acquired_at
            time.sleep(.1)
        publish("stopping", heading=leg["heading"], travelled_m=round(leg["travelled_m"]))
        stop_at = press("PageDown")
        if not stopped_after(stop_at):
            raise RuntimeError("stop_not_observed")
        leg["travelled_m"] = round(leg["travelled_m"])
        result["final_stop_observed"] = True
        moving_state["on"] = False
        decide("moved", travelled_m=leg["travelled_m"])
        if reason:
            raise RuntimeError(reason)

    try:
        diagnostic.attach(worker=None, store=None, coordinator=None, backend=backend)
        start = latest()
        if field(start, "speed") != 0 or not hull_ok_now(start):
            raise RuntimeError("stopped_ship_with_half_hull_required")
        restarts = 0
        while not canceled() and (cycles is None or result["cycles"] < cycles):
            publish("scanning")
            outcome = pass_runner(output / f"view-{result['cycles'] + 1:03d}")
            result["cycles"] += 1
            scan = outcome.get("visible_scan") or {}
            totals.update(clicks=scan.get("clicks_sent") or 0, scans=scan.get("scan_inputs_sent") or 0)
            for row in scan.get("rows", ()):
                if row.get("status") == "scan_color_observed" and row.get("resource"):
                    result["resources"][row["resource"]] = result["resources"].get(row["resource"], 0) + 1
            result["passes"].append({"reason": outcome.get("reason"), "clicks": scan.get("clicks_sent"),
                                     "scans": scan.get("scan_inputs_sent")})
            if outcome.get("reason") == "cancel_requested" and canceled():
                break  # the player's stop: a normal end, not a failure
            if (outcome.get("reason") in RETRY or "not foreground" in str(outcome.get("reason"))) \
                    and restarts < 3 and not canceled():
                # Live: the first pass ended at once (the view still settling after
                # the panel click) and the run moved off without scanning the view.
                restarts += 1
                decide("scan_again", reason=outcome.get("reason"))
                wait_focus()
                time.sleep(1.5)
                continue
            restarts = 0
            decide("scanned", found=sum(row.get("status") == "scan_color_observed" for row in scan.get("rows", ())))
            if outcome.get("reason") in FATAL or not all((outcome.get("shutdown") or {True: True}).values()):
                raise RuntimeError("pass_ended: " + str(outcome.get("reason")))
            if canceled() or cycles is not None and result["cycles"] >= cycles:
                break
            if dispatcher is None:
                dispatcher = dispatcher_factory(backend, diagnostic.journal)
                diagnostic.attach_dispatcher(dispatcher)
                dispatcher.start()
            move()
            time.sleep(1.)  # let the view settle before the next pass's baseline
        result.update(state="recorded", reason="stopped" if canceled() else "cycle_limit_reached")
    except NoHeading as exc:
        result.update(state="recorded", reason=str(exc))
    except Exception as exc:
        error = f"{type(exc).__name__}: {exc}"
        result.update(state="blocked", reason=error)
    finally:
        if dispatcher:
            if not result["final_stop_observed"]:
                try:
                    press("PageDown")  # never leave the ship flying (it waits for the game to be in front)
                except Exception:
                    pass
            try:
                shutdown["dispatcher"] = dispatcher.stop(2)
            except Exception as exc:
                shutdown["dispatcher"] = False
                error = error or f"dispatcher_stop_failure: {type(exc).__name__}: {exc}"
        else:
            shutdown["dispatcher"] = True
        try:
            backend.cancel(reason="field_scan_finished")
            backend.flush_journal()
        except Exception as exc:
            error = error or f"input_cancel_failure: {type(exc).__name__}: {exc}"
        shutdown["input_idle"] = not backend.pending_requests and not backend.held_keys
        shutdown["recognition"] = shutdown["source"] = True  # each pass owns and closes its own
    result.update(clicks=totals["clicks"], scans=totals["scans"], cancel_requested=canceled())
    decide("ended", reason=result["reason"])
    publish("ended", reason=result["reason"])
    report =diagnostic.close(shutdown=shutdown, result=result, error=error)
    report["result"] = plain(result)
    _write_json(diagnostic.directory / "report.json", report)
    return {**result, "run_id": diagnostic.journal.run_id, "shutdown": shutdown,
            "complete_diagnostics": report["complete_diagnostics"]}
