"""When a run fails, Wingman hands it to Claude Code.

The user (2026-11-26): "when it fails it should ask Claude code by itself ... wingman will
defer to someone smarter when it can't solve stuff." Each hand-over is a named background
session (`claude --bg`, the user's own sign-in) started in the repo, so it follows CLAUDE.md,
the project memory and auto mode's checks. It investigates, fixes Wingman, and may start the
routine again. `claude agents` lists these sessions, and `claude attach <id>` opens one.

Never handed over: a stop by the user, and endings by threat or death (no code fixes
an overrun sector, and a restart there loses the ship). A cooldown per routine and a daily
count keep a fail-fix-restart-fail loop from running on. While one hand-over is still
working, the next failure waits for the next one.
"""
from datetime import datetime
import json
from pathlib import Path
import subprocess
import time

from . import event_log

CLAUDE = Path.home() / ".local" / "bin" / "claude.exe"
REPO = Path(__file__).resolve().parents[3]
PYTHON = REPO / "tools" / "model-runtimes" / "fastvlm-venv" / "Scripts" / "python.exe"
ROUTINES = ("auto_mine", "spectris_farm", "npc_fight", "scan_field", "travel", "ship_change")
DANGER = ("hostile_near", "under_attack", "hull_lost", "hull_below_half", "retreat", "destroyed")
# Endings that did what was asked: travel and ship change end by themselves when done. Live 2026-11-27
# a travel's "arrived" reached the hand-over, skipped only because another hand-over looked busy.
DONE = ("arrived", "ship_changed", "ship_already")
# `claude agents` states of a session that is no longer working: live 2026-11-26/27 a hand-over that had
# reported and committed at 16:18 stayed "busy"/"blocked" over its leftover background shell, and every
# failure for the next 30 hours was skipped as previous_hand_over_still_working.
IDLE_STATES = ("done", "blocked")
PER_DAY = 6
COOLDOWN = 15 * 60
NAME = "Wingman: "


