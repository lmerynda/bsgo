"""Command-line client for the running Wingman dashboard (easy_launcher).

Every command goes through the dashboard's own HTTP API, so the same checks the
panel applies (pause, ownership, still-scene tokens, delivery gates) still hold.

  python -m bsgo_offline.wingman status            # phase, game, control, routines, key fields
  python -m bsgo_offline.wingman shot out.png      # screenshot of the game's client area
  python -m bsgo_offline.wingman fit | retry | enable | pause
  python -m bsgo_offline.wingman repair [on|off]            # show or set auto-repair (every farm)
  python -m bsgo_offline.wingman restock [on|off]           # show or set rocket ammo restock (every farm)
  python -m bsgo_offline.wingman handover [on|off]          # show or set: failed runs go to a Claude Code session
  python -m bsgo_offline.wingman resources [Water Titanium]  # show or set what Auto-mine takes
  python -m bsgo_offline.wingman start scan_selected [--wait 20]
  python -m bsgo_offline.wingman start gemino_farm      # Spectris farm on blue NPCs of any HP
  python -m bsgo_offline.wingman start bonamist_farm    # Spectris farm on Bonamist's one platform and its drones
  python -m bsgo_offline.wingman stop auto_scan_selected
  python -m bsgo_offline.wingman start ship_change --ship Hel   # beacon jump, dock, command the Hel, undock
  python -m bsgo_offline.wingman jump hatir     # galaxy-map jumps, hop by hop, to the sector's beacon
  python -m bsgo_offline.wingman switch hatir_mining   # stop what runs, change ship if needed, start
  python -m bsgo_offline.wingman log [--last 50] [--run RUN_ID] [--why] [--file PATH]
      # the event log (event_log.py); --why: how the last run ended (manual or auto, and the
      # cause) and the events leading up to it. Reads the files only: works with the dashboard down.
"""
import argparse, json, sys, time, urllib.error, urllib.request
from pathlib import Path

from . import event_log
from .activities import ACTIVITIES
from .manual_assist import TOKENLESS

PORT = 8765
# The launcher records its URL here (as restart-dashboard.ps1 and the shortcut read it).
LISTENER = Path(__file__).resolve().parents[3] / "logs" / "mining" / "dashboard-launcher" / "listener.json"
FIELDS = ("asteroid_selected", "target_identity", "distance", "target_current_hp", "target_max_hp",
          "speed", "hull_current", "hull_max", "selected_marker_scan_state", "selected_scan_resource",
          "selection_track_id")
# Approach needs its own corridor/heading checks; scanning only needs the still-scene one.
ASSESSMENT = {"approach_current_target": ("clear_corridor", "aligned_heading", "safe_stopped_scene",
                                          "flight_point")}


def dashboard_url(port=None, listener=LISTENER):
    """The running dashboard's base URL, without a trailing slash."""
    if port is None:
        try:
            return json.loads(listener.read_text(encoding="utf-8"))["url"].rstrip("/")
        except (OSError, ValueError, KeyError, TypeError):
            port = PORT
    return f"http://127.0.0.1:{port}"


# Spectris farm presets, as the panel's farm modes send them: their request's options.
FARMS = {
    "gemino_farm": {"targets": ["Drones"], "prey": "blue", "max_hp": 1000000},  # blue NPCs of any HP
    # Bonamist: one Medium Interdiction Platform (4250 HP, 500 shield) and yellow drones. Live
    # (2026-11-24) the drones were High-Efficiency Hunter Drones of 1650 HP, over the default 1000.
    "bonamist_farm": {"targets": ["Platforms", "Drones"], "prey": "yellow", "max_hp": 2000, "platform_hp": 4250,
                      "all_rockets": True},  # F on every target, platform first
}


SHELL_MENUS = ("searchhost.exe", "startmenuexperiencehost.exe")


