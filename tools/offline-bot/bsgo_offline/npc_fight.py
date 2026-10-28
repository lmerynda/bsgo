"""Experimental NPC fight loop: select a target, guns (G) and rockets (F) on, then both off.

Every key and click waits a random `gap` (default 100-500 ms) after the
previous input, so no two inputs follow at a fixed rhythm.

The game no longer selects the next enemy on X, so by default (`selector="squad"`)
targets come from the squad: each squadmate with a target shows a crosshair
button by their squad card, and clicking it selects that same target. The loop
reads the buttons from a fresh image and clicks them in squad order, judging the
target card after each click, and fires at the first target within `max_range`
that is not an asteroid; the remaining squadmates are not tried. Each next
button is clicked only if the image judged after the previous click still shows
it, since a click on empty space would steer the ship. After a target is given
up without dying (no damage, unreadable, out of range) the next pass starts at
the squadmate after it, so one undamageable target cannot hold the loop.

`selector="x"` keeps the older loop that presses X for the next enemy instead.
Toggling the guns per burst fires them fresh at each target. With a target-card
reader in the feed, the loop then stays on that target, bursting every 1-2 s
while its HP keeps dropping, and presses X only once it dies, disappears,
switches, leaves range, stops taking damage for `stall_seconds`, or its HP stays
unreadable. Without a card reader the X loop bursts once per X.
With an observation feed, each X is followed by a check of an image captured
after it: G fires only when a target card shows a readable distance within
`max_range` and the target is not an asteroid. NPCs and players are not told
apart; the game decides what X selects.

No image recognition gates this loop. It is a supervised experiment for a safe
spot: the game decides what X selects and what G fires at. The native
dispatcher still requires the exact game window in the foreground for every
key, and stop, F8 pause, focus loss or a refused key end the loop before the
next press. G and F are toggles: a stop once either is on skips any further
on press but still sends the off press of each, so a stop never leaves them on.
"""
from collections.abc import Mapping
import math
from pathlib import Path
import random
import time

from .artifacts import plain
from .diagnostics import DiagnosticRun, _write_json
from .input import RecordingInputBackend


KEYS = ("X", "G", "F")
SELECTORS = ("squad", "x")
# A target given up without dying: the next pass starts after its squadmate.
ROTATE_AFTER = ("no_damage", "unreadable", "out_of_range")


def _window(value, name, low, high):
    if (not isinstance(value, (tuple, list)) or len(value) != 2
            or any(type(v) not in (int, float) or not math.isfinite(v) for v in value)
            or not low <= value[0] <= value[1] <= high):
        raise ValueError(name)
    return float(value[0]), float(value[1])


