"""Programs: Wingman modes written as state machines on top of the ship layer.

A `Program` names its states as methods `state_<name>(ship)`; each returns the
next state's name, or None to end the run. `run_program` owns everything a run
needs around that: the diagnostic run (trace, status), the input backend and
native dispatcher, the stop file, cleanup (`Program.cleanup`, then the
dispatcher), and the report. Between states it publishes the current state as
the panel's `loop.step`, with the program's latest decisions, so the decision
graph follows the machine.

Programs keep their own counters in `self.result` and their recent choices via
`decide(kind, **detail)` (newest last, 12 kept). `trace(event)` submits detailed
evidence to the run's diagnostic journal without adding it to the panel.
"""
from collections import deque
import json
from pathlib import Path
import time

from . import event_log
from .artifacts import plain
from .combat_log import RewardLog
from .diagnostics import DiagnosticRun, _write_json
from .input import RecordingInputBackend
from .manual_assist import HULL_FLOOR
from .ship import Ship


class Program:
    name = "program"
    initial = "start"
    hull_floor = HULL_FLOOR  # inputs need this share of the hull (Ship gate)
    hud_watch = True  # end the run when the own hull stays unread (HudWatch); off where docking hides it

    def __init__(self):
        self.result = {"state": "blocked", "reason": "not_started", "loop": None}
        self.decisions = deque(maxlen=12)
        self._journal = None  # timeline.jsonl in the run folder: every decision, for the stats history
        self.step = None
        self._publish = lambda step, loop: None
        self.trace = lambda event: None

    def decide(self, kind, **detail):
        self.decisions.append({"at": round(time.time(), 1), "kind": kind, **detail})
        event_log.emit(self.name, "decision", decision=kind, **detail)
        if self._journal is not None:
            # The panel keeps the latest 12; the history (stats.py) needs them all.
            with open(self._journal, "a", encoding="utf-8") as journal:
                journal.write(json.dumps(plain({"at": self.decisions[-1]["at"], "decision": kind, **detail})) + "\n")

    def loop(self):
        """Extra panel fields for the current state (counters, limits)."""
        return {}

    def publish(self, step=None, **extra):
        if step and step != self.step:
            # State machine transitions and waits (waiting_for_game_focus), once per change.
            event_log.emit(self.name, "state", state=step, previous=self.step, **extra)
        self.step = step or self.step
        self.result["loop"] = {"step": self.step, "decisions": list(self.decisions), **self.loop(), **extra}
        self._publish(self.step, self.result["loop"])

    def begin(self, ship):
        """Checks before the first input; raise to refuse the run."""

    def cleanup(self, ship):
        """Switch off whatever the program switched on (keys in ship.cleanup_keys pass any gate)."""

    def finish(self, ship):
        """Final result fields."""
        return {}


def stopped_by(cancel_path):
    """Who asked the run to stop, as the stop request wrote it ("explicit stop: panel switch",
    "paused"), or None: live, two farm runs ended "stopped" and nobody knew why."""
    try:
        return Path(cancel_path).read_text(encoding="utf-8").strip() or None
    except OSError:
        return None


def run_program(program, output, *, dispatcher_factory, observe, frame, configuration, profile, frame_size,
                cancel_file, scope="native", focused=None, focus_wait=300., delivery_timeout=1.5, guard=None,
                max_frames=1):
    if scope not in ("native", "synthetic"):
        raise ValueError("scope")
    output, cancel_path = Path(output), Path(cancel_file).resolve()
    rewards = RewardLog(output)
    frame = rewards.tapped(frame)
    diagnostic = DiagnosticRun(output / program.name, mode=f"{scope}_{program.name}",
        configuration={**configuration, "program": program.name, "cancel_file": str(cancel_path)},
        frame_capacity=1, max_frames=max_frames)
    backend = RecordingInputBackend(session_id=f"{program.name}-{diagnostic.journal.run_id}",
        layout_id=profile, width=frame_size[0], height=frame_size[1], journal=diagnostic.journal)
    def publish(step, loop):
        diagnostic.update_execution(phase=step, loop=plain(loop), progress=step, processing=program.name,
                                    waiting_for=step, expected_next_step="stop with F8 or the panel")
    program._publish = publish
    program._journal = diagnostic.directory / "timeline.jsonl"
    program.trace = diagnostic.submit
    ship = Ship(backend, observe=observe, frame=frame, cancel_file=cancel_path, focused=focused,
                focus_wait=focus_wait, delivery_timeout=delivery_timeout,
                on_wait=lambda reason: program.publish(reason), guard=guard, hull_floor=program.hull_floor)
    shutdown, error, result = {}, None, program.result
    try:
        diagnostic.attach(worker=None, store=None, coordinator=None, backend=backend)
        program.begin(ship)
        ship.dispatcher = dispatcher_factory(backend, diagnostic.journal)
        diagnostic.attach_dispatcher(ship.dispatcher)
        ship.dispatcher.start()
        try:
            # The sector off the top bar, for the stats per spot (stats.py): Bonamist, Spectris
            # and Gemino farm runs are all spectris_farm.
            from .sector import read_sector
            result["sector"] = read_sector(ship.capture())
        except Exception:
            result["sector"] = None
        rewards.switch(ship.capture, lambda x, y: ship.click(x, y, "combat_log_tab"))
        state = program.initial
        while state is not None and not ship.canceled():
            # Docked there is no HUD: a program that docks keeps its own timeouts instead.
            lost = ship.game_lost() if getattr(program, "hud_watch", True) else None
            if lost:
                # The game is gone (disconnected, or no HUD for a minute): an auto stop with its cause.
                program.decide("game_lost", reason=lost)
                result.update(state="recorded", reason=lost)
                break
            program.publish(state)
            state = getattr(program, "state_" + state)(ship)
        if result["reason"] == "not_started":
            result.update(state="recorded", reason="stopped" if ship.canceled() else "finished")
    except Exception as exc:
        error = f"{type(exc).__name__}: {exc}"
        result.update(state="blocked", reason=error)
        event_log.error(program.name, "error", exc, state=program.step)
    finally:
        if ship.dispatcher:
            try:
                program.cleanup(ship)
            except Exception as exc:
                error = error or f"cleanup_failure: {type(exc).__name__}: {exc}"
                event_log.error(program.name, "cleanup_error", exc)
            try:
                shutdown["dispatcher"] = ship.dispatcher.stop(2)
            except Exception as exc:
                shutdown["dispatcher"] = False
                error = error or f"dispatcher_stop_failure: {type(exc).__name__}: {exc}"
        else:
            shutdown["dispatcher"] = True
        try:
            backend.cancel(reason=program.name + "_finished")
            backend.flush_journal()
        except Exception as exc:
            error = error or f"input_cancel_failure: {type(exc).__name__}: {exc}"
        shutdown["input_idle"] = not backend.pending_requests and not backend.held_keys
        shutdown["recognition"] = shutdown["source"] = True  # the observation feed belongs to the session
    result.update(program.finish(ship), rewards=rewards.summary(frame), cancel_requested=ship.canceled(),
                  stopped_by=stopped_by(cancel_path))
    program.decide("ended", reason=result["reason"])
    program.publish("ended", reason=result["reason"])
    report = diagnostic.close(shutdown=shutdown, result=result, error=error)
    report["result"] = plain(result)
    _write_json(diagnostic.directory / "report.json", report)
    return {**result, "run_id": diagnostic.journal.run_id, "shutdown": shutdown,
            "complete_diagnostics": report["complete_diagnostics"]}
