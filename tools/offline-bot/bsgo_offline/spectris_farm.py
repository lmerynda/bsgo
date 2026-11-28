"""Spectris farm: rocket two Light Interdiction Platforms from a parked ship, then small drones.

The player parks the ship between two platforms (~2.5 km), one on each side.
Platforms do not fire back from there. Launcher 4 works the left platform and
launcher 5 the right. A slot key toggles that slot's autofire at the selected
target; it keeps firing at that target after the selection moves on, and stops
when the target dies (weapon_slots reads its white outline).

States:
- look: find a free side (no slot firing). Click yellow markers, each re-found
  in a fresh image just before the click (a click on empty space turns the
  ship), and read the target card. A platform (max HP 1250) in a free side's
  arc gets that side's assigned launcher. In Platforms-only mode the ship learns the spot's
  two platforms. With Platforms and Drones enabled, it checks known platforms
  first and scouts other visible in-range markers for platforms before firing
  at a drone.
- firing: platforms burning; look again when one dies, or every `relook`
  seconds while a side is free (its platform may be respawning).
- drone: both platforms down (or platforms not chosen): a drone under
  `drone_max_hp` within rocket range is fired at on the very click that
  inspected it: F (all six rockets) when no slot is busy, else a free side's keys. Watched on its card until its
  slots stop (it died). HP not dropping for `stall_seconds` (rockets take
  ~10 s to fly 2.7 km and drones dodge) is noted once; the side stays busy.
- waiting: nothing to shoot: look again after `look_interval`.

All rockets (`all_rockets`, Bonamist): every target gets every rocket. Select it, platform
first, F, watch until its rockets stop (it died), the next. The user (2026-11-24): "in this
mode we should always fire it all ... we should prioritize platform over drones". Bonamist has
one Medium Interdiction Platform of 4250 HP: on launcher 4 alone it burned for minutes.

Salvos (drones, F): a target gets only the salvos its HP needs, then the rockets move on.
salvos = ceil(HP x (1 + buffer) / (4 rockets x the rockets' minimum damage)): four is what
can bear on one target from a parked ship with 180-degree arcs (user, 2026-11-13); more
salvos than needed is fine. F at the target, then F at the next one once that many reloads
have passed, while the first still burns from the rockets in flight. Kills overlap, NPCs
respawn sooner. A committed target clicked again while its rockets are still landing is
passed over; one that lived through them is fired at again for what it has left. F is a
toggle: live in Gemino (2026-11-13), F with rockets firing turned them all off, and a
second F locked them on the new selection while the old target's rockets still landed.
So F goes again whenever the first left no rocket firing.

Squad (Hatir, 2026-11-28): farming beside squadmates, each look also reads their "select their
target" buttons (squad_targets.py) on the same frame. Their targets come first, ahead of the
markers: one click on the button selects it, and the card checks are the same as for a marker
(HP limit, rocket range, rockets in flight). A squadmate's target that could not be used is
passed over for `pass_seconds`. Out of a squad there are no buttons and nothing changes.

Prey "blue" selects blue markers (live in Gemino: Elite Vipers among the
asteroids). Contacts use the same marker, range, target-card and arc checks.

Lasers (G, one on each side at the rear) only once the watched target fires back: a rocket's
launch does not aggro an NPC, only its hit does, so a full volley is in flight before the
first lands and the lasers join once the hull starts dropping. G again when that target
dies. While the hull is dropping the farm keeps fighting; it rests below `hull_rest`
only when nothing is hitting it (live in Gemino, it rested while a 580-HP Elite Viper at
430 m shot it to half hull).

Repair: the shared auto-repair (auto_repair.py), when its setting is on.

Ammo: every look reads the shared rocket pool off the slot plates (ammo_plates.py); below
`restock_below` the shared ammo restock (ammo_restock.py) buys a batch, when its setting is
on. A pool that reads 0 ends the run: F at targets with no rockets only invites fire.

Never pressed: F while any rocket slot fires (without salvos), and any slot key at the end. A slot key with no live
target would start firing at whatever is selected, so firing slots are left to
stop on their own as their targets die. A hull below half ends the run.
"""
from collections import deque
import math
import time

from .ammo_plates import rocket_ammo
from .ammo_restock import AmmoRestock
from .auto_repair import AutoRepair
from .program import Program, run_program
from .spectris_vision import hostile_markers
from .squad_targets import read_squad_targets
from .weapon_slots import SIDES, side_states, slot_states

PLATFORM_HP = 1250
# Until the start-up read of the rockets' tooltip (loadout.py): their 2026-10-29 range, 200 - 2688.89 m.
BASE_ROCKET_RANGE = 2680.
ROCKET_RANGE_MULTIPLIER = 1.10  # ship bonus absent from the weapon tooltip
PLATFORM_LAUNCHERS = {"left": 4, "right": 5}


