"""The activity switcher (docs/architecture/activity-switcher.md): pick what Wingman does.

An activity names its sector, its ship and its routine. `switch` stops what runs, changes to
the activity's ship at this sector's outpost (ship_change: beacon jump, dock, COMMAND, undock),
then starts the routine where the beacon jump leaves the ship, or says to fly to the farm spot.
In another sector, `travel` then jumps there hop by hop (ship first, as the user ordered: the
outpost here is in reach now, the far one may not be).

`switch` drives the dashboard's own API through a client (wingman.Wingman), so the panel's
Switch button (/api/activity, run in the dashboard) and `wingman switch` share it.

An activity with `gear_from` moves its weapons onto its ship first, docked at this sector's
outpost: each listed ship is commanded and its weapon slots cleared into the shared hold (a ship
that carries none is a no-op), then the activity's ship is commanded and filled by type
(gear.LOADOUTS). Nothing records which ship carries the gear: the switch looks. The user,
2026-11-29: gear changes are part of Switch; a run uses the ship it starts with.
"""
from threading import Lock, Thread
import time

# arrive "beacon": the routine starts where the beacon jump left the ship; "user": the user flies
# the ship to the farm spot, then starts it (F9 or the panel).
ACTIVITIES = {
    "hatir_mining": {"label": "Hatir asteroid farm", "sector": "HATIR", "ship": "Hel", "routine": "auto_mine",
                     "arrive": "beacon"},
    # The user (2026-11-24): "exrun has ok asteroid mining as well".
    "exrun_mining": {"label": "Exrun asteroid farm", "sector": "276 EXRUN", "ship": "Hel", "routine": "auto_mine",
                     "arrive": "beacon"},
    "bonamist_farm": {"label": "Bonamist farm", "sector": "51 BONAMIST", "ship": "Jormung",
                      "routine": "bonamist_farm", "arrive": "user"},
    "spectris_farm": {"label": "Spectris farm", "sector": "SPECTRIS", "ship": "Jormung", "routine": "spectris_farm",
                      "arrive": "user"},
    "gemino_farm": {"label": "Gemino farm", "sector": "227 GEMINO", "ship": "Jormung", "routine": "gemino_farm",
                    "arrive": "user", "gear_from": ("Nidhogg",)},
    # The user (2026-11-28): Hatir NPCs with the squad, Auto-fight on the Nidhogg by the outpost.
    "hatir_npc_farm": {"label": "Hatir NPC farm", "sector": "HATIR", "ship": "Nidhogg", "routine": "npc_fight",
                       "arrive": "user", "gear_from": ("Jormung",)},
}


def switch(client, activity, report=None, ship_seconds=420., travel_seconds=900.):
    """Stop, change ship, start: a dict with accepted, reason, steps and the user's next step."""
    plan = ACTIVITIES[activity]
    steps = []
    def step(row):
        steps.append(row)
        if report:
            report(list(steps))
    owner = client.running()
    if owner:
        stopped = client.stop(owner)
        step({"stop": owner, "accepted": stopped.get("accepted"), "reason": stopped.get("reason")})
        if client.wait(owner, 60) is None:
            return {"accepted": False, "reason": "previous_routine_did_not_stop", "steps": steps}
    moved = False
    for row in move_gear(client, plan, gear_seconds=ship_seconds):
        step(row)
        moved = True
        if row.get("accepted") is False or row.get("failed"):
            return {"accepted": False, "reason": row.get("reason") or "gear_move_failed", "steps": steps}
    # After a gear move the activity's ship is commanded already: only undock it.
    started = (client.start("ship_change", ship=None, undock=True) if moved
               else client.start("ship_change", ship=plan["ship"]))
    step({"ship_change": plan["ship"], "accepted": started.get("accepted"), "reason": started.get("reason")})
    if not started.get("accepted"):
        return {"accepted": False, "reason": started.get("reason"), "steps": steps}
    result = (client.wait("ship_change", ship_seconds) or {}).get("result") or {}
    # The panel's result keeps the routine's own fields under probe_evidence.
    result = {**(result.get("probe_evidence") or {}), **{k: v for k, v in result.items() if v is not None}}
    step({"ship_changed": result.get("reason"), "sector": result.get("sector")})
    if result.get("reason") not in ("ship_changed", "ship_already"):
        return {"accepted": False, "reason": result.get("reason") or "ship_change_unfinished", "steps": steps}
    from .galaxy_map import same_sector
    if not same_sector(result.get("sector"), plan["sector"]):
        started = client.start("travel", sector=plan["sector"])
        step({"travel": plan["sector"], "accepted": started.get("accepted"), "reason": started.get("reason")})
        if not started.get("accepted"):
            return {"accepted": False, "reason": started.get("reason"), "steps": steps}
        travel = (client.wait("travel", travel_seconds) or {}).get("result") or {}
        travel = {**(travel.get("probe_evidence") or {}), **{k: v for k, v in travel.items() if v is not None}}
        step({"travelled": travel.get("reason"), "hops": [hop.get("to") for hop in travel.get("hops") or ()]})
        if travel.get("reason") != "arrived":
            return {"accepted": False, "reason": travel.get("reason") or "travel_unfinished", "steps": steps}
    if plan["arrive"] == "user":
        return {"accepted": True, "reason": "fly_to_the_spot", "steps": steps,
                "next": f"fly the {plan['ship']} to the farm spot, then press F9"}
    out = client.start(plan["routine"])
    step({"start": plan["routine"], "accepted": out.get("accepted"), "reason": out.get("reason")})
    return {"accepted": bool(out.get("accepted")), "reason": out.get("reason"), "steps": steps}


