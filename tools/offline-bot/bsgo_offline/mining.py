"""Auto-mine: mine scanned asteroids of the chosen resources, then scan for more.

Per target: find scanned rocks of an enabled resource by their scan colour
(visible_scan_vision.scanned_rocks), click one and confirm on the HUD that it is
an asteroid, of an enabled resource when the marker colour reads. Within
`fire_from` (1.2 km) the ship stays and fires. Farther out (up to
`max_target_distance`, 2 km) a right-click on the rock turns the ship to it,
PageUp gives full throttle, G goes on at `fire_on`
(1 km) while still moving, and PageDown comes when the range minus the coast
(v^2 / 2a with a = 2.75 m/s^2, measured live: ~160 m from 30 m/s) reaches
`stop_at` (700 m), to end 600-800 m out.
Mining is watched by the target's HP; when the asteroid is gone G goes off
(G is a toggle that stays on after a kill), and HP not falling for
`stall_seconds` gives the target up. Energy is not waited for: it comes back in the breaks.
With no target left in view, one visible scan pass scans it out to `scan_reach` (the scanner's
4 km); a view whose wanted rocks all lie past `max_target_distance` flies at once toward the one
with the most other wanted rocks around it (transit). Still none and
the stopped ship turns in place to the next view (a right-click on empty space at
the edge) and does the same there, until it has looked all around (the first
view comes back, or `turn_views` turns). Rocks are everywhere, so only then it
flies up to `roam_distance` toward a cluster of rocks picked at random
(dense_heading) and looks around again (no cluster in view: it pitches up, then down twice, looking all
around after each, and only then ends the run). `dry_seconds` without a rock, or `roam_moves` empty
moves in a row, try a far rock (transit), then the beacon jump, then a longer move on
(`move_on_distance`) toward the densest rocks; `move_ons` such moves in a row without a rock end
the run. A turn that does not change the view falls back to that move. A hull below half ends it at once; mining goes on while the
hull regenerates. A blue (player) label within `player_range`, a yellow (NPC) one within
`platform_range`, or over `hull_drop` hull lost in `hull_window` seconds, ends it too, in a
retreat with the lasers off. No flight heads to a place within `platform_range` of a yellow label.
A hull drop the combat log puts on an asteroid ("Asteroid deals 2462 damage to you") is a ram,
not a threat: the flight under way stops and mining goes on. G off and PageDown are always
allowed through, also after a stop request.
"""
from collections import Counter, deque
from pathlib import Path
import json
import math
import random
import time

from . import event_log
from .artifacts import plain
from .diagnostics import DiagnosticRun, _write_json
from .input import RecordingInputBackend
from .manual_assist import hull_ok
from .combat_log import RewardLog, rammed
from .sector import read_sector
from .selected_scan_vision import read_selected_marker
from .factions import enemy_markers
from .dialogs import dialog_shown
from .galaxy_map import beacon_point, card_shown, map_shown, sector_point
from .program import stopped_by
from . import station
from .visible_scan_vision import (card_brightness, darkest_turn_point, dense_heading, pitch_point, same_view, scanned_rocks,
                                  too_bright, turn_point, view_brightness, view_fingerprint)

RESOURCES = ("Tylium", "Water", "Titanium")
# Steps after which the ship or camera has moved: a remembered on-screen point no longer holds.
VIEW_MOVES = ("turning", "approaching", "roaming", "retreating", "jumping", "dialog_open")


class Threat(RuntimeError):
    """A hostile player near, or the hull falling fast: the ship retreats and the run ends.
    `marker`: the enemy's label {"x", "y", ...} when one was seen, to turn away from."""
    def __init__(self, reason, marker=None):
        super().__init__(reason)
        self.marker = marker


def turn_edge(size, marker):
    """Where a right-click turns the ship away from `marker`, a step at a time: empty sky near
    the view's edge on the other side (with no marker, the right). A mirror through the view's
    centre stays in front of the ship: live in Hatir, three retreats that way flew from a
    platform at 3183 m to 2703 m, then 1416 m, where it fired."""
    width, height = size
    left = marker is not None and marker["x"] > width / 2
    return round(width * (.22 if left else .78)), round(height * .37)


def gap(size, point, distance, marker, view_degrees=60.):
    """About how far the place `distance` m away toward `point` (image pixels) lies from `marker`
    (its label's point and distance): the angle between the two from their spacing in an image
    `view_degrees` wide (a guess, not measured: a narrower view counts places nearer), then the
    law of cosines."""
    angle = math.radians(view_degrees) * math.hypot(point[0] - marker["x"], point[1] - marker["y"]) / size[0]
    far = marker["distance"]
    return math.sqrt(max(0., distance * distance + far * far - 2 * distance * far * math.cos(angle)))