def run_npc_fight(output, *, dispatcher_factory, configuration, profile, frame_size,
                  cancel_file, scope="native", gap=(.1, .5), delay=(1., 2.), max_cycles=None,
                  rng=None, delivery_timeout=1.5, on_cycle=None, guns_state=None,
                  observe=None, max_range=2500, confirm_timeout=1.5, settle=.15, stall_seconds=8.,
                  stats_directory=None, selector="squad"):
    """Repeat: select a target, G, F, G, pause `delay` s until canceled; `gap` s before each input."""
    gap_lo, gap_hi = _window(gap, "gap", .05, 5)
    lo, hi = _window(delay, "delay", .2, 10)
    if type(max_range) not in (int, float) or not 0 < max_range <= 20000:
        raise ValueError("max_range")
    if scope not in ("native", "synthetic"):
        raise ValueError("scope")
    if max_cycles is not None and (type(max_cycles) is not int or max_cycles < 1):
        raise ValueError("max_cycles")
    if selector not in SELECTORS:
        raise ValueError("selector")
    if selector == "squad" and observe is None:
        raise ValueError("squad_selector_needs_observation")
    cancel_path = Path(cancel_file).resolve()
    rng = rng or random.Random()
    diagnostic = DiagnosticRun(output, mode=scope + "_npc_fight_loop",
        configuration={**configuration, "keys": list(KEYS), "gap_seconds": [gap_lo, gap_hi],
                       "delay_seconds": [lo, hi],
                       "max_cycles": max_cycles, "cancel_file": str(cancel_path),
                       "recognition_gated": observe is not None, "max_range": max_range,
                       "selector": selector},
        frame_capacity=1, max_frames=1)
    backend = RecordingInputBackend(session_id="npc-" + diagnostic.journal.run_id,
        layout_id=profile, width=frame_size[0], height=frame_size[1], journal=diagnostic.journal)
    dispatcher = None
    shutdown, error = {}, None
    result = {"state": "blocked", "reason": "not_started", "cycles": 0,
              "presses": {key: 0 for key in KEYS}, "clicks": 0, "selector": selector,
              "guns_left_on": False, "cancel_requested": False,
              "fired": 0, "skipped": {}, "last_target": None, "kills": 0, "outcomes": {},
              "engaged": None, "last_outcome": None,
              "unverified": ["target_kind", "target_hostility", "hits", "kills", "rewards"]}

    from .npc_stats import RunRecorder
    recorder = RunRecorder(stats_directory, diagnostic.journal.run_id) if stats_directory else None
    started = time.monotonic()

    def counters():
        return {"kills": result["kills"], "bursts": result["cycles"], "engaged": result["fired"],
                "skipped": sum(result["skipped"].values())}

    def canceled():
        try:
            return cancel_path.exists()
        except OSError:
            return True

    weapons_on = set()   # toggled on (G guns, F rockets) and not yet off
    guns_state = guns_state if guns_state is not None else {}
    guns_state["on"] = False
    last_input = [started]
    # After G turned the guns on, the off G is allowed even once a stop arrives.
    backend.set_delivery_contract(lambda record: (record.key in KEYS
        or selector == "squad" and record.kind == "mouse_click")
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

    def pace():
        """A random gap since the previous input; short, so a stop waits it out."""
        time.sleep(max(0., last_input[0] + rng.uniform(gap_lo, gap_hi) - time.monotonic()))

    def press(key, *, paced=False):
        if not paced:
            pace()
        down, up = backend.press_key(key, reason="npc_fight_" + key.lower())
        at = delivered(down, up, key)
        result["presses"][key] += 1
        return at

    def click(point):
        pace()
        record = backend.click_mouse(int(point[0]), int(point[1]), reason="npc_fight_squad_target")
        at = delivered(record, record, "squad_click")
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
        """The selected-target card reading, or None where this feed has no card reader."""
        value = field(snapshot, "selected_target")
        return dict(value) if isinstance(value, Mapping) else None  # snapshots hold read-only proxies

    def rescaled(snapshot):
        layout = field(snapshot, "hud_layout")
        return isinstance(layout, Mapping) and layout.get("status") == "mismatch"

    def squad(snapshot):
        """Squadmates' target buttons in this image, or None when the panel is unreadable."""
        value = field(snapshot, "squad_targets")
        if not isinstance(value, Mapping) or value.get("reason"):
            return None
        return [dict(button) for button in value.get("buttons", ())]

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
        return {**row, "fire": True, "reason": "target_in_range"}

    def pick_squad_target(resume_after):
        """Click squadmates' target buttons in squad order until one target is in range."""
        snapshot = fresh(max(last_input[0], time.monotonic() - 1.))
        if snapshot == "stopped":
            return {"fire": False, "reason": "stopped"}
        if snapshot is None:
            return {"fire": False, "reason": "no_fresh_image"}
        buttons = squad(snapshot)
        if buttons is None:
            return {"fire": False, "reason": "hud_layout_mismatch" if rescaled(snapshot) else "squad_unreadable"}
        if not buttons:
            return {"fire": False, "reason": "no_squad_targets"}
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
                return {"fire": False, "reason": "stopped"}
            verdict, judged = confirm(click(button["point"]))
            verdict = {**verdict, "slot": slot}
            if verdict["fire"] or verdict["reason"] == "stopped":
                return {**verdict, "tried": tried}
            tried.append({"slot": slot, "reason": verdict["reason"], "distance": verdict.get("distance")})
            if judged is None:
                break  # no newer image to check the remaining buttons on
            snapshot = judged
        return {"fire": False, "reason": "no_squad_target_in_range", "card": False, "tried": tried,
                "distance": tried[-1].get("distance") if tried else None}

    def judge(snapshot, engaged):
        """Keep firing at one target while its HP drops; otherwise say why to move on."""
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
            # Never seen this target's HP: fall back to one burst per X quickly.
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

    def publish(step, verdict=None):
        """One status update per step, so no field is wiped by a later one."""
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
                  "checked": observe is not None, "last": last,
                  "gap_ms": [round(gap_lo * 1000), round(gap_hi * 1000)], "pause_s": [lo, hi],
                  "max_range": max_range, "kills": result["kills"], "bursts": result["cycles"],
                  "selector": selector, "clicks": result["clicks"],
                  "engaged": result["engaged"], "last_outcome": result["last_outcome"],
                  "stall_s": stall_seconds, "run_seconds": round(time.monotonic() - started, 1),
                  "engaged_targets": result["fired"]})
        if recorder:
            recorder.record(counters())

    try:
        diagnostic.attach(worker=None, store=None, coordinator=None, backend=backend)
        dispatcher = dispatcher_factory(backend, diagnostic.journal)
        diagnostic.attach_dispatcher(dispatcher)
        dispatcher.start()
        def burst():
            """G on, F on, G off, F off. True when the cycle limit is reached."""
            toggled = []   # on presses that were delivered
            weapons_on.add("G")
            guns_state["on"] = True
            try:
                press("G")
                toggled.append("G")
                pace()
                if not canceled():  # a stop in the gap skips the rockets
                    weapons_on.add("F")
                    press("F", paced=True)
                    toggled.append("F")
            finally:
                # Each toggle that went on goes off, also after a stop or a refused key;
                # one whose on press was refused is not pressed again.
                weapons_on.intersection_update(toggled)
                for key in toggled:
                    ended = press(key)
                    weapons_on.discard(key)
            guns_state["on"] = False
            result["cycles"] += 1
            if on_cycle:
                on_cycle(result["cycles"])
            return ended, max_cycles is not None and result["cycles"] >= max_cycles

        done = False
        resume_after = None
        while not canceled() and not done:
            publish("select")
            verdict = None
            if selector == "squad":
                verdict = pick_squad_target(resume_after)
            else:
                x_at = press("X")
                if canceled():
                    break
                if observe is not None:
                    publish("check")
                    verdict, _ = confirm(x_at)
            if verdict is not None:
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
            else:
                publish("fire")
            ended, done = burst()
            if not done and verdict is not None and verdict["card"]:
                # Stay on this target while its HP drops; select again only once it is done.
                engaged = {"max": verdict["max_hp"], "best": verdict["hp"], "hp": verdict["hp"],
                           "drop_at": time.monotonic(), "unreadable": 0}
                if engaged["best"] is None:
                    engaged["max"] = None
                while True:
                    result["engaged"] = dict(engaged)
                    publish("watch")
                    if wait(rng.uniform(lo, hi)):
                        done = True
                        break
                    snapshot = fresh(ended)
                    if snapshot == "stopped":
                        done = True
                        break
                    outcome = judge(snapshot, engaged)
                    result["engaged"] = dict(engaged)
                    if outcome != "keep":
                        result["outcomes"][outcome] = result["outcomes"].get(outcome, 0) + 1
                        if outcome == "killed" or outcome == "gone" and engaged["max"] is not None \
                                and engaged["best"] is not None and engaged["best"] < engaged["max"]:
                            result["kills"] += 1
                        result["last_outcome"] = outcome
                        resume_after = verdict.get("slot") if outcome in ROTATE_AFTER else None
                        break
                    publish("fire")
                    ended, done = burst()
                    if done:
                        break
                result["engaged"] = None
                continue
            if done:
                break
            publish("pause")
            if wait(rng.uniform(lo, hi)):
                break
        if dispatcher.error:
            raise RuntimeError(dispatcher.error)
        result.update(state="recorded", reason="stopped" if canceled() else "cycle_limit_reached")
    except Exception as exc:
        error = f"{type(exc).__name__}: {exc}"
        result.update(state="blocked", reason=error)
    finally:
        # Recorded so the panel can say the guns may still be firing.
        result["guns_left_on"] = result["presses"]["G"] % 2 == 1
        result["rockets_left_on"] = result["presses"]["F"] % 2 == 1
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
    result["cancel_requested"] = canceled()
    if recorder:
        recorder.record(counters(), force=True, ended=True)
        result["stats_error"] = recorder.error
    report = diagnostic.close(shutdown=shutdown, result=result, error=error)
    report["result"] = plain(result)
    _write_json(diagnostic.directory / "report.json", report)
    return {**result, "run_id": diagnostic.journal.run_id, "shutdown": shutdown,
            "complete_diagnostics": report["complete_diagnostics"]}