class SpectrisFarm(Program):
    name = "spectris_farm"
    initial = "look"
    # Fight on at any live hull (user, 2026-11-22: "If we stop fighting we will definitely die.
    # We should at most stop looking for new targets"): state_look rests unless under fire.
    hull_floor = 0.

    def __init__(self, *, platform_hp=PLATFORM_HP, drone_max_hp=1000, platforms=True, drones=True, clicks_per_look=8,
                 look_interval=5., relook=8., poll=2., stall_seconds=120., settle=.4, follow=40, same_platform=80,
                 rocket_range=BASE_ROCKET_RANGE, platform_ranges=None, hull_rest=.8, misclick=200,
                 pass_seconds=30., pass_metres=20, prey="yellow", hit=20, hit_window=8., rocket_speed=85.,
                 repair_at=1000, repair_wait=60., repair_enabled=lambda: True,
                 rocket_slots=tuple(range(1, 9)), laser_slots=(), salvos=False, salvo_rockets=4,
                 salvo_damage=55., salvo_buffer=.3, reload=9., switch_margin=.5,
                 restock_enabled=lambda: True, restock_below=300, restock_batch=2000, all_rockets=False):
        super().__init__()
        if not (platforms or drones) or prey not in ("yellow", "blue"):
            raise ValueError("targets")
        self.prey = prey  # the label colour clicked: yellow NPCs, or blue (Colonial) NPCs
        # Hull lost by more than `hit` within `hit_window` seconds: something is firing at us.
        self.hit, self.hit_window, self.hulls = hit, hit_window, deque()  # (time, hull)
        self.lasers = False  # G pressed on (lasers firing at the watched target)
        # m/s (the rockets' tooltip): the volley needs distance / speed to land. Live, a hull hit
        # 6 s after a volley at 2246 m (26 s of flight) came from another NPC, and G went on early.
        self.rocket_speed = rocket_speed
        self.auto_repair = AutoRepair(enabled=repair_enabled, at=repair_at, wait=repair_wait)
        self.restock = AmmoRestock(enabled=restock_enabled, below=restock_below, batch=restock_batch)
        self.ammo = None  # the shared rocket pool at the last look
        # Which slots hold rockets and which the lasers G fires, from the loadout read at the start
        # (lasers show an optimal range). Live in Gemino the lasers sat in 1 and 8 and rockets in
        # 2-7: the farm took the lasers' outline for busy rockets and fired no rocket for 39 s.
        self.rocket_slots, self.laser_slots = tuple(rocket_slots), tuple(laser_slots)
        self.sides = {side: tuple(slot for slot in slots if slot in self.rocket_slots)
                      for side, slots in SIDES.items()}
        self.platform_launchers = {side: slot for side, slot in PLATFORM_LAUNCHERS.items()
                                   if slot in self.rocket_slots}
        base_ranges = platform_ranges or {}
        self.platform_ranges = {side: round((base_ranges.get(slot) or rocket_range) * ROCKET_RANGE_MULTIPLIER, 2)
                                for side, slot in self.platform_launchers.items()}
        self.slots = {}  # the latest slot_states
        self.platform_hp, self.drone_max_hp = platform_hp, drone_max_hp
        self.all_rockets = all_rockets  # every target gets every rocket (F); see the module notes
        self.platforms, self.drones = platforms, drones
        self.clicks_per_look, self.look_interval, self.poll = clicks_per_look, look_interval, poll
        self.stall_seconds, self.settle, self.follow = stall_seconds, settle, follow
        self.relook, self.next_look = relook, 0.   # a free side with no platform found: look again this often
        self.look_id = 0
        self.inspected = deque(maxlen=8)            # what the latest clicks selected, newest last
        # side -> {"distance", "point"}: the two platforms of this spot, learned once. The ship is
        # parked, so each keeps its range; its screen point moves as the camera follows selections.
        self.known = {}
        self.same_platform = same_platform  # metres: a platform this far from a known one is another
        # Markers whose click showed nothing to fire at (a drone over the HP limit, a platform not
        # wanted): their range, not clicked again for `pass_seconds`. Live, eleven clicks on
        # 1650-HP drones in a row cost two minutes between kills. Within `pass_metres` only: drones
        # bunch at 2.3-2.6 km, and an 80 m band for 60 s hid small drones too (gaps grew to 99 s).
        self.pass_seconds, self.pass_metres, self.passed = pass_seconds, pass_metres, []  # [(distance, until)]
        self.squad_passed = {}  # squadmate slot -> until: their target was clicked and not usable
        self.reset_view = False  # C pressed once since the last look that found something
        # Nothing beyond it is clicked or fired at. The rockets' tooltip (Type F1(M) 'Hounder' Heavy
        # Missile Battery, 2026-10-29): range 200 - 2688.89 m, 85 m/s, reload 9 s, arc 180 degrees.
        # Live, the spot's pair was at 2295 and 2532 m and
        # a third platform at 3409 m lit the right slots gold too: gold is the arc, not the range.
        self.rocket_range = round(rocket_range * ROCKET_RANGE_MULTIPLIER, 2)
        self.hull_rest, self.misclick = hull_rest, misclick
        self.engaged = {}        # side -> "platform" | "drone" while its slots fire at it
        self.drone = None        # the drone being watched: {"side", "best", "drop_at", ...}
        # Salvo firing at drones (see the module notes): rockets per salvo, one rocket's minimum
        # damage and the reload (the rockets' tooltip: Damage 55 - 150, Reload 9 s).
        self.salvos, self.salvo_rockets, self.salvo_damage = salvos, salvo_rockets, salvo_damage
        self.salvo_buffer, self.reload, self.switch_margin = salvo_buffer, reload, switch_margin
        # Targets left to their rockets in flight: {"max_hp", "distance", "until", "locked"}. The
        # latest stays `locked` (the rockets keep firing at it) until F moves them to the next.
        self.commits = []
        self.busy = False  # rockets firing at the last look: their going quiet is the locked target's death
        self.counts = {"platforms": 0, "drones": 0, "clicks": 0, "stalled": 0, "committed": 0, "squad_picks": 0}
        self.result.update(counts=self.counts)

    def loop(self):
        # The watched drone's HP sits in every update: a step update carries no extras (live, the
        # panel's Drone box read "HP —" while the card showed 620 / 825).
        return {"counts": dict(self.counts), "engaged": dict(self.engaged), "hp": (self.drone or {}).get("best"),
                "ammo": self.ammo,
                "known": {side: known["distance"] for side, known in self.known.items()},
                "inspected": list(self.inspected),
                "limits": {"platform_hp": self.platform_hp, "drone_max_hp": self.drone_max_hp,
                           "platforms": self.platforms, "drones": self.drones, "rocket_range": self.rocket_range,
                           "platform_launchers": self.platform_launchers, "platform_ranges": self.platform_ranges,
                           "prey": self.prey, "salvos": self.salvos and {
                               "rockets": self.salvo_rockets, "damage": self.salvo_damage,
                               "buffer": self.salvo_buffer, "reload": self.reload}}}

    # Readings.
    def rocket_sides(self):
        # Identify the side with the outer racks. The two platform launchers can
        # both show gold on the same target, but their active locks still count.
        sides = side_states(self.slots, self.sides)
        for side, launcher in self.platform_launchers.items():
            sides[side]["active"] |= self.slots[launcher]["active"]
        return sides

    def view(self, ship):
        """(image, scale, sides) from one fresh capture."""
        image = ship.capture()
        scale = ship.scale(ship.latest()) or image.size[1] / 1658  # 2160 px at the 1.3025 4K HUD
        self.slots = slot_states(image, scale)
        return image, scale, self.rocket_sides()

    def hull_check(self, ship):
        if ship.hull_lost(ship.latest()):
            self.result.update(state="recorded", reason="hull_lost")
            return False
        hull, now = ship.field(ship.latest(), "hull_current"), time.monotonic()
        if type(hull) in (int, float):
            self.hulls.append((now, hull))
        while self.hulls and now - self.hulls[0][0] > self.hit_window:
            self.hulls.popleft()
        self.repair(ship, hull, now)
        return True

    def repair(self, ship, hull, now):
        snapshot = ship.latest()
        def click(x, y):
            ship.click(x, y, "spectris_repair")
        if self.auto_repair.check(hull=hull, maximum=ship.field(snapshot, "hull_max"), scale=ship.scale(snapshot),
                                  size=lambda: ship.capture().size, now=now, click=click, decide=self.decide):
            self.counts["repairs"] = self.auto_repair.count

    def under_fire(self):
        """The hull dropped by more than `hit` within the window: an NPC is shooting us."""
        return len(self.hulls) > 1 and max(h for _, h in self.hulls) - self.hulls[-1][1] > self.hit

    def lasers_firing(self):
        """The laser slots' white outline, or None when the loadout named no lasers."""
        return any(self.slots.get(slot, {}).get("active") for slot in self.laser_slots) if self.laser_slots else None

    def lasers_off(self, ship):
        # G is a toggle the game also clears when the target dies: pressed only while they fire.
        if self.lasers and self.lasers_firing() is False:
            self.lasers = False
            ship.cleanup_keys.discard("G")
            self.decide("lasers_stopped")
        if self.lasers:
            ship.press("G", reason="spectris_lasers_off")
            self.lasers = False
            ship.cleanup_keys.discard("G")
            self.decide("lasers_off")

    def select(self, ship, point, scale):
        """Click the marker nearest `point` in a fresh image; return its observation or None.

        The marker must still be within `follow` px: a drone that moved off is not
        clicked at its old spot, where the click would turn the ship.
        """
        image = ship.capture()
        near = [m for m in hostile_markers(image, scale, colour=self.prey)
                if math.hypot(m["x"] - point[0], m["y"] - point[1]) <= self.follow * scale]
        if not near:
            return None
        marker = min(near, key=lambda m: math.hypot(m["x"] - point[0], m["y"] - point[1]))
        return self.inspect(ship, marker, scale, "spectris_select")

    def select_squad(self, ship, slot, scale):
        """Click squadmate `slot`'s target button, re-found in a fresh image; as `select`."""
        image = ship.capture()
        button = next((b for b in read_squad_targets(image, scale).get("buttons", ()) if b["slot"] == slot), None)
        if button is None:
            return None
        marker = {"x": button["point"][0], "y": button["point"][1], "distance": None, "squad_slot": slot}
        return self.inspect(ship, marker, scale, "spectris_squad_select")

    def inspect(self, ship, marker, scale, reason):
        """Click `marker`; (marker, card, sides, snapshot) once the card has settled."""
        at = ship.click(marker["x"], marker["y"], reason)
        self.counts["clicks"] += 1
        snapshot = ship.fresh(at + self.settle)
        card = ship.card(snapshot)
        image = ship.capture()
        self.slots = slot_states(image, scale)
        return marker, card, self.rocket_sides(), snapshot

    def platform_side(self, marker):
        """The known platform this marker shows (by its label's range, else its spot), or None."""
        for side, known in self.known.items():
            label = marker.get("distance")
            if type(label) is int and abs(label - known["distance"]) <= self.same_platform:
                return side
        for side, known in self.known.items():
            if math.hypot(marker["x"] - known["point"][0], marker["y"] - known["point"][1]) <= self.follow:
                return side
        return None

    def kind(self, card):
        maximum = card.get("max_hp")
        if card.get("present") is not True or type(maximum) is not int:
            return None
        if maximum == self.platform_hp:
            return "platform" if card.get("current_hp") else "dead"
        return "drone" if maximum < self.drone_max_hp else "strong"

    def salvos_for(self, hp):
        """Salvos that kill `hp` at the rockets' minimum damage, with the buffer for misses."""
        return max(1, math.ceil(hp * (1 + self.salvo_buffer) / (self.salvo_rockets * self.salvo_damage)))

    def in_flight(self, card, now, busy):
        """A committed target whose rockets are still landing, or that the rockets still fire at
        (the same kind of NPC, hurt, near where it was): F at it again would only waste salvos,
        or turn the rockets off."""
        self.commits = [c for c in self.commits if c["until"] > now or c["locked"] and busy]
        hp, maximum, distance = card.get("current_hp"), card.get("max_hp"), card.get("distance")
        return type(hp) is int and type(maximum) is int and hp < maximum and any(
            c["max_hp"] == maximum and (distance is None or abs(c["distance"] - distance) <= 800)
            for c in self.commits)

    def fire(self, ship, side, what):
        slots = (self.platform_launchers[side],) if what == "platform" else self.sides[side]
        for slot in slots:
            ship.press(str(slot), reason=f"spectris_{what}_{side}")
        self.engaged[side] = what

    def settle_engaged(self, sides):
        """Sides whose slots stopped firing: their target died."""
        for side, what in tuple(self.engaged.items()):
            active = (self.slots[self.platform_launchers[side]]["active"]
                      if what == "platform" else sides[side]["active"])
            if not active:
                self.engaged.pop(side)
                if what == "platform":
                    self.counts["platforms"] += 1
                    self.decide("platform_down", side=side)
                else:  # a stalled drone that died after all
                    self.counts["drones"] += 1
                    self.decide("drone_down", side=side)

    # States.
    def state_look(self, ship):
        if not self.hull_check(ship):
            return None
        hull, maximum = ship.field(ship.latest(), "hull_current"), ship.field(ship.latest(), "hull_max")
        if type(hull) in (int, float) and type(maximum) in (int, float) and maximum and hull < self.hull_rest * maximum                 and not self.under_fire():
            # Live, a drone rammed the ship from 2.6 km down to 49 m and took 1170 hull: start
            # nothing new until the hull has regenerated.
            self.decide("hull_recovering", hull=hull, maximum=maximum)
            return "waiting"
        image, scale, sides = self.view(ship)
        self.settle_engaged(sides)
        self.ammo = rocket_ammo(image, scale, self.rocket_slots)
        slot = next((s for s in (3, 6, 2, 7) if s in self.rocket_slots), None)
        if slot and self.restock.check(ammo=self.ammo, scale=scale, slot=slot, capture=ship.capture,
                                       click=lambda x, y, button: ship.click(x, y, "spectris_restock", button=button),
                                       decide=self.decide, now=time.monotonic()):
            self.counts["restocks"] = self.restock.count
            return "look"  # a fresh look once the panel is closed
        if self.ammo == 0:
            self.result.update(state="recorded", reason="out_of_ammo")
            return None
        busy = any(self.slots.get(slot, {}).get("active") for slot in self.rocket_slots)
        if self.salvos and self.drone is None and self.busy and not busy:
            # The rockets left on the last committed target went quiet: it died.
            self.counts["drones"] += 1
            self.decide("drone_down", side="committed")
            for commit in self.commits:
                commit["locked"] = False
        self.busy = busy
        free = [side for side in SIDES if not sides[side]["active"]]
        if self.salvos and self.drone is None and not self.platforms:
            # Rockets still firing at a committed target are free for the next one: F moves them.
            free = list(SIDES)
        if not free:
            return "firing"
        # Out of rocket range by its label: not clicked. Three digits are a label partly hidden
        # by a neighbour (2532 read 258), so only four-digit readings are trusted for this.
        now = time.monotonic()
        self.passed = [(distance, until) for distance, until in self.passed if until > now]
        vision = {}
        seen = hostile_markers(image, scale, colour=self.prey, diagnostics=vision)
        self.squad_passed = {slot: until for slot, until in self.squad_passed.items() if until > now}
        squad = [{"x": b["point"][0], "y": b["point"][1], "distance": None, "squad_slot": b["slot"]}
                 for b in read_squad_targets(image, scale).get("buttons", ()) if b["slot"] not in self.squad_passed]
        platform_priority = self.platforms and self.drones
        learning = self.platforms and len(self.known) < len(SIDES)
        can_probe_others = platform_priority or learning or self.drones and not self.engaged
        excluded = {reason: [] for reason in ("out_of_rocket_range", "passed_over", "known_side_busy", "target_policy")}
        ours, others = [], []
        for marker in seen:
            distance = marker["distance"]
            if type(distance) is int and distance >= 1000:
                if distance > self.rocket_range:
                    excluded["out_of_rocket_range"].append(marker)
                    continue
                # In mixed mode, a prior strong drone's range can also be a platform's range.
                if not platform_priority and any(abs(distance - d) <= self.pass_metres for d, _ in self.passed):
                    excluded["passed_over"].append(marker)
                    continue
            match = self.platform_side(marker)
            if match in free:
                ours.append(marker)
            elif match is not None and not platform_priority:
                excluded["known_side_busy"].append({**marker, "known_side": match})
            elif can_probe_others:
                others.append(marker)
            else:
                excluded["target_policy"].append(marker)
        candidates = squad + ours + others
        self.look_id += 1
        self.trace({"event": "spectris_target_scan", "look_id": self.look_id, "colour": self.prey,
                    "frame_size": image.size, "hud_scale": scale, "vision": vision, "markers_seen": len(seen),
                    "rocket_range": self.rocket_range, "rocket_slots_by_side": self.sides,
                    "platform_launchers": self.platform_launchers, "platform_ranges": self.platform_ranges,
                    "free_sides": free, "known": self.known, "squad": squad, "squad_passed": sorted(self.squad_passed), "learning": learning, "platform_priority": platform_priority,
                    "engaged": self.engaged, "platforms_enabled": self.platforms, "drones_enabled": self.drones,
                    "candidate_count": len(candidates), "candidates": candidates[:self.clicks_per_look],
                    "excluded": {reason: {"count": len(markers), "sample": markers[:self.clicks_per_look]}
                                 for reason, markers in excluded.items()}})
        tried = 0
        uninspected, drones = deque(candidates), []
        last_clicked = None
        platform_found = False
        while (uninspected or drones) and free and not ship.canceled():
            choosing_drone = not uninspected
            if choosing_drone and (platform_found or self.engaged):
                break
            if tried >= self.clicks_per_look and (not platform_priority or self.engaged):
                break
            marker = drones.pop() if choosing_drone else uninspected.popleft()
            reuse = choosing_drone and last_clicked is marker
            if not reuse:
                tried += 1
            probe = {"event": "spectris_target_probe", "look_id": self.look_id, "attempt": tried,
                     "requested_marker": marker, "requested_known_side": self.platform_side(marker),
                     "free_sides": free, "rocket_range": self.rocket_range, "reused_selection": reuse}

            def record_probe(outcome, **detail):
                self.trace({**probe, "outcome": outcome, **detail})
                if "squad_slot" in marker:
                    if outcome.startswith("fire"):
                        self.counts["squad_picks"] += 1
                    elif outcome != "drone_deferred_for_platforms":
                        self.squad_passed[marker["squad_slot"]] = time.monotonic() + self.pass_seconds

            if reuse:
                _, _, sides = self.view(ship)
                snapshot = ship.latest()
                clicked, card = marker, ship.card(snapshot)
            else:
                picked = (self.select_squad(ship, marker["squad_slot"], scale) if "squad_slot" in marker
                          else self.select(ship, (marker["x"], marker["y"]), scale))
                if picked is None:
                    record_probe("marker_lost_before_click")
                    continue
                clicked, card, sides, snapshot = picked
                last_clicked = clicked
            kind = self.kind(card)
            arc = [side for side in SIDES if sides[side]["in_arc"]]
            probe.update(clicked_marker=clicked, observation_sequence=snapshot.sequence if snapshot else None,
                         card=card, kind=kind, arc_sides=arc,
                         rocket_slots={slot: self.slots[slot] for slot in self.rocket_slots})
            label = clicked.get("distance") if type(clicked.get("distance")) is int and clicked["distance"] >= 1000 else None
            if label and type(card.get("distance")) is int and abs(card["distance"] - label) > self.misclick:
                # The click selected something else (live: a label of 2260 opened a card at 3400 m).
                self.inspected.append({"label": label, "kind": "misclick", "distance": card["distance"]})
                record_probe("label_card_range_mismatch")
                continue
            if card.get("distance") is None and label:
                # The card's range sits on scenery (live: a bright asteroid behind it); the marker's
                # four-digit label is the same range.
                card = {**card, "distance": clicked["distance"]}
            probe.update(effective_distance=card.get("distance"))
            self.inspected.append({"label": clicked["distance"], "kind": kind, "max_hp": card.get("max_hp"),
                                   "hp": card.get("current_hp"), "distance": card.get("distance"), "arc": arc})
            if not platform_priority and (kind == "platform" and not self.platforms or kind == "strong") and card.get("distance"):
                # A platform stays put (the ship is parked): unwanted, it is passed over for the run.
                self.passed.append((card["distance"], math.inf if kind == "platform"
                                    else time.monotonic() + self.pass_seconds))
            if kind == "platform" and not self.platforms:
                record_probe("platforms_off")
                continue
            if kind == "strong" and self.drones:
                # Said in the trail: live, the user saw drones in range and no rockets.
                self.decide("drone_too_strong", max_hp=card.get("max_hp"), limit=self.drone_max_hp,
                            distance=card.get("distance"))
            if kind == "platform" and self.all_rockets:
                why = ("platform_out_of_arc" if not arc else "platform_range_unreadable" if not card.get("distance")
                       else "platform_out_of_rocket_range" if card["distance"] > self.rocket_range else None)
                if why:
                    self.decide("other_platform_skipped", distance=card.get("distance"))
                    record_probe(why)
                    continue
                record_probe("fire_platform_all")
                return self.fire_all(ship, card, "platform")
            if kind == "platform":
                if not arc:
                    self.decide("platform_out_of_arc", distance=card.get("distance"))
                    record_probe("platform_out_of_arc")
                    continue
                known_side = self.platform_side(clicked) if len(arc) > 1 else None
                side = known_side if known_side in arc else arc[0]
                launcher = self.platform_launchers.get(side)
                reach = self.platform_ranges.get(side)
                known = self.known.get(side)
                distance = card.get("distance")
                probe.update(platform_launcher=launcher, platform_range=reach)
                if launcher is None:
                    why = "platform_launcher_unavailable"
                elif not distance:
                    why = "platform_range_unreadable"
                elif distance > reach:
                    why = "platform_out_of_rocket_range"
                elif not self.slots[launcher]["in_arc"]:
                    why = "platform_launcher_out_of_arc"
                elif known and not platform_priority and abs(distance - known["distance"]) > self.same_platform:
                    why = "platform_range_differs_from_known_side"
                else:
                    why = None
                if why:
                    self.decide("other_platform_skipped", side=side, distance=card.get("distance"))
                    record_probe(why, chosen_side=side, known_distance=known["distance"] if known else None,
                                 same_platform_tolerance=self.same_platform)
                    continue  # another platform: this spot works its own two only
                platform_found = True
                if side in free or not platform_priority:
                    self.known[side] = {"distance": distance, "point": (clicked["x"], clicked["y"])}
                if side in free:
                    record_probe("fire_platform", chosen_side=side)
                    self.fire(ship, side, "platform")
                    free.remove(side)
                    self.decide("platform_fired", side=side, slot=launcher, hp=card.get("current_hp"),
                                distance=distance)
                else:
                    record_probe("platform_side_busy", chosen_side=side)
            elif kind == "drone" and self.salvos and not self.platforms:
                # No arc check: F locks every rocket on it and whichever is in arc fires. Live in
                # Gemino (2026-11-13) the red damage tint read every slot as out of arc, and an
                # Expert Raptor shot the ship from 7147 to 4000 while nothing was fired back.
                why = ("drones_off" if not self.drones
                       else "out_of_rocket_range" if not (card.get("distance") or 1e9) <= self.rocket_range
                       else "rockets_in_flight" if self.in_flight(card, time.monotonic(), self.busy) else None)
                if why:
                    self.inspected[-1]["skipped"] = why
                    record_probe(why)
                    continue
                record_probe("fire_drone_salvos")
                return self.fire_salvos(ship, card)
            elif kind == "drone":
                # Why a small drone is passed over, in its row (live: one at 2549 m, right arc, was
                # neither fired at nor explained).
                why = ("drones_off" if not self.drones else "platforms_alive" if platform_found
                       else "rockets_busy" if self.engaged else "no_free_side_in_arc" if not any(side in free for side in arc)
                       else "out_of_rocket_range" if not (card.get("distance") or 1e9) <= self.rocket_range else None)
                if why:
                    self.inspected[-1]["skipped"] = why
                    record_probe(why)
                    continue
                if platform_priority and not choosing_drone:
                    # Keep scouting. Use this selection directly if it is still current at
                    # the end, since the selected marker's bracket cannot be clicked again.
                    drones.append(clicked)
                    record_probe("drone_deferred_for_platforms")
                    continue
                side = next(side for side in arc if side in free)
                record_probe("fire_drone", chosen_side=side)
                if self.all_rockets:
                    return self.fire_all(ship, card, "drone")
                return self.fire_drone(ship, side, card, sides)
            else:
                record_probe({"strong": "drone_too_strong", "dead": "target_dead"}.get(kind, "card_unreadable"))
        self.next_look = time.monotonic() + self.relook
        if self.engaged:
            return "firing"
        if not candidates and ship.card(ship.latest()).get("present") is True and not self.reset_view:
            # The game's Target camera looks at the selection: with a far or friendly ship
            # selected, nothing in range was in view (live). C drops the selection, the camera
            # comes back behind the ship; firing slots keep their targets (seen live).
            ship.press("C", reason="spectris_view_reset")
            self.reset_view = True
            self.decide("view_reset")
            return "look"
        self.reset_view = False
        hidden = len(excluded["passed_over"])
        self.decide("nothing_to_fire", markers=len(seen) - len(excluded["out_of_rocket_range"]) - hidden,
                    tried=tried, passed_over=hidden)
        return "waiting"

    def fire_drone(self, ship, side, card, sides):
        """With no rocket slot busy, F locks all six on the drone: whichever side it
        passes fires (live, a drone crossed from left to right and the right never
        fired). Otherwise the free side's keys, as for a platform."""
        if not any(state["active"] for state in sides.values()):
            ship.press("F", reason="spectris_drone_all")
            self.engaged.update(dict.fromkeys(SIDES, "drone"))
            side = "all"
        else:
            self.fire(ship, side, "drone")
        self.drone = {"side": side, "max_hp": card["max_hp"], "best": card.get("current_hp"),
                      "drop_at": time.monotonic(), "fired_at": time.monotonic(), "distance": card.get("distance")}
        self.decide("drone_fired", side=side, hp=card.get("current_hp"), max_hp=card["max_hp"],
                    distance=card.get("distance"))
        return "drone"

    def fire_all(self, ship, card, what):
        """F: every rocket on the selected target, watched until they stop (it died). F is a
        toggle: one that turned firing rockets off goes again."""
        busy = any(self.slots.get(slot, {}).get("active") for slot in self.rocket_slots)
        ship.press("F", reason=f"spectris_{what}_all")
        if busy:
            time.sleep(self.settle)
            image = ship.capture()
            self.slots = slot_states(image, ship.scale(ship.latest()) or image.size[1] / 1658)
            if not any(self.slots.get(slot, {}).get("active") for slot in self.rocket_slots):
                ship.press("F", reason=f"spectris_{what}_all_again")
                self.decide("f_toggled_off")
        now = time.monotonic()
        self.engaged.update(dict.fromkeys(SIDES, what))
        self.drone = {"side": "all", "what": what, "max_hp": card["max_hp"], "best": card.get("current_hp"),
                      "drop_at": now, "fired_at": now, "distance": card.get("distance")}
        self.decide(f"{what}_fired", side="all", hp=card.get("current_hp"), max_hp=card["max_hp"],
                    distance=card.get("distance"))
        return "drone"

    def fire_salvos(self, ship, card):
        """F at the selected drone, and its salvo count. With rockets already firing at a
        committed target, F should move them here; if they all went out instead, F again."""
        busy = any(self.slots.get(slot, {}).get("active") for slot in self.rocket_slots)
        for commit in self.commits:
            commit["locked"] = False  # F moves the rockets here
        ship.press("F", reason="spectris_salvos")
        if busy:
            time.sleep(self.settle)
            image = ship.capture()
            scale = ship.scale(ship.latest()) or image.size[1] / 1658
            self.slots = slot_states(image, scale)
            if not any(self.slots.get(slot, {}).get("active") for slot in self.rocket_slots):
                ship.press("F", reason="spectris_salvos_again")
                self.decide("f_toggled_off")
        hp = card.get("current_hp") if type(card.get("current_hp")) is int else card["max_hp"]
        salvos, now = self.salvos_for(hp), time.monotonic()
        self.engaged.update(dict.fromkeys(SIDES, "drone"))
        # A retarget waits out what is left of the last reload: n reloads give n salvos either way.
        self.drone = {"side": "all", "max_hp": card["max_hp"], "best": hp, "drop_at": now, "fired_at": now,
                      "distance": card.get("distance"), "salvos": salvos,
                      "switch_at": now + salvos * self.reload + self.switch_margin}
        self.decide("salvos_fired", hp=hp, max_hp=card["max_hp"], distance=card.get("distance"),
                    salvos=salvos, retarget=busy)
        return "drone"

    def commit(self, ship):
        """The watched drone has its salvos: leave it to the rockets in flight and look for the next."""
        drone, now = self.drone, time.monotonic()
        flight = (drone["distance"] or self.rocket_range) / self.rocket_speed
        self.commits.append({"max_hp": drone["max_hp"], "distance": drone["distance"] or self.rocket_range,
                             "until": now + flight + 2 * self.reload, "locked": True})
        self.busy = True
        self.counts["committed"] += 1
        self.decide("committed", salvos=drone["salvos"], hp=drone["best"], max_hp=drone["max_hp"],
                    seconds=round(now - drone["fired_at"], 1))
        self.engaged.clear()
        self.drone = None
        self.lasers_off(ship)
        return "look"

    def state_firing(self, ship):
        time.sleep(self.poll)
        if not self.hull_check(ship):
            return None
        _, _, sides = self.view(ship)
        engaged = len(self.engaged)
        self.settle_engaged(sides)
        # A platform died: look for platforms again now; a side left free since the last
        # look only every `relook` seconds (its platform may be respawning).
        if len(self.engaged) < engaged:
            return "look"
        free = any(not sides[side]["active"] for side in SIDES)
        return "look" if free and time.monotonic() >= self.next_look else "firing"

    def state_drone(self, ship):
        time.sleep(self.poll)
        if not self.hull_check(ship):
            return None
        snapshot = ship.latest()
        _, _, sides = self.view(ship)
        drone, now = self.drone, time.monotonic()
        watched = SIDES if drone["side"] == "all" else (drone["side"],)
        rockets = self.rocket_slots if drone["side"] == "all" else self.sides[drone["side"]]
        if not any(self.slots.get(slot, {}).get("active") for slot in rockets):
            for side in watched:
                self.engaged.pop(side, None)
            what = drone.get("what", "drone")
            self.counts[what + "s"] += 1
            self.decide(what + "_down", side=drone["side"])
            self.drone = None
            self.lasers_off(ship)
            return "look"
        landed = now - drone["fired_at"] >= (drone["distance"] or 0) / self.rocket_speed
        if not self.lasers and landed and self.under_fire() and not self.lasers_firing():
            # It fires back: the rockets have landed, the lasers join (G fires at the selection).
            ship.press("G", reason="spectris_lasers_on")
            self.lasers = True
            ship.cleanup_keys.add("G")  # its off-press passes any gate (a stop, the hull guard)
            self.decide("lasers_on", hull=self.hulls[-1][1])
        hp = ship.card(snapshot).get("current_hp")
        if type(hp) is int and (drone["best"] is None or hp < drone["best"]):
            drone.update(best=hp, drop_at=now)
        self.publish()
        if drone.get("switch_at") and now >= drone["switch_at"]:
            return self.commit(ship)
        if self.all_rockets and now - drone["drop_at"] > self.stall_seconds:
            # Every rocket is on it: there is nothing else to fire with, so it stays watched.
            if not drone.get("stalled"):
                drone["stalled"] = True
                self.counts["stalled"] += 1
                self.decide("drone_stalled", side="all", hp=drone["best"])
        elif now - drone["drop_at"] > self.stall_seconds:
            # Never toggled off: a slot key whose target died meanwhile would start firing at
            # whatever is selected (live, an off-press left 1 and 3 on, 2 off). The side stays
            # busy until its slots stop on their own; the other side goes on working.
            self.counts["stalled"] += 1
            self.decide("drone_stalled", side=drone["side"], hp=drone["best"])
            self.drone = None
            self.lasers_off(ship)
            return "look"
        return "drone"

    def state_waiting(self, ship):
        time.sleep(self.look_interval)
        return "look"

    def cleanup(self, ship):
        self.lasers_off(ship)  # a stop or the hull guard mid-fight still switches them off

    def finish(self, ship):
        return {"counts": dict(self.counts), "engaged_at_end": dict(self.engaged)}


def run_spectris_farm(output, **kwargs):
    options = {key: kwargs.pop(key) for key in ("restock_enabled", "restock_below", "restock_batch", "salvos", "salvo_rockets", "salvo_damage", "salvo_buffer",
                                                 "reload", "switch_margin", "platform_hp", "drone_max_hp", "platforms", "drones", "clicks_per_look",
                                                 "look_interval", "relook", "poll", "stall_seconds", "settle", "follow",
                                                 "same_platform", "rocket_range", "platform_ranges", "hull_rest", "misclick", "hit", "hit_window", "rocket_speed", "repair_at", "repair_wait", "repair_enabled", "rocket_slots", "laser_slots",
                                                 "pass_seconds", "pass_metres", "prey", "all_rockets")
               if key in kwargs}
    return run_program(SpectrisFarm(**options), output, **kwargs)