def shell_menu_in_front():
    """Whether the Windows Start or Search menu holds the foreground."""
    import ctypes
    from ctypes import wintypes
    user32, kernel32 = ctypes.windll.user32, ctypes.windll.kernel32
    pid = wintypes.DWORD()
    user32.GetWindowThreadProcessId(user32.GetForegroundWindow(), ctypes.byref(pid))
    kernel32.OpenProcess.restype = wintypes.HANDLE
    process = kernel32.OpenProcess(0x1000, False, pid.value)  # PROCESS_QUERY_LIMITED_INFORMATION
    if not process:
        return False
    try:
        name, size = ctypes.create_unicode_buffer(512), wintypes.DWORD(512)
        if not kernel32.QueryFullProcessImageNameW(process, 0, name, ctypes.byref(size)):
            return False
        return Path(name.value).name.lower() in SHELL_MENUS
    finally:
        kernel32.CloseHandle(process)


class Wingman:
    def __init__(self, port=None):
        self.base = dashboard_url(port)

    def get(self, path):
        with urllib.request.urlopen(self.base+path, timeout=5) as r:
            return json.load(r)

    def post(self, path, body):
        req = urllib.request.Request(self.base+path, json.dumps(body).encode(), method="POST",
                                     headers={"Content-Type": "application/json", "Origin": self.base})
        try:
            with urllib.request.urlopen(req, timeout=8) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:
            return json.load(e)

    def status(self):
        s, a = self.get("/api/startup"), self.get("/api/manual-actions")
        control = dict(s.get("action_control") or {}); control.pop("acknowledgment_token", None)
        fields = ((a.get("current_observation") or {}).get("fields") or {})
        return {"phase": s.get("phase"), "reason": s.get("reason"),
                "game": {k: (s.get("game") or {}).get(k) for k in
                         ("pid", "client_size", "screen_origin", "window_attached", "observation_reason")},
                "control": control, "owner": a.get("ownership"), "mining_resources": a.get("mining_resources"),
                "auto_repair": a.get("auto_repair"), "ammo_restock": a.get("ammo_restock"),
                "routines": {n: {k: r.get(k) for k in ("active", "ready", "reason", "state", "phase",
                                                       "waiting_for", "result", "error") if r.get(k) is not None}
                             for n, r in (a.get("routines") or {}).items()},
                "fields": {k: _value(fields.get(k)) for k in FIELDS if k in fields}}

    def repair(self, state=None):
        """Show or set the auto-repair switch (every farm reads it on each check)."""
        if state:
            return self.post("/api/auto-repair", {"enabled": state == "on"})
        return self.get("/api/auto-repair")

    def restock(self, state=None):
        """Show or set the rocket ammo restock switch (every farm reads it on each check)."""
        if state:
            return self.post("/api/ammo-restock", {"enabled": state == "on"})
        return self.get("/api/ammo-restock")

    def handover(self, state=None):
        """Show or set the hand-over of failed runs to Claude Code (escalate.py)."""
        from .escalate import Escalation
        hand = Escalation(Path(self.get("/api/startup")["runs_root"]) / "claude-hand-over.json")
        data = hand.set_enabled(state == "on") if state else hand.state()
        return {**data, "sessions": data["sessions"][-3:],
                "open": "claude agents lists the sessions; claude attach <id> opens one"}

    def resources(self, names=None):
        """The resources Auto-mine takes, the dashboard's one selection (the panel's toggles show
        it); `names` sets it first."""
        if names:
            return self.post("/api/mining-resources", {"resources": list(names)})
        return self.get("/api/mining-resources")

    def enable(self):
        token = (self.get("/api/startup").get("action_control") or {}).get("acknowledgment_token")
        return self.post("/api/startup", {"action": "enable_manual_actions", "acknowledgment_token": token})

    def focus(self):
        """Bring the game to the front, as it is when F9-F11 are pressed in game."""
        import ctypes
        hwnd = (self.get("/api/startup").get("game") or {}).get("hwnd")
        if not hwnd:
            return False
        user32 = ctypes.windll.user32
        # Live, one try half a second after the request was sometimes refused: retry for ~3 s.
        for _ in range(6):
            if shell_menu_in_front():
                # Live: an open Start/Search menu kept the front through every try below and
                # refused the start. Escape only closes that menu.
                user32.keybd_event(0x1B, 0, 0, 0); user32.keybd_event(0x1B, 0, 2, 0)
                time.sleep(.3)
            # A synthetic Alt tap lets a background process take the foreground.
            user32.keybd_event(0x12, 0, 0, 0); user32.keybd_event(0x12, 0, 2, 0)
            user32.SetForegroundWindow(hwnd)
            time.sleep(.5)
            if user32.GetForegroundWindow() == hwnd:
                return True
        return False

    def running(self):
        """The routine that owns game input now, or None."""
        return (self.get("/api/manual-actions").get("ownership") or {}).get("owner")

    def wait(self, routine, seconds, poll=1.):
        """Until `routine` is no longer arming/active/stopping (its result), or None at the deadline."""
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            time.sleep(poll)
            r = (self.get("/api/manual-actions").get("routines") or {}).get(routine) or {}
            if not r.get("active") and r.get("state") not in ("arming", "active", "stopping"):
                return r
        return None

    def jump(self, sector, seconds=900.):
        """Travel to `sector` (any part of its name), hop by hop; until it arrives or stops."""
        from .galaxy_map import SECTORS, sector_named
        name = sector_named(sector)
        if name is None:
            return {"accepted": False, "reason": "sector_unknown", "known": sorted(SECTORS)}
        out = self.start("travel", sector=name)
        if not out.get("accepted"):
            return {k: out.get(k) for k in ("accepted", "reason")}
        result = (self.wait("travel", seconds) or {}).get("result") or {}
        result = {**(result.get("probe_evidence") or {}), **{k: v for k, v in result.items() if v is not None}}
        return {"accepted": result.get("reason") == "arrived", "reason": result.get("reason"), "sector": name,
                "hops": result.get("hops")}

    def switch(self, activity, report=None):
        """The activity switcher's chain (activities.py), driven through this client."""
        from .activities import switch
        return switch(self, activity, report)

    def start(self, routine, resources=None, targets=None, prey=None, max_hp=None, ship=None, sector=None, steps=None, ops=None, stay=False, undock=False):
        preset = FARMS.get(routine)
        if preset:
            routine = "spectris_farm"
        if not self.focus():
            return {"accepted": False, "reason": "game_window_not_foreground"}
        a = self.get("/api/manual-actions")
        if (a.get("action_control") or {}).get("enabled") is not True:
            enabled = self.enable()
            if not enabled.get("accepted"): return enabled
            a = self.get("/api/manual-actions")
        if routine in TOKENLESS:
            request = {}
            if routine == "ship_change":
                request = ({"ship": ship, "undock": not stay} if ship else {"dock": True, "undock": undock})
            if routine == "travel":
                request = {"sector": sector}
            if routine == "ui_probe":
                request = {"steps": steps}
            if routine == "gear_change":
                request = {"ship": ship, "ops": ops}
            if routine == "auto_mine" and resources:
                request = {"resources": list(resources)}
            if routine == "spectris_farm":
                request = dict(preset or {"targets": ["Platforms", "Drones"]})
                request.update({k: v for k, v in (("targets", targets and list(targets)), ("prey", prey),
                                                   ("max_hp", max_hp)) if v})
            return self.post("/api/manual-actions", {"action": "start", "routine": routine, "request": request})
        context = a.get("visible_assessment_context" if routine in ("scan_nearby_unscanned", "scan_field")
                        else "assessment_context") or {}
        now = a.get("server_monotonic")
        if not context.get("token") or not isinstance(now, (int, float)) or now >= context.get("expires_at", 0):
            return {"accepted": False, "reason": "no_fresh_still_scene_token"}
        request = {"assessment_token": context["token"],
                   "supervisor_assessment": {k: True for k in ASSESSMENT.get(routine, ("safe_stopped_scene",))}}
        if resources: request["resources"] = list(resources)
        return self.post("/api/manual-actions", {"action": "start", "routine": routine, "request": request})

    def stop(self, routine):
        return self.post("/api/manual-actions", {"action": "stop", "routine": routine, "source": "cli"})

    def shot(self, path, crop=None):
        from PIL import ImageGrab
        game = self.get("/api/startup").get("game") or {}
        (x, y), (w, h) = game["screen_origin"], game["client_size"]
        image = ImageGrab.grab(bbox=(x, y, x+w, y+h), all_screens=True)
        if crop: image = image.crop(crop)
        image.save(path)
        return {"saved": path, "size": image.size}


