"""NPC fight loop on squad targets: select a squadmate's target, weapons on while it lives.

The game no longer selects the next enemy on X, so targets come from the squad: each
squadmate with a target shows a crosshair button by their squad card, and clicking it
selects that same target. The loop reads the buttons from a fresh image and clicks them
in squad order, judging the target card after each click, and fights the first target
within `max_range` that is not an asteroid; the remaining squadmates are not tried. Each
next button is clicked only if the image judged after the previous click still shows it,
since a click on empty space would steer the ship.

Weapons stay on for the whole target (the user: "we should not be flipping weapons off
after every single firing"). G (guns and lasers) and F (rockets) are toggles, so the
loop reads their state off the weapon slots' white outline (`weapon_slots`) and presses
a key only to change it: on when a target is chosen or the game dropped it mid-fight,
off only when a target is given up alive (no damage for `stall_seconds`, out of range,
HP unreadable, switched) or the run ends. A target that dies stops the weapons in the
game itself; nothing is pressed then. Which slots are guns and which rockets comes from
the loadout read at the start (`gun_slots`, `rocket_slots`); without it the loop keeps
its own on/off record of each toggle.

After a target is given up without dying the next pass starts at the squadmate after
it, so one undamageable target cannot hold the loop. The shared auto-repair
(`auto_repair.py`) runs on every look when its switch is on.

Every key and click waits a random `gap` (default 100-500 ms) after the previous input.
The native dispatcher requires the exact game window in the foreground for every input;
stop, F8 pause, focus loss or a refused key end the loop, and a stop still lets the
off-press of each weapon that is on through.
"""
from collections.abc import Mapping
import math
from pathlib import Path
import random
import time

from . import event_log
from .artifacts import plain
from .auto_repair import AutoRepair
from .combat_log import RewardLog
from .diagnostics import DiagnosticRun, _write_json
from .input import RecordingInputBackend


KEYS = ("G", "F")
# A target given up without dying: weapons off, and the next pass starts after its squadmate.
ROTATE_AFTER = ("no_damage", "unreadable", "out_of_range")


def _window(value, name, low, high):
    if (not isinstance(value, (tuple, list)) or len(value) != 2
            or any(type(v) not in (int, float) or not math.isfinite(v) for v in value)
            or not low <= value[0] <= value[1] <= high):
        raise ValueError(name)
    return float(value[0]), float(value[1])