def run_mining(output, *, resources, dispatcher_factory, resources_now=None, observe, frame, pass_runner, configuration,
               profile, frame_size, cancel_file, scope="native", targets=None, fire_from=1200.,
               fire_on=1000., stop_at=700., max_target_distance=2000., stall_seconds=12.,
               approach_seconds=120., stop_timeout=30.,
               turn_seconds=4., deceleration=2.75, roam_distance=1000., roam_moves=5, turn_views=8, turn_settle=8., lost_seconds=1.5, yield_delay=1.5,
               focused=None, focus_wait=300., delivery_timeout=1.5, weapons_state=None, moving_state=None,
               choose=None, hull_drop=200, hull_window=4., hull_drain=400, drain_window=30., threat_every=2., player_range=3000,
               retreat_seconds=150., retreat_calm=8., close_range=800, platform_range=2000, turn_clicks=10,
               laser_slots=(), read_slots=None, rock_seconds=180., brake_at=None, scan_while_mining=True,
               scan_every=20., galaxy_look=True, map_settle=2.5, max_reaims=2, dry_seconds=300.,
               mend_seconds=600., move_on_distance=2500., move_ons=3, yellow_resumes=3, cruise_speed=None,
               beacon_jumps=20, jump_seconds=45., dialog_seconds=600., transit_range=10000.,
               clear_wait=60., scan_reach=4000.):
    """`weapons_state["on"]` / `moving_state["on"]` tell the caller's stop/pause
    gate to keep letting G off / PageDown through (as Auto-fight's guns).

    `laser_slots`: the mining lasers' slot numbers. Given, each laser goes on by its own key, only
    at a rock it can reach, and the idle ones on further scanned rocks in view (volley): G puts
    every laser on one rock, and live in Hatir only the 2 of 6 whose arc held it fired.
    `read_slots(image, scale)` reads the slots (weapon_slots.slot_states).

    `scan_while_mining`: with lasers idle and no scanned rock in view for them, a volley runs a
    scan pass while the busy lasers burn, at most every `scan_every` s, and puts the idle lasers
    on a wanted rock it finds in range.

    `cruise_speed`: an approach holds about this speed (m/s) by pulsing PageUp and PageDown, instead
    of full throttle (30 m/s); None keeps full throttle.

    `dry_seconds`: this long without a rock mined, with none to pick, the field counts as run dry.
    A slow spot that still gives rocks is not dry (the user, 2026-11-28: a run stopped 2.3 min after
    its last rock under the old fewer-than-5-in-10-minutes rule).

    `scan_reach`: a scan pass scans rocks out to this far (the scanner reaches 4 km), not only those
    within `max_target_distance`. The user, 2026-11-28: scan more first, then decide where to move
    slightly and mine; over 21 runs 347 rocks at 2-4 km were left unscanned against 149 scanned. The
    pass waits for the colour only within `fire_from`; the far rocks' tint shows on the next look,
    whose clicks read their range. A fresh pass's view whose wanted rocks all lie past
    `max_target_distance` flies at once toward the one with the most wanted rocks within `fire_from`
    of it (transit), before turning away, and stops `stop_at` short of it.

    `move_on_distance`, `move_ons`: a dry field with no far rock to fly to and no beacon jump (Hatir
    Colonial-held or its outpost gone) moves on: up to this far toward the densest rocks in view, and
    mines on there. The user, 2026-11-28: keep mining in the sector; stop only after `move_ons` moves
    in a row found no rock.

    `beacon_jumps`: a dry field (or nothing in reach) jumps to the own sector's beacon from the galaxy
    map (beacon_jump), which resets every rock to unscanned, and the run mines on; at most this many a
    run, `jump_seconds` waited for each. Without a jump (map, sector or card not read) the run ends.

    `galaxy_look`: a run that finds nothing more here opens the galaxy map, keeps a picture of it
    (galaxy-map.png) and closes it, toward the beacon jump that resets the field.

    `brake_at`: PageDown on an approach once the rock is this near, whatever the coast estimate
    says. The user: brake at 1 km and the line ship comes to rest about 300 m out; live in Hatir,
    braking at 650-710 m by the estimate rammed rocks for 2500-2800 hull.

    `platform_range`: the user, of yellow (NPC) platforms: "We should not move closer than 2k to
    the platform or we will be attacked" (2026-11-19; 3.5 km before, which fled Hatir's platforms
    at 2.8-3.5 km once a run). One this near ends the run in a retreat, and no flight heads
    within this of one."""
    resources = tuple(name for name in RESOURCES if name in (resources or ()))
    if scope not in ("native", "synthetic"):
        raise ValueError("scope")
    if not resources:
        raise ValueError("resources")
    if not 0 < stop_at < fire_on <= fire_from < max_target_distance <= scan_reach:
        raise ValueError("ranges")
    output, cancel_path = Path(output), Path(cancel_file).resolve()
    rewards = RewardLog(output)
    frame = rewards.tapped(frame)
    diagnostic = DiagnosticRun(output / "mining", mode=scope + "_mining",
        configuration={**configuration, "resources": list(resources), "fire_from": fire_from, "fire_on": fire_on,
                       "stop_at": stop_at, "max_target_distance": max_target_distance,
                       "stall_seconds": stall_seconds, "cancel_file": str(cancel_path)},
        frame_capacity=1, max_frames=1)
    backend = RecordingInputBackend(session_id="mining-" + diagnostic.journal.run_id,
        layout_id=profile, width=frame_size[0], height=frame_size[1], journal=diagnostic.journal)
    weapons_state = weapons_state if weapons_state is not None else {}
    moving_state = moving_state if moving_state is not None else {}
    weapons_state["on"] = moving_state["on"] = False
    mined, skipped, yields = Counter(), Counter(), Counter()
    result = {"state": "blocked", "reason": "not_started", "resources_enabled": list(resources),
              "mined": {}, "yield": {}, "targets": [], "skipped": {}, "scans": 0, "moves": 0, "loop": None,
              "final_stop_observed": True, "weapons_left_on": False,
              "unverified": ["cargo", "flight_corridor"]}
    shutdown, error, dispatcher = {}, None, None
    tried = []  # identities given up in this run
    choose = choose or random.choice  # which cluster a move heads for
    guard = {"on": True, "hull": deque(), "drain": deque(), "looked": 0., "enemies": []}  # the threat watch (watch()); off for cleanup
    # For the threat record: the latest clicks and speed readings. Live in Hatir, hits of 2600-2900
    # came while scanning or choosing, the ship read as stopped: drifting from a click, or a turn?
    clicks, speeds, kept, docked_looked = deque(maxlen=4), deque(maxlen=6), {}, [0.]
    prefer = [None]  # the nearest wanted rock the last scan pass found: its row (point, resource, distance)
    # This spot: views turned to, scanned rocks seen, the first view (a full circle brings it back).
    # skip: points the passes from here learnt to leave (nothing there, not wanted, out of reach, empty).
    spot = {"turns": 0, "scanned": 0, "first": None, "turning": True, "dark_turns": 0, "pitches": 0, "skip": []}
    # Points this view's choosing clicked that gave no rock to mine ({"point"}, with "distance" for
    # rocks past the pick range), not clicked again while the view holds: live 2026-12-04 to 12-08
    # each choosing clicked the same eight points once more (214 too_far clicks in a day; clicks
    # selecting nothing, a tried rock or another resource), a choice took 9-14 s against 1-5 s in
    # November and rocks per hour fell from 28-33 to 17-20.
    passed = []
    # The panel's decision graph: the rock being worked on and the latest choices, newest last.
    decisions, current, shown = deque(maxlen=12), [None], [None]
    laser_slots = tuple(laser_slots or ())

    slot_keys = {str(slot) for slot in laser_slots}
    if laser_slots and read_slots is None:
        from .weapon_slots import slot_states as read_slots
    lit, rocks, cleaning = {}, [], {"on": False}  # laser slot -> its rock; rocks under fire; cleanup
    g_on = {"on": False}  # G pressed on (all weapons; never in the per-laser mode)
    retreating = {"on": False}  # a threat's retreat: its turn and thrust pass the hull gate
    bumped = {"on": False}  # a ram (watch): the flight under way stops
    galaxy = {"open": False}
    jumps = [0]  # beacon jumps this run
    jumped_with = [0]  # rocks mined when the last jump was made
    transits, transited_with = [0], [0]  # flights to a far rock this run; rocks mined at the last one
    next_scan = [0.]  # when a volley may run its next scan pass (scan_while_mining)
    resumed = [0]  # retreats from a yellow label that the run mined on after (yellow_resumes at most)
    last_rock = [time.monotonic()]  # the latest rock mined (or the start): `dry_seconds` without one ends the run
    moved_on = {"count": 0, "mined": 0}  # moves on in a row without a rock since (move_on), and rocks mined then
    limits = {"resources": list(resources), "fire_on": fire_on, "stop_at": stop_at,
              "max_target_distance": max_target_distance, "roam_distance": roam_distance,
              "turn_views": turn_views, "laser_slots": list(laser_slots),
              "brake_at": brake_at}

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

    def fresh(after, timeout=2.):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            snapshot = latest()
            if snapshot is not None and snapshot.acquired_at > after:
                watch(snapshot)
                return snapshot
            time.sleep(.05)
        return None

    def check_threats():
        """Before thrust and at each step: the watch, with the image search not waiting its turn."""
        snapshot = latest()
        if snapshot is not None:
            guard["looked"] = 0.
            watch(snapshot)

    def watch(snapshot):
        """Live, a Colonial player closed to 449 m and took the hull from 5005 to 0 in 40 s
        while the run flew on. Every reading checks the hull's fall; every couple of seconds
        an image is searched for blue (player) labels."""
        if not guard["on"]:
            return
        hull, now = field(snapshot, "hull_current"), time.monotonic()
        speed = field(snapshot, "speed")
        if type(speed) in (int, float) and (not speeds or speeds[-1]["speed"] != speed):
            speeds.append({"at": round(time.time(), 1), "speed": speed})
        if type(hull) in (int, float):
            guard["hull"].append((now, hull))
            # The reading before this one stays however old: live, a collision during a 4 s
            # turn wait fell between two readings 5 s apart and went unseen.
            while len(guard["hull"]) > 2 and now - guard["hull"][0][0] > hull_window:
                guard["hull"].popleft()
            if guard["hull"] and max(h for _, h in guard["hull"]) - hull > hull_drop:
                if ram_seen(snapshot):
                    # A collision: the flight stops (approach, roam) and mining goes on. Live, the
                    # retreat from a ram flew on at full throttle through the field.
                    decide("rammed", hull=hull, lost=max(h for _, h in guard["hull"]) - hull, speeds=list(speeds))
                    keep_frame("ram")
                    guard["hull"].clear()
                    guard["drain"].clear()
                    bumped["on"] = True
                    return
                raise Threat("under_attack")
            # A slow fall too: live in Hatir, a Phantom Maul's 12-40 per hit (about 30/s) never
            # made 200 in 4 s; the run mined on to half the hull, and the retreat came too late.
            guard["drain"].append((now, hull))
            while now - guard["drain"][0][0] > drain_window:
                guard["drain"].popleft()
            if max(h for _, h in guard["drain"]) - hull > hull_drain:
                raise Threat("under_attack")
        if frame is not None and now - guard["looked"] >= threat_every:
            guard["looked"] = now
            scale = field(snapshot, "hud_scale")
            scale = scale.get("scale") if hasattr(scale, "get") else None
            try:
                image = frame()
            except Exception:
                image = None
            if image is not None:
                # Enemies by colour (factions.py): blue players and yellow NPCs; red are allies.
                markers = in_range(not_selected(enemy_markers(image, scale or image.size[1] / 1665), snapshot))
                # The same enemy (its colour, within 500 m of where it was) on two looks in a row:
                # one misread label stopped a run (a yellow "3915" read as 391 m).
                # A yellow one within `platform_range` counts as it is: platforms sit still and
                # attack nearer than 2 km. A blue one only near (`close_range`) or closing in (50 m nearer than
                # the look before) while this ship is stopped, so its own flight does not count.
                # Damage (the hull's fall) ends a run anyway.
                stopped = field(snapshot, "speed") == 0
                again = [m for m in markers if any(
                    m["colour"] == seen["colour"] and abs(m["distance"] - seen["distance"]) <= 500
                    and (m["colour"] == "yellow" or m["distance"] <= close_range
                         or stopped and m["distance"] <= seen["distance"] - 50)
                    for seen in guard["enemies"])]
                guard["enemies"] = markers
                if again:
                    markers = again
                    keep_threat_frame(image, markers)
                    nearest = min(markers, key=lambda m: m["distance"])
                    raise Threat(f"hostile_near: {nearest['colour']} enemy at {nearest['distance']} m", nearest)

    def ram_seen(snapshot):
        """The combat log's newest line names an asteroid as the damage's source (rammed), on
        one of a few frames: the line can come a moment after the hull reading."""
        if frame is None:
            return False
        scale = field(snapshot, "hud_scale")
        scale = scale.get("scale") if hasattr(scale, "get") else None
        for attempt in range(3):
            try:
                image = frame()
            except Exception:
                image = None
            if image is not None and rammed(image, scale or image.size[1] / 1665):
                return True
            time.sleep(.3)
        return False

    def not_selected(markers, snapshot):
        """Without the selected rock's own label: the game draws a selected object's bracket and
        distance in gold, which reads as a yellow enemy. Live in Hatir, the rock being mined
        ("ASTEROID 3065") ended a run as "yellow enemy at 3066 m"."""
        distance = field(snapshot, "distance")
        if field(snapshot, "asteroid_selected") is not True or type(distance) not in (int, float):
            return markers
        return [m for m in markers if abs(m["distance"] - distance) > max(50, .03 * distance)]

    def in_range(markers):
        """The enemy labels the watch acts on: blue ones within `player_range`, yellow ones
        within `platform_range`."""
        return [m for m in markers
                if m["distance"] <= (platform_range if m["colour"] == "yellow" else player_range)]

    def toward_platform(image, point, distance):
        """Whether flying `distance` m toward `point` in `image` ends within `platform_range`
        of a yellow label there (gap)."""
        if image is None:
            return False
        scale = field(latest(), "hud_scale")
        scale = scale.get("scale") if hasattr(scale, "get") else None
        return any(gap(image.size, point, distance, m) < platform_range
                   for m in not_selected(enemy_markers(image, scale or image.size[1] / 1665), latest())
                   if m["colour"] == "yellow")

    def turn_away(marker):
        """Right-clicks near the edge away from the enemy (turn_edge), `turn_seconds` apart,
        until no enemy label in range is in view; then as many again, so it ends up behind
        rather than just out of view; at most `turn_clicks`. The selection is dropped first:
        the game's Target camera holds on it, and the view would not follow the ship."""
        if field(latest(), "distance") is not None:
            press("C")
        clicks, out = 0, None
        while clicks < turn_clicks and (out is None or clicks < 2 * out) and not canceled():
            if docked_now():
                return
            image = capture()
            if image is None:
                break
            if out is None:
                scale = field(latest(), "hud_scale")
                scale = scale.get("scale") if hasattr(scale, "get") else None
                seen = in_range(enemy_markers(image, scale or image.size[1] / 1665))
                if seen:
                    marker = min(seen, key=lambda m: m["distance"])
                elif clicks:
                    out = clicks
                    continue
            x, y = turn_edge(image.size, marker)
            click(x, y, "mining_retreat_turn", button="right")
            clicks += 1
            time.sleep(turn_seconds)
        decide("turned_away", clicks=clicks)

    def retreat(marker):
        """The user: on a confirmed threat retreat, not fight and not sit still. Lasers off, the
        ship turned away (turn_away), full throttle; on until no enemy is in range and the hull
        has not fallen for `retreat_calm` s, and from a yellow enemy until the flight has put
        `platform_range` (plus 500 m) between them: behind the ship its label is out of view.
        At most `retreat_seconds`; the cleanup then brakes. Live, a stopped ship was destroyed
        by an NPC in 2 minutes."""
        guard["on"] = False  # the retreat watches for itself
        weapons(False)
        lights_out()
        retreating["on"] = True
        try:
            turn_away(marker)
            if result["reason"] == "destroyed":
                return
            need = platform_range + 500 - marker["distance"] if marker and marker["colour"] == "yellow" else 0
            moving_state["on"] = True
            result["final_stop_observed"] = False
            last = press("PageUp")
            started = calm = time.monotonic()
            hull, looked, travelled, speed = None, 0., 0., 0.
            while time.monotonic() - started < retreat_seconds and not canceled():
                if docked_now():
                    break
                snapshot = fresh(last)
                if snapshot is not None:
                    reading = field(snapshot, "speed")
                    speed = reading if type(reading) in (int, float) and reading >= 0 else speed
                    travelled += speed * (snapshot.acquired_at - last)
                    last = snapshot.acquired_at
                    now_hull = field(snapshot, "hull_current")
                    if type(now_hull) in (int, float):
                        if hull is not None and now_hull < hull - 5:
                            calm = time.monotonic()
                        hull = now_hull
                if time.monotonic() - looked >= threat_every:
                    looked = time.monotonic()
                    image = capture()
                    if image is not None:
                        scale = field(latest(), "hud_scale")
                        scale = scale.get("scale") if hasattr(scale, "get") else None
                        if in_range(enemy_markers(image, scale or image.size[1] / 1665)):
                            calm = time.monotonic()
                if time.monotonic() - calm >= retreat_calm and travelled >= need:
                    break
                publish("retreating", hull=hull, travelled_m=round(travelled))
            decide("retreated", seconds=round(time.monotonic() - started), hull=hull, travelled_m=round(travelled))
        finally:
            retreating["on"] = False

    def keep_frame(name):
        """A numbered image beside the run's report at a ram or an unseen stop. Live 2026-12-10 a
        ram mid-transit was followed by 30 s without a stop and a second, fatal hit, and nothing
        showed what the ship did in between."""
        try:
            kept[name] = kept.get(name, 0) + 1
            capture().save(diagnostic.directory / f"{name}-{kept[name]:02d}.png")
        except Exception:
            pass  # evidence only

    def keep_threat_frame(image, markers):
        """The one image a threat stop was judged on, with the labels found, beside the run's
        report: the only frame a run keeps. Live, a stop on a player at 673 m left nothing
        to tell a hostile from a friendly ship passing."""
        try:
            image.save(diagnostic.directory / "threat.png")
            _write_json(diagnostic.directory / "threat.json", {"markers": plain(markers)})
        except Exception:
            pass  # evidence only: the stop goes ahead

    def hull_ok_now(snapshot):
        """At least half the hull, as a share of the maximum (it regenerates while
        working, and an improved hull only changes the maximum)."""
        hull, maximum = field(snapshot, "hull_current"), field(snapshot, "hull_max")
        return type(hull) in (int, float) and type(maximum) in (int, float) and hull_ok(hull, maximum)

    def hull_full(snapshot):
        """The user: mine on while the hull regenerates, but fly nowhere until it is full."""
        hull, maximum = field(snapshot, "hull_current"), field(snapshot, "hull_max")
        return type(hull) in (int, float) and type(maximum) in (int, float) and hull >= maximum

    def regenerate():
        """Sit still until the hull is full (threats still watched); False on a stop."""
        if hull_full(latest()):
            return True
        decide("regenerating", hull=field(latest(), "hull_current"))
        while not canceled():
            check_threats()
            snapshot = latest()
            if hull_full(snapshot):
                return True
            publish("regenerating", hull=field(snapshot, "hull_current"))
            time.sleep(1.)
        return False

    def mend():
        """Below half the hull no click goes through (the gate in `allowed`): sit still until it is
        back over half, threats still watched. Live in Hatir, a ram left 2411 of 5005 and the next
        click ended the run. False on a stop, or when the hull does not come back in `mend_seconds`."""
        decide("mending", hull=field(latest(), "hull_current"))
        until = time.monotonic() + mend_seconds
        while not canceled() and time.monotonic() < until:
            snapshot = latest()
            if hull_ok_now(snapshot):
                return True
            if field(snapshot, "hull_current") is None and lost():
                # Live 2026-11-30: lost to a yellow NPC mid-retreat, the ship came back docked at the
                # outpost and the run sat here 10 minutes with no hull to read, then ended hull_below_half.
                return False
            check_threats()
            publish("mending", hull=field(snapshot, "hull_current"))
            time.sleep(1.)
        if not canceled():
            result.update(state="recorded", reason="hull_below_half")
        return False

    def hull_lost(snapshot):
        return field(snapshot, "hull_current") is not None and not hull_ok_now(snapshot)

    def energy(snapshot):
        telemetry = field(snapshot, "ship_telemetry")
        if not isinstance(telemetry, dict) and not hasattr(telemetry, "get"):
            return None
        current, maximum = telemetry.get("energy_current"), telemetry.get("energy_max")
        return current / maximum if type(current) in (int, float) and type(maximum) in (int, float) and maximum else None

    # Clicks, thrust and G on need a fresh image with at least half the hull; G off and PageDown always go.
    def allowed(record):
        if galaxy["open"] and (record.key in ("N", "Escape") or record.kind == "mouse_click"):
            return True  # the map hides the HUD: live, its closing N was refused and left it open
        if retreating["on"] and (record.kind == "mouse_click" or record.key == "PageUp"):
            return True  # a retreat goes whatever the hull reads
        if record.key == "PageDown" or (record.key == "G" and g_on["on"]) or (
                record.key in slot_keys and (cleaning["on"] or int(record.key) in lit)):
            return True
        if record.key in slot_keys:
            return not canceled() and hull_ok_now(latest())
        return (record.kind == "mouse_click" or record.key in ("G", "PageUp", "C", "N", "Escape")) and not canceled() \
            and hull_ok_now(latest())
    backend.set_delivery_contract(allowed)

    def record(row):
        """The whole run's steps and decisions, one JSON line each (run_timing sums them):
        the panel keeps only the last 12 decisions."""
        try:
            with open(diagnostic.directory / "timeline.jsonl", "a", encoding="utf-8") as out:
                out.write(json.dumps(plain(row), default=str) + "\n")
        except OSError:
            pass  # timing is a reading only

    def decide(kind, **detail):
        decisions.append({"at": round(time.time(), 1), "kind": kind, **detail})
        record({"at": round(time.time(), 2), "decision": kind, **detail})
        event_log.emit("auto_mine", "decision", decision=kind, **detail)

    def publish(step, **extra):
        if step in VIEW_MOVES:
            passed.clear()
        if step != shown[0]:
            event_log.emit("auto_mine", "state", state=step, previous=shown[0], **extra)
            shown[0] = step
            record({"at": round(time.time(), 2), "step": step})
        result["loop"] = {"step": step, "mined": dict(mined), "yield": dict(yields), "targets": len(result["targets"]),
                          "scans": result["scans"], "moves": result["moves"], "target": current[0],
                          "decisions": list(decisions), "limits": limits,
                          "spot": {"turns": spot["turns"], "scanned": spot["scanned"]}, **extra}
        diagnostic.update_execution(phase=step, loop=plain(result["loop"]),
            progress=f"{sum(mined.values())} asteroids mined", processing="mining scanned asteroids",
            waiting_for=step, expected_next_step="stop with F8 or the panel")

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
        """Captures and inputs need the game in front: wait for it rather than fail
        (clicking into another window, such as a chat, takes the focus away).

        Cleanup keys wait through a stop too and never raise: the dispatcher
        refuses, fatally, any key while another window is in front.
        """
        if focused is None or focused():
            return
        lost = time.monotonic()
        event_log.emit("auto_mine", "focus_lost", cleanup=cleanup)
        until = lost + focus_wait
        while time.monotonic() < until and (cleanup or not canceled()):
            publish("waiting_for_game_focus")
            time.sleep(.5)
            if focused():
                event_log.emit("auto_mine", "focus_regained", seconds=round(time.monotonic() - lost, 1))
                time.sleep(.5)  # let the window settle in front before capturing
                return
        event_log.emit("auto_mine", "focus_wait_ended", seconds=round(time.monotonic() - lost, 1),
                       canceled=canceled(), cleanup=cleanup)
        if not canceled() and not cleanup:
            raise RuntimeError("game_window_not_in_front")

    def retried(send):
        """Live: one click was refused by the gate above (no fresh half-hull image
        at that instant) and ended a run that had mined five rocks. Try again on a
        fresh image, twice; a stop or a real hull loss still ends it.

        Live 2026-11-26 in Hatir: a Colonial player wore the hull down to half while the lasers
        worked; all three tries were refused and the run ended 'mining_select_not_delivered'
        and was handed over as a code fault.

        Live 2026-11-29 in Hatir: a ram left 2239 of 5005, the mend ended just over half, and a
        minute later the hull read under half or unread and all three tries were refused at once.
        So each refusal mends first (sits still until a fresh read shows half the hull, up to
        `mend_seconds`); a hull that does not come back ends the run naming it."""
        for attempt in range(3):
            try:
                return send()
            except RuntimeError as exc:
                if "skipped_dependency" not in str(exc) or canceled():
                    raise
                if not mend():
                    if canceled():
                        raise
                    raise RuntimeError(f"hull_below_half: {exc}") from exc
                if attempt == 2:
                    raise

    def press(key):
        cleanup = key == "PageDown" or key == "G" and g_on["on"] or key in slot_keys and (
            cleaning["on"] or int(key) in lit)
        def send():
            wait_focus(cleanup=cleanup)
            down, up = backend.press_key(key, reason="mining_" + key.lower())
            return delivered(down, up, key)
        return send() if cleanup else retried(send)

    def dialog_wait():
        """A game dialog that answers to clicks (live: a squadron invitation by another player at
        the Hatir beacon, No / Yes under the scan pass's clicks) is never clicked: the run waits
        for it to go, up to `dialog_seconds`, its picture kept as dialog.png."""
        image = capture()
        if image is None or not dialog_shown(image, map_scale(image)):
            return
        decide("dialog_open")
        try:
            image.save(diagnostic.directory / "dialog.png")
        except OSError:
            pass
        until = time.monotonic() + dialog_seconds
        while time.monotonic() < until and not canceled():
            publish("dialog_open")
            time.sleep(2.)
            image = capture()
            if image is not None and not dialog_shown(image, map_scale(image)):
                decide("dialog_gone")
                return
        if not canceled():
            raise RuntimeError("dialog_left_open")

    def click(x, y, reason, button="left"):
        if not galaxy["open"]:
            dialog_wait()
        clicks.append({"at": round(time.time(), 1), "reason": reason, "button": button, "x": x, "y": y})
        if button != "left":
            passed.clear()  # a right click steers: the view moves
        def send():
            wait_focus()
            record = backend.click_mouse(x, y, button=button, reason=reason)
            return delivered(record, record, reason)
        return retried(send)

    def weapons(on):
        if g_on["on"] != on:
            # The flag changes only once G is delivered: while it is still on, the
            # gates let the off press through even after a stop or a hull below half.
            press("G")
            g_on["on"] = on
            weapons_state["on"] = on or bool(lit)

    def stop_ship():
        if not moving_state["on"]:
            return
        at = pressed = press("PageDown")
        deadline, zero = time.monotonic() + stop_timeout, 0
        held = None  # (distance, since): live 2026-12-08 in Hatir the speed sat over a bright
        # planetoid and did not read for a minute after braking; the run ended stop_not_observed.
        # With the speed unread, a distance to the selected rock that holds for 3 s is a stop.
        while time.monotonic() < deadline:
            snapshot = fresh(at)
            if time.monotonic() - pressed >= 4:
                # PageDown again while no stop shows (nothing when the throttle is already at idle):
                # live 2026-12-10 one PageDown after a ram showed no stop for 30 s, and the ship hit
                # a second rock.
                pressed = press("PageDown")
            if snapshot is not None:
                at = snapshot.acquired_at
                speed, distance = field(snapshot, "speed"), field(snapshot, "distance")
                if type(speed) in (int, float) and (not speeds or speeds[-1]["speed"] != speed):
                    speeds.append({"at": round(time.time(), 1), "speed": speed})
                zero = zero + 1 if speed == 0 else 0
                if zero >= 2:
                    moving_state["on"] = False
                    result["final_stop_observed"] = True
                    return
                if speed is not None or distance is None:
                    held = None
                elif held is None or abs(distance - held[0]) > 2:
                    held = (distance, at)
                elif at - held[1] >= 3:
                    moving_state["on"] = False
                    result["final_stop_observed"] = "distance_held"
                    decide("stopped_by_distance", distance=distance)
                    return
        if lost():
            # Live 2026-12-03 in Hatir: a Revenant destroyed the ship mid-retreat; docked, there is
            # no speed to read and the run ended navigation_stop_not_observed.
            return
        decide("stop_unseen", speeds=list(speeds))
        keep_frame("stop-unseen")
        raise RuntimeError("stop_not_observed")

    def docked_now():
        """No hull to read and the hangar in view: destroyed. Checked at most every 2 s. Live
        2026-12-10 a Revenant destroyed the ship as a retreat began, and the run clicked ten turns
        and 'retreated' two minutes in the outpost's hangar."""
        if result["reason"] == "destroyed":
            return True
        if field(latest(), "hull_current") is not None or time.monotonic() - docked_looked[0] < 2:
            return False
        docked_looked[0] = time.monotonic()
        return lost()

    def lost():
        """The ship shows docked at the outpost where it should be flying: it was destroyed."""
        if not station.docked(capture()):
            return False
        moving_state["on"] = False
        decide("destroyed")
        result.update(state="recorded", reason="destroyed")
        return True

    def selected(snapshot):
        if field(snapshot, "asteroid_selected") is not True:
            return None
        identity, distance = field(snapshot, "target_identity"), field(snapshot, "distance")
        if not isinstance(identity, str) or type(distance) not in (int, float):
            return None
        return {"identity": identity, "distance": distance, "hp": field(snapshot, "target_current_hp"),
                "resource": field(snapshot, "selected_scan_resource"),
                "scan_state": field(snapshot, "selected_marker_scan_state"),
                "track": field(snapshot, "selection_track_id")}

    def marker_read(target, after, wait=1.5):
        """`target` with its marker's resource when the marker reads within `wait` s. The marker
        flickers: live 2026-12-10 a rock's read alternated between "empty" and nothing about once a
        second, a pick on a blank read took its colour for Tylium, and the run flew 500 m to an
        empty rock."""
        until = time.monotonic() + wait
        while target["resource"] is None and time.monotonic() < until and not canceled():
            snapshot = fresh(after, timeout=.5)
            if snapshot is None:
                continue
            after = snapshot.acquired_at
            now = selected(snapshot)
            if now is not None and now["identity"] == target["identity"] and now["resource"] is not None:
                return {**target, "resource": now["resource"], "scan_state": now["scan_state"]}
        return target

    def capture():
        """A fresh image, tried again every 0.5 s for `clear_wait` s when it fails: focus may have
        left, or another window covers part of the game (live: RustDesk's window over the corner
        ended a run; Ship.capture does the same for the farms)."""
        until = time.monotonic() + clear_wait
        while True:
            wait_focus()
            try:
                return frame()
            except Exception:
                if time.monotonic() >= until or canceled():
                    raise
                publish("waiting_for_clear_game_window")
                time.sleep(.5)

    def pick_target():
        """Click scanned rocks of enabled resources until one verifies; None when none does.
        The nearest wanted rock the last scan pass found is tried first (live: a Water rock
        at 477 m ended the pass and the run flew to one at 947 m)."""
        # The rock selected now, when it is a scanned one of a wanted resource: the pass that just
        # scanned it leaves it selected. Live, a Water rock scanned in range was dropped for a turn
        # because its tint went unseen; the marker of the selected rock reads the resource.
        now = selected(latest())
        if (now is not None and now["identity"] not in tried and now["resource"] in resources
                and now["distance"] <= max_target_distance):
            point = on_screen(now)
            if point and now["distance"] > fire_from and not hull_full(latest()):
                point = None  # no flight before the hull is full; mined later, or flown to then
            if point and now["distance"] > fire_from and toward_platform(capture(), point, now["distance"]):
                tried.append(now["identity"])
                skipped["by_platform"] += 1
                point = None
            if point:
                prefer[0] = None
                return {**now, "point": point, "box": None}
        image = capture()
        rows = scanned_rocks(image, resources) if image is not None else []
        unit = image.width / 2560 if image is not None else 1.
        rows = [row for row in rows if not any((row["x"] - x) ** 2 + (row["y"] - y) ** 2 < (60 * unit) ** 2
                                               for x, y in (seen["point"] for seen in passed))]
        if prefer[0]:
            px, py = prefer[0]["point"]
            rows = sorted(rows, key=lambda row: (row["x"] - px) ** 2 + (row["y"] - py) ** 2)
            if not rows or (rows[0]["x"] - px) ** 2 + (rows[0]["y"] - py) ** 2 > 60 ** 2:
                # No tint seen where the pass read the colour: click there all the same.
                rows.insert(0, {"x": px, "y": py, "resource": prefer[0]["resource"], "box": None})
            prefer[0] = None
        # One in firing range is taken at once; a farther one only once no other in view is nearer
        # (fewer and shorter flights: live in Hatir, flights 1.7-2 km long rammed rocks on the way).
        nearest = None
        # This view's wanted rocks past the pick range, for transit.
        spot["far_wanted"] = [dict(seen) for seen in passed if seen.get("distance", transit_range + 1) <= transit_range]
        for row in rows[:8]:
            if canceled():
                return None
            at = click(row["x"], row["y"], "mining_select")
            snapshot = fresh(at + .3)
            target = selected(snapshot)
            if target is None or target["identity"] in tried:
                passed.append({"point": [row["x"], row["y"]]})
                continue
            target = marker_read(target, snapshot.acquired_at)
            # A readable marker colour must agree; an unreadable one keeps the clicked colour.
            if target["resource"] is not None and target["resource"] not in resources:
                tried.append(target["identity"])
                skipped["other_resource"] += 1
                passed.append({"point": [row["x"], row["y"]]})
                continue
            if target["distance"] > max_target_distance:
                skipped["too_far"] += 1
                passed.append({"point": [row["x"], row["y"]], "distance": target["distance"]})
                if target["distance"] <= transit_range:
                    spot["far_wanted"].append({"point": [row["x"], row["y"]], "distance": target["distance"]})
                continue
            target = {**target, "resource": target["resource"] or row["resource"], "point": [row["x"], row["y"]],
                      "box": row.get("box")}
            if target["distance"] <= fire_from:
                return target
            if not hull_full(latest()):
                skipped["hull_not_full"] += 1
                continue  # not tried: flown to once the hull is full
            if toward_platform(image, target["point"], target["distance"]):
                # Mined where it is, but not flown to: the flight would end near a platform.
                skipped["by_platform"] += 1
                passed.append({"point": [row["x"], row["y"]]})
                continue
            if nearest is None or target["distance"] < nearest["distance"]:
                nearest = target
        for row in spot["far_wanted"]:
            here = {"x": row["point"][0], "y": row["point"][1], "distance": row["distance"]}
            row["around"] = sum(other is not row and gap(frame_size, other["point"], other["distance"], here)
                                <= fire_from for other in spot["far_wanted"])
        if nearest is not None:
            # Selected again: the approach turns toward the rock selected now.
            at = click(nearest["point"][0], nearest["point"][1], "mining_select")
            again = selected(fresh(at + .3))
            if again is None or again["identity"] != nearest["identity"]:
                return None
        return nearest

    def reselect(target):
        """Live: the steering click beside a rock selected the station behind it.
        Click the rock again at once, before the turn moves it."""
        snapshot = fresh(time.monotonic())
        now = selected(snapshot) if snapshot is not None else None
        if now is not None and now["identity"] == target["identity"]:
            return True
        at = click(target["point"][0], target["point"][1], "mining_reselect")
        now = selected(fresh(at + .3))
        return now is not None and now["identity"] == target["identity"]

    def missing(gone_since, snapshot):
        """Time since the target was last read; one unreadable frame is not a loss."""
        return gone_since if gone_since is not None else snapshot.acquired_at

    def on_screen(target):
        """Where the selected rock is now: its selection brackets. The camera follows
        the selected target, so the place the rock was picked at goes stale."""
        image = capture()
        scale = field(latest(), "hud_scale")
        scale = scale.get("scale") if hasattr(scale, "get") else None
        try:
            box, _, _ = read_selected_marker(image, selected_asteroid_verified=True, hud_scale=scale)
        except Exception:
            box = None
        return [(box[0] + box[2]) // 2, (box[1] + box[3]) // 2] if box else None

    def face(target):
        """Right-click the rock: the ship turns toward it. Live, a left click on dark
        space beside it set a heading that flew past (the player saw 1350 m, then
        1500 m, and turned the ship by right-clicking the asteroid)."""
        point = on_screen(target) or target["point"]
        return click(point[0], point[1], "mining_face", button="right")

    def approach(target, seconds=None):
        """Turn to the rock and fly until `stop_at` (plus the coast) is reached; G on
        at `fire_on`. Not closing for 3 s, it right-clicks the rock again."""
        face(target)
        if not reselect(target):
            return "target_lost"
        time.sleep(turn_seconds)
        check_threats()
        moving_state["on"] = True
        result["final_stop_observed"] = False
        bumped["on"] = False
        last = press("PageUp")
        best, best_at, aimed_at = target["distance"], time.monotonic(), time.monotonic()
        reaims = 0
        thrusting = [True]
        deadline, gone = time.monotonic() + (seconds or approach_seconds), None
        while time.monotonic() < deadline:
            if canceled():
                return "stopped"
            snapshot = fresh(last)
            if snapshot is None:
                # No fresh reading for 2 s at full thrust: brake now, not at the 120 s deadline.
                # Live, the reader failed (out of memory) mid-approach and the ship flew far past.
                return "readings_lost"
            last = snapshot.acquired_at
            if bumped["on"]:
                bumped["on"] = False
                return "rammed"
            if hull_lost(snapshot):
                raise RuntimeError("hull_below_half_during_approach")
            now = selected(snapshot)
            if now is None or now["identity"] != target["identity"]:
                # Live: one unreadable frame stopped an approach 1.95 km out.
                gone = missing(gone, snapshot)
                if snapshot.acquired_at - gone >= lost_seconds:
                    return "target_lost"
                continue
            gone = None
            speed = field(snapshot, "speed") or 0
            if cruise_speed:
                # PageUp/PageDown are the only throttle keys: pulse them to hold about `cruise_speed`.
                # Live in Hatir, about one approach in four at 30 m/s rammed a rock for 2500-2900.
                if thrusting[0] and speed >= cruise_speed:
                    press("PageDown")
                    thrusting[0] = False
                elif not thrusting[0] and speed <= .6 * cruise_speed:
                    last = press("PageUp")
                    thrusting[0] = True
            if now["distance"] <= fire_on and not laser_slots:
                weapons(True)
            # At cruise speed the ship coasts ~45 m after PageDown (live: braked at 999 m at 13.9 m/s,
            # settled at 953 m), so it brakes just inside firing range: approaches at 15 m/s took
            # 78 s each when braking at 1 km.
            near = brake_at if not cruise_speed else max(brake_at or 0, fire_from - 100)
            if (near is not None and now["distance"] <= near
                    or now["distance"] - speed * speed / (2 * deceleration) <= stop_at):
                decide("braking", distance=now["distance"], speed=speed)
                return "in_range"
            if now["distance"] > best + 150:
                # Thrusting away: the slow ship had not come round yet (live: 947 m grew to
                # 1179 m at 28 m/s). Cut thrust, aim again, let it turn, then thrust.
                press("PageDown")
                reaims += 1
                decide("reaim", closest=best, now=now["distance"])
                if reaims > max_reaims:
                    # Live in Hatir: five re-aims flew from 1384 m out to 2163 m in 140 s.
                    return "not_closing"
                face(target)
                time.sleep(turn_seconds)
                last = press("PageUp")
                thrusting[0] = True
                best, best_at, aimed_at = now["distance"], time.monotonic(), time.monotonic()
                continue
            if now["distance"] < best - 5:
                best, best_at = now["distance"], time.monotonic()
            elif time.monotonic() - best_at > 3 and time.monotonic() - aimed_at > 4:
                face(target)
                aimed_at = time.monotonic()
            if time.monotonic() - best_at > 12:
                # Flying past or around it. Live: a rock 1217 m out was passed at
                # 1135 m and dropped; that close, mine it where the ship stops.
                return "in_range" if best <= fire_from + 100 else "not_closing"
            publish("approaching", distance=now["distance"])
        return "approach_timeout"

    def mine(target):
        weapons(True)
        hp, hp_at, last, gone = target["hp"], time.monotonic(), time.monotonic(), None
        while True:
            if canceled():
                return "stopped"
            snapshot = fresh(last)
            if snapshot is None:
                continue
            last = snapshot.acquired_at
            if hull_lost(snapshot):
                raise RuntimeError("hull_below_half_while_mining")
            now = selected(snapshot)
            if now is None or now["identity"] != target["identity"]:
                gone = missing(gone, snapshot)
                if snapshot.acquired_at - gone >= lost_seconds:
                    return "mined" if field(snapshot, "asteroid_selected") is False else "target_lost"
                continue
            gone = None
            if type(now["hp"]) in (int, float) and (hp is None or now["hp"] < hp):
                hp, hp_at = now["hp"], time.monotonic()
            elif time.monotonic() - hp_at > stall_seconds:
                return "hp_not_falling"
            publish("mining", distance=now["distance"], hp=hp, resource=target["resource"])

    def slot_view():
        """(slot states, image) of a fresh capture, or None."""
        image = capture()
        if image is None:
            return None
        scale = field(latest(), "hud_scale")
        scale = scale.get("scale") if hasattr(scale, "get") else None
        return read_slots(image, scale or image.size[1] / 1665), image

    def light(slots, rock):
        for slot in slots:
            if canceled():
                break  # a stop between two presses: nothing more goes on
            press(str(slot))
            lit[slot] = rock
        weapons_state["on"] = g_on["on"] or bool(lit)

    def douse(slots, view):
        """These lasers off: the key of each one still on (it toggles)."""
        # The caller's stop gate lets the keys through while this flag is on: live, a stop
        # refused the off press and left four lasers firing.
        cleaning["on"] = weapons_state["on"] = True
        try:
            for slot in slots:
                if view[slot]["active"] if view else slot in lit:
                    press(str(slot))
                lit.pop(slot, None)
        finally:
            weapons_state["on"] = g_on["on"] or bool(lit)
            cleaning["on"] = False

    def lights_out():
        if laser_slots:
            got = slot_view()
            douse(laser_slots, got[0] if got else None)

    def aim(target, entry, slots):
        rock = {"identity": target["identity"], "resource": target["resource"], "slots": tuple(slots),
                "point": target.get("point"), "since": time.monotonic(), "off": 0, "entry": entry}
        light(slots, rock)
        rocks.append(rock)
        decide("lasers_on", resource=target["resource"], distance=round(target["distance"]), slots=list(slots))

    def busy_rings():
        got = slot_view()
        return {slot for slot in laser_slots if got and got[0][slot]["active"]}

    def reachable(idle):
        got = slot_view()
        return [slot for slot in idle if got and got[0][slot]["reach"]]

    def refresh_resources():
        """The player's resource toggles as they are now (`resources_now`): live 2026-12-08 Titanium
        was unticked mid-run and the run went on firing on Titanium rocks until restarted."""
        nonlocal resources
        try:
            now = tuple(name for name in RESOURCES if name in (resources_now() or ())) if resources_now else ()
        except Exception:
            now = ()
        if now and now != resources:
            decide("resources_changed", resources=list(now), before=list(resources))
            resources = now
            limits["resources"] = list(now)
            result["resources_enabled"] = list(now)

    def fill(idle, image):
        """The idle lasers on further scanned rocks in view, each rock taking those that reach it."""
        refresh_resources()
        unit = image.width / 2560
        taken = [rock["point"] for rock in rocks if rock.get("point")]
        rows = [row for row in scanned_rocks(image, resources)
                if not any((row["x"] - x) ** 2 + (row["y"] - y) ** 2 < (60 * unit) ** 2 for x, y in taken)]
        if prefer[0]:
            # The rock a pass during the volley just scanned, where the pass read it.
            px, py = prefer[0]["point"]
            if not any((px - x) ** 2 + (py - y) ** 2 < (60 * unit) ** 2 for x, y in taken):
                rows.insert(0, {"x": px, "y": py, "resource": prefer[0]["resource"]})
            prefer[0] = None
        for row in rows[:6]:
            if not idle or canceled():
                return
            at = click(row["x"], row["y"], "mining_select")
            snapshot = fresh(at + .3)
            target = selected(snapshot)
            if (target is None or target["identity"] in tried or target["distance"] > fire_from
                    or any(rock["identity"] == target["identity"] for rock in rocks)):
                continue
            target = marker_read(target, snapshot.acquired_at)
            if target["resource"] is not None and target["resource"] not in resources:
                tried.append(target["identity"])
                continue
            time.sleep(.4)  # the slots' stripes follow the new selection
            reach = reachable(idle)
            if not reach:
                continue
            target = {**target, "resource": target["resource"] or row["resource"], "point": [row["x"], row["y"]]}
            entry = {"identity": target["identity"], "resource": target["resource"],
                     "distance": target["distance"], "hp": target["hp"]}
            result["targets"].append(entry)
            aim(target, entry, reach)
            idle = [slot for slot in idle if slot not in reach]

    def join(idle):
        """No other rock for the idle lasers after a pass: those that reach a rock already burning
        join it (selected by its point, no turn). Live 2026-12-04 in Hatir, five lasers sat idle
        for almost 3 minutes while one laser alone broke a 5400 HP rock."""
        for rock in sorted(rocks, key=lambda rock: rock["since"]):
            if not idle or canceled() or not rock.get("point"):
                return
            at = click(*rock["point"], "mining_select")
            target = selected(fresh(at + .3))
            if target is None or target["identity"] != rock["identity"]:
                continue
            time.sleep(.4)  # the slots' stripes follow the new selection
            reach = reachable(idle)
            if not reach:
                continue
            light(reach, rock)
            rock["slots"] = rock["slots"] + tuple(reach)
            decide("lasers_joined", resource=rock["resource"], distance=round(target["distance"]),
                   slots=list(reach))
            idle = [slot for slot in idle if slot not in reach]

    def volley(first, entry):
        """`first` (selected) gets the lasers that reach it; the idle ones go on further scanned
        rocks in view; a rock counts as mined when its lasers go off by themselves (the game
        drops a laser's autofire when its target breaks). Returns when no laser is on."""
        # Only lasers that reach it already: the ship is not turned to the rock. Live in Hatir,
        # turning in place by big rocks twice cost about 2500 hull; the idle lasers go on other
        # rocks instead.
        idle = [slot for slot in laser_slots if slot not in busy_rings()]
        reach = reachable(idle)
        # The slots' stripes follow a new selection late: live 2026-11-27 in Hatir, each pick was
        # read 0.4 s after its click with the last rock's stripes still on, and five Water rocks
        # laser 5 reached were dropped as out_of_arcs. Read again until the stripes have settled.
        settled = time.monotonic() + 1.
        while not reach and time.monotonic() < settled and not canceled():
            time.sleep(.15)
            reach = reachable(idle)
        if not reach:
            tried.append(first["identity"])
            skipped["out_of_arcs"] += 1
            entry["outcome"] = "out_of_arcs"
            decide("skipped", step="mining", outcome="out_of_arcs", resource=first["resource"])
            return
        aim(first, entry, reach)
        next_fill = time.monotonic()
        next_scan[0] = time.monotonic() + 2  # the first lasers settle on their rock first
        broken = []  # (due, rock): the yield is read off a frame taken yield_delay after the kill
        def collect(image, taken):
            for due, rock in [row for row in broken if row[0] <= taken]:
                broken.remove((due, rock))
                read_yield(rock["resource"], rock["entry"], image, slots=list(rock["slots"]))
        while (rocks or broken) and not canceled():
            check_threats()
            snapshot = latest()
            # Below half no laser key goes through (allowed): the lasers on fire on, none go on until
            # the hull is back. Live in Hatir, a ram left 2343 and the next laser key ended the run.
            low = snapshot is not None and hull_lost(snapshot)
            taken = time.monotonic()
            got = slot_view()
            if got is None:
                continue
            view, image = got
            # Live, reading each yield held the loop 6 s (12 rocks: 69 s), idle lasers waiting.
            collect(image, taken)
            for rock in list(rocks):
                # Off on two readings in a row: the rock broke.
                rock["off"] = rock["off"] + 1 if not any(view[slot]["active"] for slot in rock["slots"]) else 0
                done = rock["off"] >= 2
                if not done and time.monotonic() - rock["since"] <= rock_seconds:
                    continue
                rocks.remove(rock)
                if done:
                    for slot in rock["slots"]:
                        lit.pop(slot, None)
                    weapons_state["on"] = g_on["on"] or bool(lit)
                    mined[rock["resource"]] += 1
                    last_rock[0] = time.monotonic()
                    rock["entry"].update(outcome="mined", mined_at=round(time.time(), 1))
                    broken.append((time.monotonic() + yield_delay, rock))
                else:
                    # Not breaking (out of range after all, or taken by someone): its lasers off.
                    douse(rock["slots"], view)
                    tried.append(rock["identity"])
                    skipped["rock_not_breaking"] += 1
                    rock["entry"]["outcome"] = "rock_not_breaking"
                    decide("skipped", step="mining", outcome="rock_not_breaking", resource=rock["resource"])
            idle = [slot for slot in laser_slots if slot not in lit and not view[slot]["active"]]
            if idle and not low and time.monotonic() >= next_fill:
                fill(idle, image)
                next_fill = time.monotonic() + 3
                # A rock whose lasers read off once is read again first: live 2026-12-05 the game
                # put a broken rock's lasers out at once, but a pass between the two readings left
                # them on the dead rock 40-110 s (six rocks in two runs).
                if rocks and scan_while_mining and time.monotonic() >= next_scan[0] \
                        and not any(rock["off"] for rock in rocks) \
                        and [slot for slot in laser_slots if slot not in lit] and not canceled():
                    # Nothing scanned for the idle lasers: scan while the others burn (a laser keeps
                    # firing at its rock whatever is selected). Live in Hatir, passes between rocks
                    # took 262 of 820 s while every laser sat idle.
                    next_scan[0] = time.monotonic() + scan_every
                    taken = [tuple(rock["point"]) for rock in rocks if rock.get("point")]
                    publish("scanning_while_mining", lasers=sorted(lit), rocks=len(rocks))
                    outcome = scan_pass(lambda row: row.get("status") == "scan_color_observed"
                                        and row.get("resource") in resources
                                        and (row.get("distance") or 1e9) <= fire_from, skip=taken)
                    learn(outcome)
                    got = slot_view()
                    if got is not None:
                        idle = [slot for slot in laser_slots if slot not in lit and not got[0][slot]["active"]]
                        if idle:
                            fill(idle, got[1])
                        idle = [slot for slot in idle if slot not in lit]
                        if idle and rocks and not low:
                            join(idle)
            publish("mining", lasers=sorted(lit), rocks=len(rocks))

    def map_scale(image):
        scale = field(latest(), "hud_scale")
        scale = scale.get("scale") if hasattr(scale, "get") else None
        return scale or image.size[1] / 1665

    def beacon_jump():
        """The user: "when we run out of asteroids we should jump back to the same sector or
        beacon, that way they reset". Galaxy map (N), a click on the own sector, its card's
        Beacon row (free), the map closed; then the jump is waited out and the run mines on.
        False, the map closed, when any step does not show."""
        if not beacon_jumps or jumps[0] >= beacon_jumps or galaxy.get("no_card", 0) >= 2 or reread_sector() is None:
            return False  # two looks without the sector's card: no beacon here (Hatir lost its outpost)
        if jumps[0] and sum(mined.values()) == jumped_with[0]:
            # The last jump gave no rock: live in Hatir, the beacon sat in open space 7 km from the
            # belt, and every jump would land there again.
            decide("beacon_jump", done=False, reason="last_jump_gave_no_rock")
            return False
        press("N")
        time.sleep(map_settle)
        image = capture()
        galaxy["open"] = map_shown(image)
        point = sector_point(image, result["sector"]) if galaxy["open"] else None
        card = None
        if point:
            click(point[0], point[1], "galaxy_own_sector")
            time.sleep(map_settle)
            card = capture()
        scale = map_scale(image) if image is not None else None
        if not card_shown(card, point, scale):
            galaxy["no_card"] = galaxy.get("no_card", 0) + 1
            decide("beacon_jump", done=False, map=galaxy["open"], sector=result["sector"], card=False)
            if galaxy["open"] and not close_galaxy():
                raise RuntimeError("galaxy_map_left_open")
            return False
        row = beacon_point(card, point, scale)
        if row is None:
            decide("beacon_jump", done=False, sector=result["sector"], card=True, row=None)
            if not close_galaxy():
                raise RuntimeError("galaxy_map_left_open")
            return False
        click(row[0], row[1], "galaxy_jump_beacon")
        jumps[0] += 1
        jumped_with[0] = sum(mined.values())
        decide("beacon_jump", done=True, sector=result["sector"], row=row, jumps=jumps[0])
        time.sleep(map_settle)
        if map_shown(capture()) and not close_galaxy():
            raise RuntimeError("galaxy_map_left_open")
        galaxy["open"] = False
        # The jump charges, then moves the ship; frames of the first one are kept to learn it.
        folder = diagnostic.directory / f"jump-{jumps[0]:02d}"
        until = time.monotonic() + jump_seconds
        shot = 0
        while time.monotonic() < until and not canceled():
            time.sleep(3.)
            frame_now = capture()
            if jumps[0] == 1 and frame_now is not None and shot < 15:
                try:
                    folder.mkdir(exist_ok=True)
                    frame_now.save(folder / f"{shot:02d}.png")
                except OSError:
                    pass
                shot += 1
            publish("jumping", seconds=round(until - time.monotonic()))
        # A new place: the rocks are unscanned again, and the dry-field clock starts over.
        spot.update(turns=0, scanned=0, first=None, turning=True, dark_turns=0, pitches=0, skip=[])
        prefer[0] = None
        tried.clear()
        last_rock[0] = time.monotonic()
        guard["hull"].clear()
        guard["drain"].clear()
        return True

    def transit(within=None):
        """Nothing in reach here: fly to the nearest wanted rock this view showed scanned past the pick
        range, else the nearest rock this view's scan pass saw beyond the scanner (up to
        `transit_range`), at cruise speed, and mine on there; tried before a beacon
        jump. Live in Hatir, the beacon sat in open space 7 km from the belt, and a dry field beside
        scanned rocks 1.5-2.5 km off jumped there. Not twice without a rock between. `within`: only
        wanted rocks this near (a slight move), no unscanned ones."""
        if not transit_range or transits[0] and sum(mined.values()) == transited_with[0]:
            return False
        # Wanted rocks this view showed scanned go first (live in Hatir: three Tylium rocks at 2.6 km
        # stood in view while the run ended no_rocks_in_view), then the unscanned ones past the scanner.
        # The one with the most wanted rocks around it first (the user, 2026-11-28: scan more, then
        # move slightly where there is most to mine).
        rows = [sorted((row for row in found if max_target_distance < row["distance"] <= (within or transit_range)),
                       key=lambda row: (-row.get("around", 0), row["distance"]))[:3]
                for found in (spot.get("far_wanted", ()), () if within else spot.get("far", ()))]
        for row in rows[0] + rows[1]:
            if canceled():
                return False
            at = click(row["point"][0], row["point"][1], "mining_transit_select")
            target = selected(fresh(at + .3))
            if target is None or target["distance"] <= max_target_distance:
                continue
            if target["resource"] is not None and target["resource"] not in resources:
                continue  # a marker that reads another resource: not flown to
            if toward_platform(capture(), row["point"], target["distance"]):
                skipped["by_platform"] += 1
                continue
            if not regenerate():
                return False
            transits[0] += 1
            transited_with[0] = sum(mined.values())
            decide("transit", distance=round(target["distance"]))
            outcome = approach({**target, "point": list(row["point"]), "box": None},
                               seconds=target["distance"] / (.6 * (cruise_speed or 30)) + 60)
            stop_ship()
            rest = selected(latest())
            decide("transit_end", outcome=outcome, distance=rest["distance"] if rest else None)
            spot.update(turns=0, scanned=0, first=None, turning=True, dark_turns=0, pitches=0, skip=[], far=[],
                        far_wanted=[])
            last_rock[0] = time.monotonic()
            return True
        return False

    def reread_sector():
        """The sector off the top bar now, before the map hides it. Live 2026-11-27 the start's read
        took "H?I? ? ??" for Hatir (its "H?IR" a minute later), the map had no such circle, and
        every reset jump of the run was skipped; a failed read keeps the last one."""
        try:
            result["sector"] = read_sector(capture()) or result.get("sector")
        except Exception:
            pass
        return result.get("sector")

    def look_at_galaxy():
        """The field ran dry: the user resets it with a beacon jump from the galaxy map. The jump
        is not built yet, so the map (N) is opened, kept as galaxy-map.png to measure it from, and
        closed again (N, else Escape)."""
        if not galaxy_look:
            return
        press("N")
        time.sleep(map_settle)
        image = capture()
        shown = map_shown(image)
        galaxy["open"] = shown
        try:
            if image is not None:
                image.save(diagnostic.directory / "galaxy-map.png")
        except OSError:
            pass  # evidence only
        point = sector_point(image, result.get("sector")) if shown else None
        if point:
            # The sector's card (distance, Jump to: Sector / Beacon), to measure the jump from.
            click(point[0], point[1], "galaxy_own_sector")
            time.sleep(map_settle)
            card = capture()
            try:
                if card is not None:
                    card.save(diagnostic.directory / "galaxy-card.png")
            except OSError:
                pass
        closed = close_galaxy() if shown else True
        decide("galaxy_map", shown=shown, closed=closed, sector=result.get("sector"), clicked=point)
        if not closed:
            raise RuntimeError("galaxy_map_left_open")

    def close_galaxy():
        """N closes the map, else Escape; True once it is gone. Looked at first: live in Hatir after
        its outpost retreated, the click on the own sector closed the map, N opened it again and
        Escape left it open."""
        for key in (None, "N", "Escape"):
            if key:
                press(key)
                time.sleep(map_settle)
            if not map_shown(capture()):
                galaxy["open"] = False
                return True
        return False

    def scan_pass(stop_when, skip=()):
        """One visible scan pass from here; `stop_when(row)` ends it on a rock to mine now."""
        wait_focus()
        dialog_wait()
        outcome = pass_runner(output / f"scan-{result['scans'] + 1:03d}", colour_within=fire_from,
                              skip=list(spot["skip"]) + list(skip), scan_within=scan_reach,
                              stop_when=stop_when, on_image=rewards.offer)
        result["scans"] += 1
        return outcome

    def learn(outcome):
        """What a pass found: the nearest wanted rock to try first (prefer), and the points to
        leave from this spot."""
        rows = (outcome.get("visible_scan") or {}).get("rows", ())
        near = [row for row in rows if row.get("status") in ("scan_color_observed", "already_scanned")
                and row.get("point")
                and row.get("resource") in resources and type(row.get("distance")) in (int, float)]
        prefer[0] = min(near, key=lambda row: row["distance"]) if near else None
        # Learnt here: points with nothing on them, rocks not wanted, out of reach, or empty
        # (no colour after the Z presses). Live, each pass re-clicked the same ones.
        spot["skip"] += [tuple(row["point"]) for row in rows if row.get("point") and (
            row.get("status") in ("selection_unverified", "scan_sent_result_unverified", "beyond_reach",
                                  "outside_scanner_range")
            or row.get("status") in ("already_scanned", "scan_color_observed")
            and row.get("resource") not in resources)]
        far = [row for row in rows if row.get("status") == "outside_scanner_range" and row.get("distance")]
        spot["far"] = [row for row in far if row.get("point")]
        spot["scanned"] += sum(row.get("status") in ("scan_color_observed", "already_scanned") for row in rows)
        decide("scanned", found=sum(row.get("status") == "scan_color_observed" for row in rows),
               far=len(far))

    def turn(toward=turn_point, released=False):
        """Turn the stopped ship to the next view: a click on empty space at the edge
        (`toward(image)` picks it), then wait for the view to change and hold still for
        the next pass. False when the view did not change (the camera may be held on a
        selected target): the caller moves instead of turning in circles."""
        image = capture()
        point = toward(image) if image is not None else None
        if point is None:
            decide("turn_failed", reason="no_clear_space_to_click")
            return False
        before = view_fingerprint(image)
        if spot["first"] is None:
            spot["first"] = before
        publish("turning")
        # Right-click: it sets the ship's orientation, also while stopped. Live, left clicks on
        # empty space barely turned the stopped line ship in ten minutes.
        click(point["x"], point["y"], "mining_turn", button="right")
        changed, last, still = False, None, 0
        deadline = time.monotonic() + turn_settle
        while time.monotonic() < deadline and not canceled():
            time.sleep(.3)
            current = view_fingerprint(capture())
            changed = changed or not same_view(before, current)
            still = still + 1 if last is not None and same_view(last, current) else 0
            last = current
            if changed and still >= 2:
                break
        if field(latest(), "speed"):
            moving_state["on"] = True  # the click set the ship moving: stop it before scanning
            stop_ship()
        if not changed and not released and field(latest(), "distance") is not None:
            # The game's Target camera holds on a selection (live: in empty sky the turn left
            # the view as it was, twice, and the run ended). C drops it; turn once more.
            press("C")
            decide("selection_dropped")
            return turn(toward=toward, released=True)
        if not changed:
            decide("turn_failed", reason="view_did_not_change")
            return False
        spot["turns"] += 1
        spot["skip"] = []  # a new view: the points learnt are elsewhere now
        around = same_view(spot["first"], last)
        decide("turned", view=spot["turns"] + 1, around=around)
        return not around

    def move_on():
        """A dry field with no far rock and no beacon: fly up to `move_on_distance` toward the
        densest rocks in view and mine on there. False once `move_ons` moves in a row gave no rock,
        or when no cluster shows to fly to."""
        total = sum(mined.values())
        if total != moved_on["mined"]:
            moved_on.update(count=0, mined=total)  # a rock since the last move: the count starts over
        if moved_on["count"] >= move_ons:
            decide("move_on", done=False, reason="moves_without_rock", moves=moved_on["count"])
            return False
        if not regenerate():
            return False
        if not roam(distance=move_on_distance):
            decide("move_on", done=False, reason="no_cluster_in_view")
            return False
        moved_on["count"] += 1
        decide("move_on", done=True, moves=moved_on["count"])
        last_rock[0] = time.monotonic()
        return True

    def roam(distance=None):
        """Fly up to `distance` (`roam_distance`) toward a cluster of rocks picked at random (any
        field will do: rocks are everywhere); distance from the HUD speed."""
        distance = distance or roam_distance
        image = capture()
        heading = dense_heading(image, choose=choose) if image is not None else None
        if heading and toward_platform(image, (heading["x"], heading["y"]), distance):
            # Another cluster, once: none (or the same) and this view has no move.
            again = dense_heading(image, choose=choose)
            heading = None if not again or (again["x"], again["y"]) == (heading["x"], heading["y"]) or \
                toward_platform(image, (again["x"], again["y"]), distance) else again
            if heading is None:
                decide("platform_ahead")
                return False
        if not heading:
            # No rocks to fly toward: flying straight ahead left the field (live, three moves
            # took the ship from 4 to 5.2 km off the nearest rock). The run ends instead.
            return False
        heading = {**heading, "kind": "random_rocks"}
        click(heading["x"], heading["y"], "mining_roam_heading", button="right")
        spot.update(turns=0, scanned=0, first=None, turning=True, dark_turns=0, pitches=0, skip=[])
        time.sleep(turn_seconds)
        check_threats()
        moving_state["on"] = True
        result["final_stop_observed"] = False
        bumped["on"] = False
        last, travelled, speed = press("PageUp"), 0., 0.
        result["moves"] += 1
        deadline = time.monotonic() + approach_seconds
        while time.monotonic() < deadline and travelled < distance - 150:
            if canceled():
                break
            snapshot = fresh(last)
            if snapshot is None:
                continue
            if bumped["on"]:
                bumped["on"] = False
                break
            if hull_lost(snapshot):
                raise RuntimeError("hull_below_half_while_moving")
            reading = field(snapshot, "speed")
            speed = reading if type(reading) in (int, float) and reading >= 0 else speed
            travelled += speed * (snapshot.acquired_at - last)
            last = snapshot.acquired_at
            publish("roaming", travelled_m=round(travelled), heading=heading)
        stop_ship()
        result.setdefault("roams", []).append({"heading": heading, "travelled_m": round(travelled)})
        decide("roamed", heading=heading["kind"], travelled_m=round(travelled))
        return True

    def read_yield(resource, entry, image=None, **details):
        """Credits this rock with its line off the combat log ("+ 7873 X Tylium"), or takes it off
        the mined count when there is none: its lasers went off but it paid nothing (live
        2026-12-06 in Hatir: the ship turned onto a second rock, the first left the laser's reach,
        and the game's counters rose by the second rock's line alone). `image`: a capture taken
        `yield_delay` or more after the kill (the volley's own), else one is waited for."""
        if image is None:
            publish("collecting", resource=resource)
            time.sleep(yield_delay)
            image = capture()
        if image is not None:
            rewards.see(image)
        line = rewards.claim(resource)
        if line is None:
            mined[resource] -= 1
            if not mined[resource]:
                del mined[resource]
            skipped["no_reward"] += 1
            entry["outcome"] = "no_reward"
            decide("skipped", step="mining", outcome="no_reward", resource=resource, **details)
            return
        # The log names what the rock paid; its scan colour can misread (live: Water as Tylium).
        paid = line["item"] or resource
        yields[paid] += line["amount"]
        if paid != resource:
            mined[resource] -= 1
            mined[paid] += 1
            if not mined[resource]:
                del mined[resource]
        entry.update(resource=paid, scanned_as=resource, **{"yield": line["amount"]})
        decide("mined", resource=paid, amount=line["amount"], **details)

    try:
        diagnostic.attach(worker=None, store=None, coordinator=None, backend=backend)
        if map_shown(capture()):
            # Left open (live: a closing N refused), it hides the HUD: nothing reads until it closes.
            galaxy["open"] = True
            dispatcher = dispatcher_factory(backend, diagnostic.journal)
            diagnostic.attach_dispatcher(dispatcher)
            dispatcher.start()
            decide("galaxy_map_closed_at_start", closed=close_galaxy())
            time.sleep(1.)
        try:
            # The sector off the top bar, for the stats per sector (stats.py).
            result["sector"] = read_sector(capture())
        except Exception:
            result["sector"] = None
        if dispatcher is None:
            dispatcher = dispatcher_factory(backend, diagnostic.journal)
            diagnostic.attach_dispatcher(dispatcher)
            dispatcher.start()
        speed = field(latest(), "speed")
        if speed != 0:
            # The user: starting should be dead simple. A moving ship brakes here; a hull under
            # half is mended at the top of the loop. Live 2026-11-26, right after a dashboard
            # restart the speed did not read on a stopped ship, and waiting for a 0 ended the run
            # (stop_not_observed): unread, one PageDown (nothing when stopped) and on; scan passes
            # still wait for a still view.
            decide("braking_at_start", speed=speed)
            if type(speed) in (int, float):
                moving_state["on"] = True
                stop_ship()
            else:
                press("PageDown")
        rewards.switch(capture, lambda x, y: click(x, y, "combat_log_tab"))
        rescanned, empty_moves, restarts = False, 0, 0
        while not canceled() and (targets is None or len(result["targets"]) < targets):
            try:
                # No wait for energy: the user mines on low energy, which comes back in the breaks.
                check_threats()
                if not hull_ok_now(latest()) and not mend():
                    break
                publish("choosing")
                refresh_resources()
                rewards.ensure(capture)
                target = pick_target()
                if target is None:
                    now = time.monotonic()
                    if now - last_rock[0] > dry_seconds:
                        # The user: when we run out of asteroids, jump to the beacon (they reset); with
                        # no beacon, move on in the sector.
                        decide("field_dry", minutes=round((now - last_rock[0]) / 60, 1))
                        if transit() or beacon_jump() or move_on():
                            rescanned, empty_moves = False, 0
                            continue
                        look_at_galaxy()
                        result.update(state="recorded", reason="field_dry")
                        break
                    if rescanned:
                        # Wanted rocks this fresh pass scanned past the reach: fly there now, while the
                        # view still shows them (a turn leaves them behind). A slight move: within the
                        # scanner's reach (tint stays on rocks scanned before, up to 10 km off).
                        if spot.get("far_wanted") and transit(within=scan_reach):
                            rescanned, empty_moves = False, 0
                            continue
                        # Look all around before flying anywhere: moves cost more time than turns.
                        if spot["turning"] and spot["turns"] < turn_views:
                            if turn():
                                rescanned = False
                                continue
                            spot["turning"] = False  # all around, or turning does not change the view here
                        if empty_moves >= roam_moves:
                            if transit() or beacon_jump() or move_on():
                                rescanned, empty_moves = False, 0
                                continue
                            look_at_galaxy()
                            result.update(state="recorded", reason="no_targets_in_reach")
                            break
                        if not regenerate():
                            break
                        decide("none_after_scan", moves=empty_moves + 1, turns=spot["turns"], scanned=spot["scanned"])
                        if not roam():
                            # No cluster on this plane: pitch up, then down twice (back, then below),
                            # looking all around after each. Live, eight turns showed empty sky while
                            # big rocks sat above the view.
                            if spot["pitches"] < 3 and turn(toward=lambda image: pitch_point(
                                    image, up=spot["pitches"] == 0), released=True):
                                spot.update(pitches=spot["pitches"] + 1, turns=0, first=None, turning=True)
                                decide("pitched", up=spot["pitches"] == 1)
                                rescanned = False
                                continue
                            if transit() or beacon_jump():
                                rescanned, empty_moves = False, 0
                                continue
                            look_at_galaxy()
                            result.update(state="recorded", reason="no_rocks_in_view")
                            break
                        empty_moves += 1
                        rescanned = False
                        continue
                    decide("no_scanned_rock")
                    image = capture()
                    if image is not None and too_bright(image) and spot["dark_turns"] < 3:
                        # Bright nebula or rock behind the HUD: no reading holds there. Face darker sky first.
                        spot["dark_turns"] += 1
                        decide("darker_view", brightness=view_brightness(image), card=card_brightness(image))
                        if turn(toward=darkest_turn_point):
                            continue
                    publish("scanning")
                    # A wanted rock scanned in firing range ends the pass: mine it now, scan the rest later.
                    outcome = scan_pass(lambda row: row.get("resource") in resources
                                        and (row.get("distance") or 1e9) <= fire_from)
                    if "not foreground" in str(outcome.get("reason")) and not canceled():
                        decide("scan_again", reason="game_not_in_front")
                        continue  # the pass lost the game's focus: wait for it and scan again
                    if outcome.get("reason") == "dialog_open" and not canceled():
                        dialog_wait()
                        continue
                    if outcome.get("reason") in ("view_changed_restart_scan", "fresh_stopped_scene_with_half_hull_required") \
                            and restarts < 3 and not canceled():
                        # Live: a passing ship ended the pass after one rock, and a pass that
                        # could not read a still scene was refused; both times the run roamed
                        # away from rocks it had not scanned.
                        restarts += 1
                        decide("scan_again", reason=outcome.get("reason"))
                        time.sleep(1.)
                        continue
                    restarts = 0
                    learn(outcome)
                    rescanned = True
                    if outcome.get("reason") == "cancel_requested":
                        break
                    # Far rocks in this view, nothing wanted found, no rock for half the dry time:
                    # fly there now, while the pass's points still match the view (a turn makes
                    # them stale; live, the last views before a dry end showed none).
                    if ((spot.get("far") or spot.get("far_wanted")) and not prefer[0]
                            and time.monotonic() - last_rock[0] > dry_seconds / 2 and transit()):
                        rescanned, empty_moves = False, 0
                    continue
                rescanned, empty_moves = False, 0
                entry = {"identity": target["identity"], "resource": target["resource"],
                         "distance": target["distance"], "hp": target["hp"]}
                result["targets"].append(entry)
                current[0] = {"resource": target["resource"], "distance": target["distance"]}
                decide("picked", resource=target["resource"], distance=round(target["distance"]),
                       approach=target["distance"] > fire_from)
                if target["distance"] > fire_from:
                    publish("approaching", distance=target["distance"])
                    entry["approach"] = approach(target)
                    stop_ship()
                    rest = selected(latest())
                    entry["settled_m"] = rest["distance"] if rest else None
                    decide("settled", distance=entry["settled_m"], aim=round(stop_at))
                    if entry["approach"] not in ("in_range",):
                        weapons(False)
                        tried.append(target["identity"])
                        skipped[entry["approach"]] += 1
                        decide("skipped", step="approaching", outcome=entry["approach"], resource=target["resource"])
                        current[0] = None
                        continue
                    decide("in_range", resource=target["resource"])
                if laser_slots:
                    if not hull_ok_now(latest()) and not mend():
                        break
                    volley(target, entry)
                    current[0] = None
                    continue
                entry["outcome"] = mine(target)
                weapons(False)
                if entry["outcome"] == "mined":
                    entry["mined_at"] = round(time.time(), 1)
                    mined[target["resource"]] += 1
                    last_rock[0] = time.monotonic()
                    read_yield(target["resource"], entry)
                else:
                    tried.append(target["identity"])
                    skipped[entry["outcome"]] += 1
                    decide("skipped", step="mining", outcome=entry["outcome"], resource=target["resource"])
                current[0] = None
            except Threat as exc:
                # A yellow label far enough off: retreat, then mine on where the flight ended. Live in
                # Hatir, interdiction platforms (the split-triangle icon) sit still; a retreat
                # leaves them behind.
                if not (exc.marker and exc.marker.get("colour") == "yellow") or resumed[0] >= yellow_resumes \
                        or canceled():
                    raise
                resumed[0] += 1
                decide("threat", reason=str(exc), resumed=resumed[0])
                retreat(exc.marker)
                guard.update(on=True, looked=0., enemies=[])
                guard["hull"].clear()
                guard["drain"].clear()
                stop_ship()
                if result["reason"] == "destroyed":
                    break
                spot.update(turns=0, scanned=0, first=None, turning=True, dark_turns=0, pitches=0, skip=[])
                rescanned, empty_moves = False, 0
                current[0] = None
        else:
            result.update(state="recorded", reason="stopped" if canceled() else "target_limit_reached")
        if result["reason"] == "not_started":
            result.update(state="recorded", reason="stopped")
    except Threat as exc:
        decide("threat", reason=str(exc), clicks=list(clicks), speeds=list(speeds))
        result.update(state="recorded", reason=str(exc))
        try:
            retreat(exc.marker)
        except Exception as fault:
            error = f"retreat_failure: {type(fault).__name__}: {fault}"
    except Exception as exc:
        error = f"{type(exc).__name__}: {exc}"
        result.update(state="blocked", reason=error)
        event_log.error("auto_mine", "error", exc, state=shown[0])
    finally:
        guard["on"] = False  # cleanup stops the ship and the lasers whatever it sees
        if dispatcher:
            for cleanup in (lambda: weapons(False), lights_out, stop_ship):
                try:
                    cleanup()
                except Exception as exc:
                    error = error or f"cleanup_failure: {type(exc).__name__}: {exc}"
            try:
                shutdown["dispatcher"] = dispatcher.stop(2)
            except Exception as exc:
                shutdown["dispatcher"] = False
                error = error or f"dispatcher_stop_failure: {type(exc).__name__}: {exc}"
        else:
            shutdown["dispatcher"] = True
        try:
            backend.cancel(reason="mining_finished")
            backend.flush_journal()
        except Exception as exc:
            error = error or f"input_cancel_failure: {type(exc).__name__}: {exc}"
        shutdown["input_idle"] = not backend.pending_requests and not backend.held_keys
        shutdown["recognition"] = shutdown["source"] = True  # passes own and close their own
    result["rewards"], result["yield"] = rewards.summary(frame), dict(yields)
    result.update(mined=dict(mined), skipped=dict(skipped), weapons_left_on=g_on["on"] or bool(lit),
                  final_stop_observed=not moving_state["on"], cancel_requested=canceled(),
                  stopped_by=stopped_by(cancel_path))
    current[0] = None
    decide("ended", reason=result["reason"])
    publish("ended", reason=result["reason"])
    report = diagnostic.close(shutdown=shutdown, result=result, error=error)
    report["result"] = plain(result)
    _write_json(diagnostic.directory / "report.json", report)
    return {**result, "run_id": diagnostic.journal.run_id, "shutdown": shutdown,
            "complete_diagnostics": report["complete_diagnostics"]}