def _finished(client, routine, seconds):
    result = (client.wait(routine, seconds) or {}).get("result") or {}
    return {**(result.get("probe_evidence") or {}), **{k: v for k, v in result.items() if v is not None}}


def move_gear(client, plan, gear_seconds=420.):
    """Rows, one per step, of moving the activity's weapons from `gear_from` onto its ship (none
    without `gear_from`). A row with failed=True (or accepted=False) ends the switch."""
    from .gear import LOADOUTS, SLOTS
    if not plan.get("gear_from"):
        return
    def command(ship):
        started = client.start("ship_change", ship=ship, stay=True)
        if not started.get("accepted"):
            return {"command": ship, "accepted": False, "reason": started.get("reason")}
        reason = _finished(client, "ship_change", gear_seconds).get("reason")
        return {"command": ship, "reason": reason, "failed": reason != "ship_changed_docked"}
    def gear(ship, ops):
        started = client.start("gear_change", ship=ship, ops=ops)
        if not started.get("accepted"):
            return {"gear": ship, "accepted": False, "reason": started.get("reason")}
        result = _finished(client, "gear_change", gear_seconds)
        return {"gear": ship, "done": result.get("done"), "reason": result.get("reason"),
                "failed": result.get("reason") != "gear_changed"}
    # Clears add to the carried set and only the finished fill forgets it, so a switch that stopped
    # half way (live 2026-11-29: six of the Nidhogg's eight weapons out) carries on when run again.
    for source in plan["gear_from"]:
        if source == plan["ship"]:
            continue
        clear = [{"clear": {"slots": list(SLOTS[source]), "carry": "add"}}]
        for step in (lambda: command(source), lambda: gear(source, clear)):  # each only after the last held
            row = step()
            yield row
            if row.get("failed") or row.get("accepted") is False:
                return
    row = command(plan["ship"])
    yield row
    if row.get("failed") or row.get("accepted") is False:
        return
    # Its own weapons go to the hold first (they are not carried, so they stay there): the user,
    # 2026-11-29, wants all of the moved set on it, and the Jormung kept 3 of its own in 8 slots.
    yield gear(plan["ship"], [{"clear": {"slots": list(SLOTS[plan["ship"]])}}]
               + [{"fill": {"type": kind, "slots": slots, "carried": True}} for kind, slots in LOADOUTS[plan["ship"]]]
               + [{"forget": {}}])


class ActivitySwitch:
    """The dashboard's one switch at a time (/api/activity): its progress for the panel."""
    def __init__(self, client_factory):
        self.client_factory = client_factory
        self.lock = Lock()
        self.state = {"activity": None, "running": False, "steps": [], "outcome": None}

    def snapshot(self):
        from .galaxy_map import SECTORS
        with self.lock:
            return {**self.state, "steps": list(self.state["steps"]),
                    "activities": {name: plan["label"] for name, plan in ACTIVITIES.items()},
                    "sectors": sorted(SECTORS)}

    def begin(self, activity=None, sector=None):
        """One switch (an activity) or one jump (a sector) at a time."""
        from .galaxy_map import SECTORS
        if sector is not None:
            if sector not in SECTORS:
                return {"accepted": False, "reason": "unknown_sector"}
        elif activity not in ACTIVITIES:
            return {"accepted": False, "reason": "unknown_activity"}
        with self.lock:
            if self.state["running"]:
                return {"accepted": False, "reason": "switch_in_progress"}
            self.state = {"activity": activity, "sector": sector, "running": True, "steps": [], "outcome": None,
                          "started_at": time.time()}
        Thread(target=self._run, args=(activity, sector), daemon=True, name="activity-switch").start()
        return {"accepted": True, "reason": "jumping" if sector else "switching"}

    def _run(self, activity, sector=None):
        def report(steps):
            with self.lock:
                self.state["steps"] = steps
        try:
            if sector is not None:
                report([{"travel": sector, "accepted": True, "reason": "arming"}])
                jumped = self.client_factory().jump(sector)
                outcome = {**jumped, "steps": [{"travelled": jumped.get("reason"),
                           "hops": [hop.get("to") for hop in jumped.get("hops") or ()]}]}
            else:
                outcome = switch(self.client_factory(), activity, report)
        except Exception as exc:
            outcome = {"accepted": False, "reason": f"{type(exc).__name__}: {exc}"}
        from . import event_log
        event_log.emit("activity", "switch_ended", activity=activity, sector=sector, reason=outcome.get("reason"),
                       accepted=outcome.get("accepted"))
        with self.lock:
            self.state.update(running=False, outcome=outcome, steps=outcome.get("steps", self.state["steps"]))