def run_npc_fight(output, *, dispatcher_factory, configuration, profile, frame_size,
                  cancel_file, observe, scope="native", gap=(.1, .5), delay=(1., 2.), rng=None,
                  delivery_timeout=1.5, guns_state=None, frame=None, gun_slots=(), rocket_slots=(),
                  max_range=2500, confirm_timeout=1.5, settle=.15, stall_seconds=8.,
                  stats_directory=None, repair_enabled=lambda: True, repair_at=1000, repair_wait=60.,
                  focused=None, focus_wait=300.):
    """Fight squadmates' targets until canceled; `gap` s before each input, `delay` s between looks."""
    gap_lo, gap_hi = _window(gap, "gap", .05, 5)
    lo, hi = _window(delay, "delay", .2, 10)
    if type(max_range) not in (int, float) or not 0 < max_range <= 20000:
        raise ValueError("max_range")
    if scope not in ("native", "synthetic"):
        raise ValueError("scope")
    if observe is None:
        raise ValueError("squad_selector_needs_observation")
    cancel_path = Path(cancel_file).resolve()
    rewards = RewardLog(Path(output).parent)  # beside the run's own folder, which starts empty
    frame = rewards.tapped(frame)
    rng = rng or random.Random()
    groups = {"G": tuple(gun_slots), "F": tuple(rocket_slots)}
    diagnostic = DiagnosticRun(output, mode=scope + "_npc_fight_loop",
        configuration={**configuration, "keys": list(KEYS), "gap_seconds": [gap_lo, gap_hi],
                       "delay_seconds": [lo, hi], "cancel_file": str(cancel_path),
                       "max_range": max_range, "gun_slots": list(gun_slots), "rocket_slots": list(rocket_slots)},
        frame_capacity=1, max_frames=1)
    backend = RecordingInputBackend(session_id="npc-" + diagnostic.journal.run_id,
        layout_id=profile, width=frame_size[0], height=frame_size[1], journal=diagnostic.journal)
    dispatcher = None
    shutdown, error = {}, None
    result = {"state": "blocked", "reason": "not_started", "cycles": 0,
              "presses": {key: 0 for key in KEYS}, "clicks": 0,
              "guns_left_on": False, "rockets_left_on": False, "cancel_requested": False,
              "fired": 0, "skipped": {}, "last_target": None, "kills": 0, "outcomes": {},
              "engaged": None, "last_outcome": None, "repairs": 0, "weapons": None,
              "unverified": ["target_kind", "target_hostility", "hits", "kills"]}

    from .npc_stats import RunRecorder
    recorder = RunRecorder(stats_directory, diagnostic.journal.run_id) if stats_directory else None
    started = time.monotonic()
    repair = AutoRepair(enabled=repair_enabled, at=repair_at, wait=repair_wait)

    def counters():
        return {"kills": result["kills"], "bursts": result["cycles"], "engaged": result["fired"],
                "skipped": sum(result["skipped"].values())}

    def canceled():
        try:
            return cancel_path.exists()
        except OSError:
            return True

    weapons_on = set()   # toggles this loop believes on (G guns, F rockets)
    guns_state = guns_state if guns_state is not None else {}
    guns_state["on"] = False
    last_input = [started]
    # A weapon that is on may still be switched off once a stop arrives.
    backend.set_delivery_contract(lambda record: (record.key in KEYS or record.kind == "mouse_click")
        and (not canceled() or record.key in weapons_on))

    def wait(seconds):
        """Sleep in short steps; True when the loop must end."""
        until = time.monotonic() + seconds
        while (remaining := until - time.monotonic()) > 0:
            if canceled() or dispatcher.error:
                return True
            time.sleep(min(.05, remaining))
        return canceled() or bool(dispatcher.error)

    def delivered(first, last, label):
        """When `last` was delivered, once `first` was injected; raises otherwise."""
        deadline = time.monotonic() + delivery_timeout
        while time.monotonic() < deadline:
            done = {row.request_sequence: row for row in dispatcher.deliveries()}
            if dispatcher.error:
                raise RuntimeError(dispatcher.error)
            if first.sequence in done and last.sequence in done:
                if done[first.sequence].outcome != "injected":
                    raise RuntimeError(f"{label}_not_delivered: {done[first.sequence].outcome}")
                last_input[0] = done[last.sequence].at
                return last_input[0]
            time.sleep(.01)
        raise RuntimeError(f"{label}_delivery_timeout")

    def in_front(cleanup=False):
        """Inputs and captures need the game in front: `focused()` brings it back when it can.
        Live, a lost focus ended the run ("Target window is not foreground")."""
        if focused is None or focused():
            return
        until = time.monotonic() + focus_wait
        while time.monotonic() < until and (cleanup or not canceled()):
            diagnostic.update_execution(phase="fighting", processing="Bringing the game back to the front")
            time.sleep(.5)
            if focused():
                time.sleep(.5)  # let the window settle in front before input
                return
        if not canceled() and not cleanup:
            raise RuntimeError("game_window_not_in_front")

    def pace():
        """A random gap since the previous input; short, so a stop waits it out."""
        time.sleep(max(0., last_input[0] + rng.uniform(gap_lo, gap_hi) - time.monotonic()))
        in_front(cleanup=bool(weapons_on) and canceled())

    def press(key):
        pace()
        down, up = backend.press_key(key, reason="npc_fight_" + key.lower())
        at = delivered(down, up, key)
        result["presses"][key] += 1
        return at

    def click(point, reason="npc_fight_squad_target"):
        pace()
        record = backend.click_mouse(int(point[0]), int(point[1]), reason=reason)
        at = delivered(record, record, "squad_click" if reason == "npc_fight_squad_target" else reason)
        result["clicks"] += 1
        return at

    def fresh(after):
        """The first healthy observation captured after `after`; never an older one."""
        deadline = time.monotonic() + confirm_timeout
        while time.monotonic() < deadline:
            if canceled():
                return "stopped"
            try:
                snapshot = observe()
            except Exception:
                snapshot = None
            if snapshot is not None and snapshot.healthy and snapshot.acquired_at > after + settle:
                return snapshot
            time.sleep(.05)
        return None

    def field(snapshot, name):
        value = snapshot.fields.get(name)
        return value.value if value and value.valid and value.observed_at == snapshot.acquired_at else None

    def card(snapshot):
        value = field(snapshot, "selected_target")
        return dict(value) if isinstance(value, Mapping) else None  # snapshots hold read-only proxies

    def scale_of(snapshot):
        value = field(snapshot, "hud_scale") if snapshot not in (None, "stopped") else None
        return value.get("scale") if isinstance(value, Mapping) else None

    def rescaled(snapshot):
        layout = field(snapshot, "hud_layout")
        return isinstance(layout, Mapping) and layout.get("status") == "mismatch"

    def squad(snapshot):
        """Squadmates' target buttons in this image, or None when the panel is unreadable."""
        value = field(snapshot, "squad_targets")
        if not isinstance(value, Mapping) or value.get("reason"):
            return None
        return [dict(button) for button in value.get("buttons", ())]

    def firing(snapshot):
        """Per key, whether its weapons fire: the slots' white outline in a fresh capture, else
        this loop's own record (no loadout or no capture)."""
        state = {key: key in weapons_on for key in KEYS}
        if frame is None or not any(groups.values()):
            return state
        in_front(cleanup=canceled())
        image = frame()
        if image is None:
            return state
        from .weapon_slots import slot_states
        slots = slot_states(image, scale_of(snapshot) or image.size[1] / 1658)  # 2160 px at the 1.3025 4K HUD
        for key, keys in groups.items():
            if keys:
                state[key] = any(slots.get(slot, {}).get("active") for slot in keys)
        result["weapons"] = dict(state)
        return state

    def weapons(snapshot, on):
        """Press G and F only where their state differs from `on`; the presses made."""
        state, pressed = firing(snapshot), []
        for key in KEYS:
            if on and state[key] or not on and not state[key]:
                if on:
                    weapons_on.add(key)
                else:
                    weapons_on.discard(key)
                continue
            if on:
                if canceled():
                    break
                weapons_on.add(key)
            press(key)
            pressed.append(key)
            if not on:
                weapons_on.discard(key)
        guns_state["on"] = bool(weapons_on)
        return pressed

    def repair_check(snapshot):
        if snapshot in (None, "stopped"):
            return
        if repair.check(hull=field(snapshot, "hull_current"), maximum=field(snapshot, "hull_max"),
                        scale=scale_of(snapshot), size=lambda: frame_size, now=time.monotonic(),
                        click=lambda x, y: click((x, y), "npc_fight_repair"), decide=lambda kind, **detail: None):
            result["repairs"] = repair.count

    def confirm(after):
        """Judge the first healthy image captured after selecting; also return that image."""
        snapshot = fresh(after)
        if snapshot == "stopped":
            return {"fire": False, "reason": "stopped"}, None
        if snapshot is None:
            return {"fire": False, "reason": "no_fresh_image"}, None
        return judge_selection(snapshot), snapshot

    def judge_selection(snapshot):
        target = card(snapshot) or {}
        distance, asteroid = field(snapshot, "distance"), field(snapshot, "asteroid_selected")
        distance = distance if distance is not None else target.get("distance")
        row = {"sequence": snapshot.sequence, "distance": distance, "hp": target.get("current_hp"),
               "max_hp": target.get("max_hp"), "card": "selected_target" in snapshot.fields}
        if asteroid is True or target.get("kind") == "asteroid":
            return {**row, "fire": False, "reason": "asteroid_selected"}
        if type(distance) not in (int, float) or not distance > 0:
            # A rescaled in-game HUD hides every reading; say so, not "no target".
            if rescaled(snapshot):
                return {**row, "fire": False, "reason": "hud_layout_mismatch"}
            return {**row, "fire": False, "reason": "no_target"}
        if distance > max_range:
            return {**row, "fire": False, "reason": "out_of_range"}
        if target.get("current_hp") == 0:
            return {**row, "fire": False, "reason": "dead"}  # a squadmate's button can outlive its kill
        return {**row, "fire": True, "reason": "target_in_range"}

    def pick_squad_target(snapshot, resume_after):
        """Click squadmates' target buttons in squad order until one target is in range."""
        if snapshot == "stopped":
            return {"fire": False, "reason": "stopped"}, None
        if snapshot is None:
            return {"fire": False, "reason": "no_fresh_image"}, None
        buttons = squad(snapshot)
        if buttons is None:
            return {"fire": False, "reason": "hud_layout_mismatch" if rescaled(snapshot) else "squad_unreadable"}, None
        if not buttons:
            return {"fire": False, "reason": "no_squad_targets"}, None
        publish("check")
        order = sorted(button["slot"] for button in buttons)
        if resume_after is not None:
            order = [slot for slot in order if slot > resume_after] + [slot for slot in order if slot <= resume_after]
        tried = []
        for slot in order:
            # Click only a button the newest judged image still shows.
            button = next((b for b in squad(snapshot) or () if b["slot"] == slot), None)
            if button is None:
                tried.append({"slot": slot, "reason": "button_gone"})
                continue
            if canceled():
                return {"fire": False, "reason": "stopped"}, None
            verdict, judged = confirm(click(button["point"]))
            verdict = {**verdict, "slot": slot}
            if verdict["fire"] or verdict["reason"] == "stopped":
                return {**verdict, "tried": tried}, judged
            tried.append({"slot": slot, "reason": verdict["reason"], "distance": verdict.get("distance")})
            if judged is None:
                break  # no newer image to check the remaining buttons on
            snapshot = judged
        return {"fire": False, "reason": "no_squad_target_in_range", "card": False, "tried": tried,
                "distance": tried[-1].get("distance") if tried else None}, None

    def judge(snapshot, engaged):
        """Keep fighting one target while its HP drops; otherwise say why to move on."""
        now = time.monotonic()
        stalled = now - engaged["drop_at"] > stall_seconds
        if snapshot is None:
            engaged["unreadable"] += 1
            return "unreadable" if engaged["unreadable"] >= 4 else "no_damage" if stalled else "keep"
        target = card(snapshot) or {}
        distance = target.get("distance") if target.get("distance") is not None else field(snapshot, "distance")
        if target.get("present") is not True and distance is None:
            return "gone"
        if target.get("kind") == "asteroid":
            return "switched"
        if distance is not None and distance > max_range:
            return "out_of_range"
        hp, maximum = target.get("current_hp"), target.get("max_hp")
        if hp is None or maximum is None:
            engaged["unreadable"] += 1
            limit = 2 if engaged["max"] is None else 4
            return "unreadable" if engaged["unreadable"] >= limit else "no_damage" if stalled else "keep"
        engaged["unreadable"] = 0
        engaged["hp"] = hp
        if engaged["max"] is None:
            engaged.update(max=maximum, best=hp, drop_at=now)
        elif maximum != engaged["max"]:
            return "switched"
        if hp == 0:
            return "killed"
        if hp < engaged["best"]:
            engaged.update(best=hp, drop_at=now)
        return "no_damage" if now - engaged["drop_at"] > stall_seconds else "keep"

    logged = {"step": None, "reason": None}

    def publish(step, verdict=None):
        """One status update per step, so no field is wiped by a later one."""
        if step != logged["step"]:
            event_log.emit("npc_fight", "state", state=step, previous=logged["step"])
            logged["step"] = step
        if verdict is not None and (verdict.get("fire") or verdict.get("reason") != logged["reason"]):
            # Each target fired at, and each change of why nothing was: not every empty pass.
            event_log.emit("npc_fight", "decision", decision="fire" if verdict.get("fire") else verdict.get("reason"),
                           distance=verdict.get("distance"), hp=verdict.get("hp"), slot=verdict.get("slot"))
            logged["reason"] = verdict.get("reason")
        if verdict is not None:
            result["last_target"] = verdict
        last = result["last_target"]
        where = f"{int(last['distance']):,} m · " if last and last.get("distance") else ""
        what = "" if not last else "fired" if last["fire"] else {"no_target": "no target",
            "out_of_range": "out of range", "asteroid_selected": "asteroid, skipped",
            "no_fresh_image": "no fresh image",
            "hud_layout_mismatch": "HUD scale changed, restore it in the game",
            "no_squad_targets": "no squadmate has a target", "squad_unreadable": "squad panel unreadable",
            "no_squad_target_in_range": "no squad target in range"}.get(last["reason"], last["reason"])
        skipped = sum(result["skipped"].values())
        diagnostic.update_execution(phase="fighting", processing=f"Last: {where}{what}" if last else None,
            loop={"step": step, "cycles": result["cycles"], "fired": result["fired"], "skipped": skipped,
                  "checked": True, "last": last,
                  "gap_ms": [round(gap_lo * 1000), round(gap_hi * 1000)], "pause_s": [lo, hi],
                  "max_range": max_range, "kills": result["kills"], "bursts": result["cycles"],
                  "selector": "squad", "clicks": result["clicks"], "weapons": result["weapons"],
                  "engaged": result["engaged"], "last_outcome": result["last_outcome"],
                  "repairs": result["repairs"],
                  "stall_s": stall_seconds, "run_seconds": round(time.monotonic() - started, 1),
                  "engaged_targets": result["fired"]})
        if recorder:
            recorder.record(counters())

    try:
        diagnostic.attach(worker=None, store=None, coordinator=None, backend=backend)
        dispatcher = dispatcher_factory(backend, diagnostic.journal)
        diagnostic.attach_dispatcher(dispatcher)
        dispatcher.start()
        if frame is not None:
            rewards.switch(frame, lambda x, y: click((x, y), "combat_log_tab"))
        resume_after = None
        from .ship import HudWatch
        hud = HudWatch()
        while not canceled():
            publish("select")
            snapshot = fresh(max(last_input[0], time.monotonic() - 1.))
            if snapshot == "stopped":
                break
            lost = hud.check(snapshot if snapshot is not None else observe(), frame)
            if lost:
                # The game is gone (disconnected, or no HUD for a minute): an auto stop with its cause.
                event_log.emit("npc_fight", "decision", decision="game_lost", reason=lost)
                result.update(state="recorded", reason=lost)
                break
            repair_check(snapshot)
            verdict, judged = pick_squad_target(snapshot, resume_after)
            if verdict["reason"] == "stopped":
                break
            if not verdict["fire"]:
                result["skipped"][verdict["reason"]] = result["skipped"].get(verdict["reason"], 0) + 1
                publish("pause", verdict)
                if wait(rng.uniform(lo, hi)):
                    break
                continue
            result["fired"] += 1
            publish("fire", verdict)
            if weapons(judged, on=True):
                result["cycles"] += 1
            engaged = {"max": verdict["max_hp"], "best": verdict["hp"], "hp": verdict["hp"],
                       "drop_at": time.monotonic(), "unreadable": 0}
            if engaged["best"] is None:
                engaged["max"] = None
            stop = False
            while True:
                result["engaged"] = dict(engaged)
                publish("watch")
                if wait(rng.uniform(lo, hi)):
                    stop = True
                    break
                snapshot = fresh(time.monotonic() - settle - .05)
                if snapshot == "stopped":
                    stop = True
                    break
                repair_check(snapshot)
                outcome = judge(snapshot, engaged)
                result["engaged"] = dict(engaged)
                if outcome == "keep":
                    # The game may drop a toggle (a target switch, a reload): back on if so.
                    if weapons(snapshot, on=True):
                        result["cycles"] += 1
                    continue
                result["outcomes"][outcome] = result["outcomes"].get(outcome, 0) + 1
                if outcome == "killed" or outcome == "gone" and engaged["max"] is not None \
                        and engaged["best"] is not None and engaged["best"] < engaged["max"]:
                    result["kills"] += 1
                result["last_outcome"] = outcome
                if outcome in ("killed", "gone"):
                    # The game stops weapons whose target died; nothing to press.
                    state = firing(snapshot) if frame is not None and any(groups.values()) else {}
                    weapons_on.intersection_update(key for key, on in state.items() if on)
                    guns_state["on"] = bool(weapons_on)
                else:
                    weapons(snapshot, on=False)  # given up alive: they would keep firing at it
                resume_after = verdict.get("slot") if outcome in ROTATE_AFTER else None
                break
            result["engaged"] = None
            if stop:
                break
        if dispatcher.error:
            raise RuntimeError(dispatcher.error)
        if not str(result["reason"]).startswith(("hud_lost", "game_disconnected")):
            result.update(state="recorded", reason="stopped" if canceled() else "finished")
    except Exception as exc:
        error = f"{type(exc).__name__}: {exc}"
        result.update(state="blocked", reason=error)
        event_log.error("npc_fight", "error", exc, state=logged["step"])
    finally:
        if dispatcher and weapons_on:
            try:
                weapons(None, on=False)  # a stop still switches off what is on
            except Exception as exc:
                error = error or f"weapons_off_failure: {type(exc).__name__}: {exc}"
        # Recorded so the panel can say a weapon may still be firing.
        result["guns_left_on"] = "G" in weapons_on
        result["rockets_left_on"] = "F" in weapons_on
        if dispatcher:
            try:
                shutdown["dispatcher"] = dispatcher.stop(2)
            except Exception as exc:
                shutdown["dispatcher"] = False
                error = error or f"dispatcher_stop_failure: {type(exc).__name__}: {exc}"
        else:
            shutdown["dispatcher"] = True
        try:
            backend.cancel(reason="npc_fight_finished")
            backend.flush_journal()
        except Exception as exc:
            error = error or f"input_cancel_failure: {type(exc).__name__}: {exc}"
        shutdown["input_idle"] = not backend.pending_requests and not backend.held_keys
        shutdown["recognition"] = shutdown["source"] = True  # this loop owns neither
    result["cancel_requested"], result["rewards"] = canceled(), rewards.summary(frame)
    if recorder:
        recorder.record(counters(), force=True, ended=True)
        result["stats_error"] = recorder.error
    report = diagnostic.close(shutdown=shutdown, result=result, error=error)
    report["result"] = plain(result)
    _write_json(diagnostic.directory / "report.json", report)
    return {**result, "run_id": diagnostic.journal.run_id, "shutdown": shutdown,
            "complete_diagnostics": report["complete_diagnostics"]}