class Escalation:
    """`handle(end)` with the controller's run_ended detail; `launch(command, cwd)` starts the session."""

    def __init__(self, state_path, *, launch=None, running=None, clock=time.time, claude=CLAUDE):
        self.path, self.clock, self.claude = Path(state_path), clock, Path(claude)
        self.launch = launch or self._launch
        self.running = running or self._running

    # The switch and the counters live in one small JSON file next to the runs.
    def state(self):
        try:
            data = json.loads(self.path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            data = {}
        return {"enabled": data.get("enabled", True), "day": data.get("day"), "count": data.get("count", 0),
                "last": data.get("last", {}), "sessions": data.get("sessions", [])}

    def _save(self, data):
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(json.dumps(data, indent=1), encoding="utf-8")

    def set_enabled(self, on):
        data = self.state()
        data["enabled"] = bool(on)
        self._save(data)
        return data

    def decide(self, end):
        """(True, None) to hand the run over, else (False, why not)."""
        data = self.state()
        cause = str(end.get("cause") or end.get("reason") or "")
        # The routine's own reason counts too: live 2026-11-30 a ship lost to a yellow NPC ended
        # with cause navigation_stop_not_observed and routine reason hull_below_half, and was handed over.
        said = " ".join(str(end.get(name) or "") for name in ("cause", "reason", "routine_reason"))
        if not data["enabled"]:
            return False, "off"
        if end.get("routine") not in ROUTINES:
            return False, "routine_not_handed_over"
        if end.get("stop") != "auto":
            return False, "stopped_by_user"
        if cause in DONE:
            return False, "finished"
        if any(word in said for word in DANGER):
            return False, "threat_or_death"
        from .manual_assist import RESUMABLE  # brought forward and started again by the controller
        if end["routine"] in RESUMABLE and event_log.interrupted(cause):
            return False, "resumed_by_wingman"
        today = datetime.fromtimestamp(self.clock()).date().isoformat()
        if data["day"] == today and data["count"] >= PER_DAY:
            return False, "daily_limit"
        if self.clock() - data["last"].get(end["routine"], 0) < COOLDOWN:
            return False, "cooldown"
        if self.running():
            return False, "previous_hand_over_still_working"
        return True, None

    def handle(self, end):
        go, why = self.decide(end)
        if not go:
            event_log.emit("escalation", "skipped", end.get("run_id"), routine=end.get("routine"), why=why)
            return {"started": False, "why": why}
        now = self.clock()
        name = f"{NAME}{end['routine']} {end.get('cause') or end.get('reason') or 'failed'}"[:80]
        command = [str(self.claude), "--bg", "--name", name, "--permission-mode", "auto", prompt(end)]
        try:
            output = self.launch(command, REPO)
        except Exception as exc:
            event_log.emit("escalation", "failed", end.get("run_id"), routine=end.get("routine"),
                           error=f"{type(exc).__name__}: {exc}")
            return {"started": False, "why": "launch_failed"}
        data = self.state()
        today = datetime.fromtimestamp(now).date().isoformat()
        data.update(count=(data["count"] if data["day"] == today else 0) + 1, day=today)
        data["last"][end["routine"]] = now
        data["sessions"] = (data["sessions"] + [{"at": now, "name": name, "run_id": end.get("run_id"),
                                                  "output": (output or "")[-400:]}])[-20:]
        self._save(data)
        event_log.emit("escalation", "started", end.get("run_id"), routine=end.get("routine"), name=name)
        return {"started": True, "name": name}

    @staticmethod
    def _launch(command, cwd):
        done = subprocess.run(command, cwd=cwd, capture_output=True, encoding="utf-8", errors="replace",
                              timeout=120, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        if done.returncode:
            raise RuntimeError((done.stderr or done.stdout or "").strip()[-300:] or f"exit {done.returncode}")
        return done.stdout

    def _running(self):
        """Whether a hand-over session is still working (`claude agents --json`)."""
        try:
            done = subprocess.run([str(self.claude), "agents", "--json"], capture_output=True, encoding="utf-8", errors="replace",
                                  timeout=60, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
            rows = json.loads(done.stdout or "[]")
        except (OSError, ValueError, subprocess.SubprocessError):
            return False
        return working(rows)


def working(rows):
    """Whether one of `claude agents --json`'s rows is a hand-over still at work."""
    return any(str(row.get("name") or "").startswith(NAME) and row.get("status") == "busy"
               and row.get("state") not in IDLE_STATES for row in rows)


def prompt(end):
    routine, run = end.get("routine"), end.get("run_id") or "?"
    wingman = f'& "{PYTHON}" -m bsgo_offline.wingman'
    return f"""Wingman, the BSGO bot in tools/offline-bot, ended a run on its own and handed it to you. \
The user is away and asked for this hand-over; do not wait for answers.

Routine: {routine}. Run: {run}. Cause: {end.get('cause')}. Routine reason: {end.get('routine_reason')}. \
Error: {end.get('error')}.
Wingman commands (PowerShell, from tools/offline-bot, PYTHONPATH=.): {wingman} log --why --run {run}; \
{wingman} status; {wingman} shot <png>; {wingman} start {routine} ...

1. Find why it failed: the event log above, the run's folder (status.json, timeline.jsonl, trace), and a fresh shot of the game.
2. If Wingman's code is at fault, fix it with a test, commit it (never push), and restart the dashboard \
(tools/offline-bot/restart-dashboard.ps1).
3. If the game is in a state Wingman's own commands can put right (a map or dialog left open, the HUD's UI Scale, \
which is 150% for mining), put it right.
4. Start {routine} again with the same options only when you believe it will now work and the area is safe. \
Never when hostiles are near or the ship was attacked or destroyed, and never more than once.
5. End with a short report: the cause, what you changed (commits), and whether you started it again and why.
Follow CLAUDE.md and the project memory."""
