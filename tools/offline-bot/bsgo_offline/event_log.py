"""Wingman's event log: why it stopped, what it was doing, what it decided.

One JSON line per event, appended to one file per dashboard start
(`logs/mining/dashboard-launcher/events/<UTC start>-<launcher id>.jsonl`):

    {"utc": "2026-11-24T08:49:45.327Z", "mono": 83998.093, "source": "controller",
     "kind": "stop_requested", "run_id": "manual-assist-...", "detail": {...}}

`source` is who emitted it (launcher, session, controller, hotkeys, observation, or a
routine's name), `kind` what happened, `run_id` the routine run it belongs to (the
`manual-assist-*` folder under the runs root), else null. Only changes are logged:
lifecycle steps, state transitions, decisions, stops, errors (with tracebacks) and
run results, never one line per frame.

The log is process-wide: the launcher opens it once (`start`) and every layer calls
`emit`. With no log open `emit` does nothing, and a failed write is swallowed: the
log never breaks or slows a run. While a routine runs (`run`), events without their
own run_id are filed under it.
"""
from contextlib import contextmanager
from datetime import datetime, timezone
import json
from pathlib import Path
from threading import Lock
import time
import traceback

from .artifacts import plain

_lock = Lock()
_path = None
_run = None


def start(path):
    """Append every later event to `path` (created with its folder)."""
    global _path, _run
    path = Path(path)
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
    except OSError:
        pass
    with _lock:
        _path, _run = path, None
    return path


def stop():
    global _path, _run
    with _lock:
        _path, _run = None, None


def current():
    with _lock:
        return _path


def emit(source, kind, run_id=None, /, **detail):
    """Append one event; never raises."""
    try:
        with _lock:
            if _path is None:
                return
            row = {"utc": datetime.now(timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z"),
                   "mono": round(time.monotonic(), 3), "source": source, "kind": kind,
                   "run_id": run_id if run_id is not None else _run, "detail": plain(detail)}
            with open(_path, "a", encoding="utf-8") as out:
                out.write(json.dumps(row, default=str) + "\n")
    except Exception:
        pass


def error(source, kind, exc, run_id=None, /, **detail):
    """An exception with its traceback."""
    try:
        trace = "".join(traceback.format_exception(type(exc), exc, exc.__traceback__))[-4000:]
    except Exception:
        trace = None
    emit(source, kind, run_id, error=f"{type(exc).__name__}: {exc}", traceback=trace, **detail)


@contextmanager
def run(run_id):
    """Events emitted while a routine runs belong to it."""
    global _run
    with _lock:
        _run = run_id
    try:
        yield
    finally:
        with _lock:
            if _run == run_id:
                _run = None


def files(directory):
    """The logs in `directory`, oldest first (names start with the UTC start time)."""
    try:
        return sorted(Path(directory).glob("*.jsonl"))
    except OSError:
        return []


def read(path):
    """Every readable event in one log; a torn last line is skipped."""
    rows = []
    try:
        with open(path, encoding="utf-8") as lines:
            for line in lines:
                try:
                    row = json.loads(line)
                except ValueError:
                    continue
                if isinstance(row, dict):
                    rows.append(row)
    except OSError:
        pass
    return rows


# What ends a run, as the controller logs it; `why` looks back from the last one.
RUN_END = "run_ended"

# A run's stop request is its cancel file's text, written once by whoever stopped it first:
#   "explicit stop: <source>"  the user (panel switch, F9, cli, pause (F8), stop movement)
#   "paused: <pause reason>"   the pause watch; the user's pause or pause switch, else Wingman
#   "auto stop: <cause>"       Wingman itself (the dashboard session ended, a driver failed)
USER_STOP, PAUSED, AUTO_STOP = "explicit stop: ", "paused: ", "auto stop: "
USER_PAUSES = ("session_paused", "mining_pause_marker_present", "mining_pause_marker_changed")

# Endings where Windows, not the game, got in the way: another window took the front or covered
# the game, or Windows dropped part of an input (live 2026-11-29: Auto-mine ended on "SendInput
# inserted 1/3 events", nothing ran after it and the game logged out for inactivity 29.5 min later).
INTERRUPTIONS = ("SendInput inserted", "not the exact foreground window", "covered by a different window",
                 "occluded", "not foreground", "game_window_not_in_front")


def interrupted(cause):
    """Whether a run ended on a Windows interruption: bring the game forward and start it again."""
    return any(text in str(cause or "") for text in INTERRUPTIONS)


def classify(stopped_by, reason=None):
    """How a run ended: ("manual", what the user used) or ("auto", the concrete cause).

    `stopped_by` is the cancel file's text (None: nobody asked it to stop), `reason` what the
    run itself reported. Only a user's request is manual; everything else, the run ending on
    its own included, is auto with its cause."""
    text = (stopped_by or "").strip()
    if text.startswith(USER_STOP):
        return "manual", text[len(USER_STOP):] or "unknown"
    if text.startswith(PAUSED):
        why = text[len(PAUSED):]
        return ("manual", "pause switch" if why.startswith("mining_pause_marker") else "pause") \
            if why in USER_PAUSES else ("auto", "pause: " + why)
    if text.startswith(AUTO_STOP):
        return "auto", text[len(AUTO_STOP):] or "unknown"
    if text:
        return "auto", text
    return "auto", reason or "ended"


def why(rows, before=40):
    """The events leading up to the last run's end, and that end: everything from the
    run's arming (or `before` events earlier) to the first events after it."""
    ends = [index for index, row in enumerate(rows) if row.get("kind") == RUN_END]
    if not ends:
        return rows[-before:]
    end = ends[-1]
    run_id = rows[end].get("run_id")
    begin = next((index for index, row in enumerate(rows)
                  if row.get("run_id") == run_id and row.get("kind") == "run_arming"), max(0, end - before))
    # The run's own decisions can be many; keep its lifecycle and the last `before` of the rest.
    window = rows[begin:end + 1]
    if len(window) > before:
        lifecycle = [row for row in window[:-before] if row.get("source") in
                     ("launcher", "session", "controller", "hotkeys")]
        window = lifecycle + window[-before:]
    # After the end: how the session went on (a closed controller, a pause) up to the next run.
    after = []
    for row in rows[end + 1:]:
        if row.get("kind") == "run_arming":
            break
        after.append(row)
        if len(after) >= 10:
            break
    return window + after


def line(row):
    """One event as a terminal line: local time, source, kind, run, detail."""
    try:
        at = datetime.fromisoformat(row["utc"].replace("Z", "+00:00")).astimezone().strftime("%H:%M:%S.%f")[:-3]
    except (KeyError, ValueError, AttributeError):
        at = "?"
    detail = dict(row.get("detail") or {})
    trace = detail.pop("traceback", None)
    run_id = row.get("run_id") or ""
    text = f"{at} {row.get('source', '?'):<14} {row.get('kind', '?'):<24} {run_id[-8:]:<8} " + \
        " ".join(f"{key}={json.dumps(value, default=str)}" for key, value in detail.items())
    if trace:
        text += "\n    " + trace.rstrip().replace("\n", "\n    ")
    return text.rstrip()