def _value(field):
    # Observation fields are {value, valid, reason, ...}; keep just what reads at a glance.
    if isinstance(field, dict) and "value" in field:
        return field["value"] if field.get("valid") else {"invalid": field.get("reason")}
    return field


def log(last=50, run=None, why=False, path=None, events=None):
    """The event log as terminal lines: the newest dashboard start's file, or `path`."""
    files = [Path(path)] if path else event_log.files(events or LISTENER.parent / "events")
    if not files:
        return ["no event log yet: the dashboard writes one per start"]
    rows = event_log.read(files[-1])
    if run:
        rows = [row for row in rows if (row.get("run_id") or "").endswith(run)]
    lines = [f"log: {files[-1]}"]
    if why:
        ends = [row for row in rows if row.get("kind") == event_log.RUN_END]
        if ends:
            end = ends[-1]["detail"]
            lines.append(f"last run {ends[-1].get('run_id')} ({end.get('routine')}): {str(end.get('stop')).upper()} stop"
                         f" - {end.get('cause')}" + (f" (stopped by: {end['stopped_by']})" if end.get("stopped_by") and end.get("cause") not in end["stopped_by"] else "")
                         + (f"; the routine reported: {end['routine_reason']}" if end.get("routine_reason") else ""))
        else:
            lines.append("no run has ended in this log")
        rows = event_log.why(rows, before=last)
    else:
        rows = rows[-last:]
    return lines + [event_log.line(row) for row in rows]


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--port", type=int, default=None, help="default: the launcher's recorded URL, else 8765")
    sub = p.add_subparsers(dest="command", required=True)
    sub.add_parser("status")
    for name in ("fit", "retry", "enable", "pause", "closemap"): sub.add_parser(name)
    shot = sub.add_parser("shot"); shot.add_argument("path")
    shot.add_argument("--crop", type=int, nargs=4, metavar=("L", "T", "R", "B"))
    for name in ("start", "stop"):
        c = sub.add_parser(name); c.add_argument("routine")
    sub.choices["start"].add_argument("--wait", type=float, default=0,
                                      help="seconds to wait for the routine to finish")
    sub.choices["start"].add_argument("--resources", nargs="+", choices=("Tylium", "Water", "Titanium"),
                                      help="auto_mine: which resources to mine (also stored as the selection; "
                                           "left out, the stored selection is used)")
    sub.add_parser("repair").add_argument("state", nargs="?", choices=("on", "off"),
                                          help="auto-repair on or off; none: show")
    sub.add_parser("restock").add_argument("state", nargs="?", choices=("on", "off"),
                                           help="rocket ammo restock on or off; none: show")
    sub.add_parser("handover").add_argument("state", nargs="?", choices=("on", "off"),
                                            help="hand failed runs to Claude Code on or off; none: show")
    sub.add_parser("resources").add_argument("names", nargs="*", choices=("Tylium", "Water", "Titanium"),
                                             metavar="RESOURCE", help="Tylium, Water, Titanium; none: show")
    sub.choices["start"].add_argument("--targets", nargs="+", choices=("Platforms", "Drones"),
                                      help="spectris_farm: what to fire at (default both)")
    sub.choices["start"].add_argument("--prey", choices=("yellow", "blue"),
                                      help="spectris_farm: label colour hunted (blue: Colonial NPCs; "
                                           "blue labels then never stop the run)")
    sub.choices["start"].add_argument("--max-hp", type=int,
                                      help="spectris_farm: fire only at targets under this max HP (default 1000)")
    sub.choices["start"].add_argument("--ship", choices=("Hel", "Jormung", "Nidhogg"),
                                      help="ship_change: the ship to command at this sector's outpost; left out, only dock there")
    sub.choices["start"].add_argument("--steps", help='ui_probe: a JSON list, or @file.json, e.g. [{"click": [640, 1290], "label": "customize"}]')
    sub.choices["start"].add_argument("--stay-docked", action="store_true", help="ship_change: stay docked after COMMAND")
    sub.choices["start"].add_argument("--undock", action="store_true", help="ship_change with no --ship: only undock the ship commanded now")
    sub.choices["start"].add_argument("--ops", help='gear_change (with --ship): a JSON list, or @file.json, e.g. [{"install": {"row": 0, "slot": "W2"}}]')
    sub.choices["start"].add_argument("--sector", help='travel: the sector to jump to, e.g. HATIR or "51 BONAMIST"')
    sub.add_parser("jump").add_argument("sector", help='e.g. hatir, muninn, "51 bonamist" (any unique part)')
    sub.add_parser("switch").add_argument("activity", choices=sorted(ACTIVITIES))
    history = sub.add_parser("log")
    history.add_argument("--last", type=int, default=50, help="events to show (default 50)")
    history.add_argument("--run", help="only this run's events (its id or the id's end)")
    history.add_argument("--why", action="store_true", help="how the last run ended, and what led to it")
    history.add_argument("--file", help="another event log than the newest")
    args = p.parse_args(argv)
    if args.command == "log":
        print("\n".join(log(args.last, args.run, args.why, args.file)))
        return 0
    w = Wingman(args.port)
    if args.command == "status": out = w.status()
    elif args.command == "fit": out = w.post("/api/startup", {"action": "fit_game_window"})
    elif args.command == "retry": out = w.post("/api/startup", {"action": "retry_connection"})
    elif args.command == "pause": out = w.post("/api/startup", {"action": "pause_manual_actions", "source": "cli"})
    elif args.command == "closemap": out = w.post("/api/startup", {"action": "close_map"})
    elif args.command == "enable": out = w.enable()
    elif args.command == "shot": out = w.shot(args.path, args.crop)
    elif args.command == "resources": out = w.resources(args.names)
    elif args.command == "repair": out = w.repair(args.state)
    elif args.command == "restock": out = w.restock(args.state)
    elif args.command == "handover": out = w.handover(args.state)
    elif args.command == "switch": out = w.switch(args.activity)
    elif args.command == "jump": out = w.jump(args.sector)
    elif args.command == "stop": out = {k: v for k, v in w.stop(args.routine).items() if k != "state"}
    else:
        steps = None
        if args.steps:
            text = Path(args.steps[1:]).read_text(encoding="utf-8") if args.steps.startswith("@") else args.steps
            steps = json.loads(text)
        ops = None
        if args.ops:
            text = Path(args.ops[1:]).read_text(encoding="utf-8") if args.ops.startswith("@") else args.ops
            ops = json.loads(text)
        out = w.start(args.routine, args.resources, args.targets, args.prey, args.max_hp, args.ship, args.sector, steps, ops, args.stay_docked, args.undock)
        deadline = time.monotonic()+args.wait
        while out.get("accepted") and time.monotonic() < deadline:
            time.sleep(.5)
            r = w.status()["routines"].get(args.routine, {})
            # A routine is briefly "arming" (not yet active) before its first input.
            if not r.get("active") and r.get("state") not in ("arming", "active", "stopping"):
                out = {"accepted": True, "finished": r}; break
        if "state" in out:  # the full dashboard state; the reason is enough here
            out = {k: out[k] for k in ("accepted", "reason")}
    json.dump(out, sys.stdout, indent=1, default=str); print()
    return 0 if out.get("accepted", True) is not False else 1


if __name__ == "__main__":
    sys.exit(main())
