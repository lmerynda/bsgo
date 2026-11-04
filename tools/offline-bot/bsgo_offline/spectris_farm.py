"""Spectris farm: rocket two Light Interdiction Platforms from a parked ship, then small drones.

The player parks the ship between two platforms (~2.5 km), one on each side.
Platforms do not fire back from there. Rockets sit on both sides: slots 1-3
(left) and 6-8 (right). A slot key toggles that slot's autofire at the selected
target; it keeps firing at that target after the selection moves on, and stops
when the target dies (spectris_vision reads the white outline of a firing slot).

States:
- look: find a free side (no slot firing). Click yellow markers, each re-found
  in a fresh image just before the click (a click on empty space turns the
  ship), and read the target card. A platform (max HP 1250) in a free side's
  arc gets that side's keys. The spot has exactly two platforms, one per side:
  each is learned once by its range (constant: the ship is parked) and from
  then on only their markers are clicked, and no other platform is fired at.
  Other markers are clicked only to find a drone under `drone_max_hp`, and only
  once both platforms have died and not come back.
- firing: platforms burning; look again when one dies, or every `relook`
  seconds while a side is free (its platform may be respawning).
- drone: both platforms down (or platforms not chosen): a drone under
  `drone_max_hp` within rocket range is fired at on the very click that
  inspected it: F (all six rockets) when no slot is busy, else a free side's keys. Watched on its card until its
  slots stop (it died). HP not dropping for `stall_seconds` (rockets take
  ~10 s to fly 2.7 km and drones dodge) is noted once; the side stays busy.
- waiting: nothing to shoot: look again after `look_interval`.

Prey "blue" hunts Colonial NPCs by their blue labels instead (live in Gemino: Elite
Vipers among the asteroids). Blue players then look the same as the prey, so no blue
label ends the run; only the hull guard does.

Lasers (G, one on each side at the rear) only once the watched target fires back: a rocket's
launch does not aggro an NPC, only its hit does, so a full volley is in flight before the
first lands and the lasers join once the hull starts dropping. G again when that target
dies. While the hull is dropping the farm keeps fighting; it rests below `hull_rest`
only when nothing is hitting it (live in Gemino, it rested while a 580-HP Elite Viper at
430 m shot it to half hull).

Repair: the shared auto-repair (auto_repair.py), when its setting is on.

Never pressed: F while any rocket slot fires, and any slot key at the end. A slot key with no live
target would start firing at whatever is selected, so firing slots are left to
stop on their own as their targets die. A hull below half ends the run.
"""
from collections import deque
import math
import time

from .auto_repair import AutoRepair
from .program import Program, run_program
from .spectris_vision import hostile_markers, player_markers
from .weapon_slots import SIDES, side_states, slot_states

PLATFORM_HP = 1250


class PlayerNear(RuntimeError):
    """A blue (player) label within range: the farm ends."""
# Until the start-up read of the rockets' tooltip (loadout.py): their 2026-10-29 range, 200 - 2688.89 m.
ROCKET_RANGE = 2680.


class SpectrisFarm(Program):
    name = "spectris_farm"
    initial = "look"
    ends_on = (PlayerNear,)

    def __init__(self, *, platform_hp=PLATFORM_HP, drone_max_hp=1000, platforms=True, drones=True, clicks_per_look=8,
                 look_interval=5., relook=8., poll=2., stall_seconds=120., settle=.4, follow=40, same_platform=80,
                 rocket_range=ROCKET_RANGE, hull_rest=.8, misclick=200, player_range=3000, player_jump=300,
                 pass_seconds=30., pass_metres=20, prey="yellow", hit=20, hit_window=8., rocket_speed=85.,
                 repair_at=1000, repair_wait=60., repair_enabled=lambda: True,
                 rocket_slots=(1, 2, 3, 6, 7, 8), laser_slots=()):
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
        # Which slots hold rockets and which the lasers G fires, from the loadout read at the start
        # (lasers show an optimal range). Live in Gemino the lasers sat in 1 and 8 and rockets in
        # 2-7: the farm took the lasers' outline for busy rockets and fired no rocket for 39 s.
        self.rocket_slots, self.laser_slots = tuple(rocket_slots), tuple(laser_slots)
        self.sides = {"left": tuple(s for s in rocket_slots if s <= 3),
                      "right": tuple(s for s in rocket_slots if s >= 6)}
        self.slots = {}  # the latest slot_states
        self.platform_hp, self.drone_max_hp = platform_hp, drone_max_hp
        self.platforms, self.drones = platforms, drones
        self.clicks_per_look, self.look_interval, self.poll = clicks_per_look, look_interval, poll
        self.stall_seconds, self.settle, self.follow = stall_seconds, settle, follow
        self.relook, self.next_look = relook, 0.   # a free side with no platform found: look again this often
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
        self.down = set()        # sides whose platform died and has not been seen alive since
        self.reset_view = False  # C pressed once since the last look that found something
        # Nothing beyond it is clicked or fired at. The rockets' tooltip (Type F1(M) 'Hounder' Heavy
        # Missile Battery, 2026-10-29): range 200 - 2688.89 m, 85 m/s, reload 9 s, arc 180 degrees.
        # Live, the spot's pair was at 2295 and 2532 m and
        # a third platform at 3409 m lit the right slots gold too: gold is the arc, not the range.
        self.rocket_range = rocket_range
        self.hull_rest, self.misclick, self.player_range = hull_rest, misclick, player_range
        self.player_jump, self.players_seen = player_jump, []  # metres a player may close between looks
        self.engaged = {}        # side -> "platform" | "drone" while its slots fire at it
        self.drone = None        # the drone being watched: {"side", "best", "drop_at", ...}
        self.counts = {"platforms": 0, "drones": 0, "clicks": 0, "stalled": 0}
        self.result.update(counts=self.counts)

    def loop(self):
        # The watched drone's HP sits in every update: a step update carries no extras (live, the
        # panel's Drone box read "HP —" while the card showed 620 / 825).
        return {"counts": dict(self.counts), "engaged": dict(self.engaged), "hp": (self.drone or {}).get("best"),
                "known": {side: known["distance"] for side, known in self.known.items()},
                "inspected": list(self.inspected),
                "limits": {"platform_hp": self.platform_hp, "drone_max_hp": self.drone_max_hp,
                           "platforms": self.platforms, "drones": self.drones, "rocket_range": self.rocket_range,
                           "prey": self.prey}}

    # Readings.
    def view(self, ship):
        """(image, scale, sides) from one fresh capture; a hostile player in range raises."""
        image = ship.capture()
        scale = ship.scale(ship.latest()) or image.size[1] / 1658  # 2160 px at the 1.3025 4K HUD
        near = [] if self.prey == "blue" else             [m["distance"] for m in player_markers(image, scale) if m["distance"] <= self.player_range]
        # Live, a Colonial player destroyed the mining ship in 40 s. Drones fight back (expected);
        # players are the user's call. Only a reading seen on two looks in a row counts: live, the
        # farm stopped for a "player at 392 m" nobody saw (a label cut short among NPCs and HUD).
        again = [d for d in near if any(abs(d - seen) <= self.player_jump for seen in self.players_seen)]
        self.players_seen = near
        if again:
            raise PlayerNear(f"hostile_near: player at {min(again)} m")
        if near:
            self.decide("player_unconfirmed", distance=min(near))
        self.slots = slot_states(image, scale)
        return image, scale, side_states(self.slots, self.sides)

    def hull_check(self, ship):
        if ship.hull_lost(ship.latest()):
            self.result.update(state="recorded", reason="hull_below_half")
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
        """Click the marker nearest `point` in a fresh image; (marker, card, sides) or None.

        The marker must still be within `follow` px: a drone that moved off is not
        clicked at its old spot, where the click would turn the ship.
        """
        image = ship.capture()
        near = [m for m in hostile_markers(image, scale, colour=self.prey)
                if math.hypot(m["x"] - point[0], m["y"] - point[1]) <= self.follow * scale]
        if not near:
            return None
        marker = min(near, key=lambda m: math.hypot(m["x"] - point[0], m["y"] - point[1]))
        at = ship.click(marker["x"], marker["y"], "spectris_select")
        self.counts["clicks"] += 1
        snapshot = ship.fresh(at + self.settle)
        card = ship.card(snapshot)
        image = ship.capture()
        self.slots = slot_states(image, scale)
        return marker, card, side_states(self.slots, self.sides)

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

    def fire(self, ship, side, what):
        for slot in self.sides[side]:
            ship.press(str(slot), reason=f"spectris_{what}_{side}")
        self.engaged[side] = what

    def settle_engaged(self, sides):
        """Sides whose slots stopped firing: their target died."""
        for side in list(self.engaged):
            if not sides[side]["active"]:
                what = self.engaged.pop(side)
                if what == "platform":
                    self.counts["platforms"] += 1
                    self.down.add(side)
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
        if self.players_seen:
            # One look with a player label: start nothing until the next look confirms or clears it.
            time.sleep(self.poll)
            return "look"
        free = [side for side in SIDES if not sides[side]["active"]]
        if not free:
            return "firing"
        # Out of rocket range by its label: not clicked. Three digits are a label partly hidden
        # by a neighbour (2532 read 258), so only four-digit readings are trusted for this.
        now = time.monotonic()
        self.passed = [(distance, until) for distance, until in self.passed if until > now]
        seen = hostile_markers(image, scale, colour=self.prey)
        def remembered(m):
            return any(abs(m["distance"] - d) <= self.pass_metres for d, _ in self.passed)
        trusted = [m for m in seen if type(m["distance"]) is int and m["distance"] >= 1000]
        hidden = sum(1 for m in trusted if m["distance"] <= self.rocket_range and remembered(m))
        markers = [m for m in seen if m not in trusted or not (m["distance"] > self.rocket_range or remembered(m))]
        # Only this spot's two platforms are worked: once both are known, only their markers are
        # clicked (other markers only to find a drone, when both are down). Until then, markers
        # of known platforms first, then the rest nearest the centre.
        learning = self.platforms and len(self.known) < len(SIDES)
        ours = [m for m in markers if self.platform_side(m) in free]
        others = [m for m in markers if self.platform_side(m) is None]
        # Drones only once both platforms are down (a live one's marker can be missed for a moment);
        # a side whose platform was never seen alive counts as down.
        both_down = not self.platforms or all(side in self.down or side not in self.known for side in SIDES)
        candidates = ours + (others if learning or self.drones and both_down and not self.engaged else [])
        tried = 0
        for marker in candidates:
            if not free or tried >= self.clicks_per_look or ship.canceled():
                break
            if marker in others and not learning and self.engaged:
                break  # drones are for when both platforms are down
            tried += 1
            picked = self.select(ship, (marker["x"], marker["y"]), scale)
            if picked is None:
                continue
            clicked, card, sides = picked
            label = clicked.get("distance") if type(clicked.get("distance")) is int and clicked["distance"] >= 1000 else None
            if label and type(card.get("distance")) is int and abs(card["distance"] - label) > self.misclick:
                # The click selected something else (live: a label of 2260 opened a card at 3400 m).
                self.inspected.append({"label": label, "kind": "misclick", "distance": card["distance"]})
                continue
            if card.get("distance") is None and label:
                # The card's range sits on scenery (live: a bright asteroid behind it); the marker's
                # four-digit label is the same range.
                card = {**card, "distance": clicked["distance"]}
            kind = self.kind(card)
            arc = [side for side in SIDES if sides[side]["in_arc"]]
            self.inspected.append({"label": clicked["distance"], "kind": kind, "max_hp": card.get("max_hp"),
                                   "hp": card.get("current_hp"), "distance": card.get("distance"), "arc": arc})
            if (kind == "platform" and not self.platforms or kind == "strong") and card.get("distance"):
                # A platform stays put (the ship is parked): unwanted, it is passed over for the run.
                self.passed.append((card["distance"], math.inf if kind == "platform"
                                    else time.monotonic() + self.pass_seconds))
            if kind == "platform" and not self.platforms:
                continue
            if kind == "strong" and self.drones:
                # Said in the trail: live, the user saw drones in range and no rockets.
                self.decide("drone_too_strong", max_hp=card.get("max_hp"), limit=self.drone_max_hp,
                            distance=card.get("distance"))
            if kind == "platform" and not arc:
                self.decide("platform_out_of_arc", distance=card.get("distance"))
            if kind == "platform" and arc:
                side = arc[0]
                known = self.known.get(side)
                if not (card.get("distance") or 1e9) <= self.rocket_range or \
                        known and abs(card["distance"] - known["distance"]) > self.same_platform:
                    self.decide("other_platform_skipped", side=side, distance=card.get("distance"))
                    continue  # another platform: this spot works its own two only
                self.known[side] = {"distance": card.get("distance") or (known or {}).get("distance"),
                                    "point": (clicked["x"], clicked["y"])}
                self.down.discard(side)
                if side in free:
                    self.fire(ship, side, "platform")
                    free.remove(side)
                    self.decide("platform_fired", side=side, hp=card.get("current_hp"),
                                distance=card.get("distance"))
            elif kind == "drone":
                # Why a small drone is passed over, in its row (live: one at 2549 m, right arc, was
                # neither fired at nor explained).
                why = ("drones_off" if not self.drones else "platforms_alive" if not both_down
                       else "rockets_busy" if self.engaged else "no_free_side_in_arc" if not any(side in free for side in arc)
                       else "out_of_rocket_range" if not (card.get("distance") or 1e9) <= self.rocket_range else None)
                if why:
                    self.inspected[-1]["skipped"] = why
                    continue
                # It is selected by this very click: fire now. A second click would be refused,
                # as the selected target's icon sits in its bracket (live: "drone lost" every time).
                return self.fire_drone(ship, next(side for side in arc if side in free), card, sides)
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
        self.decide("nothing_to_fire", markers=len(markers), tried=tried, passed_over=hidden)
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
            self.counts["drones"] += 1
            self.decide("drone_down", side=drone["side"])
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
        if now - drone["drop_at"] > self.stall_seconds:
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
    options = {key: kwargs.pop(key) for key in ("platform_hp", "drone_max_hp", "platforms", "drones", "clicks_per_look",
                                                 "look_interval", "relook", "poll", "stall_seconds", "settle", "follow",
                                                 "same_platform", "rocket_range", "hull_rest", "misclick", "hit", "hit_window", "rocket_speed", "repair_at", "repair_wait", "repair_enabled", "rocket_slots", "laser_slots",
                                                 "player_range", "player_jump", "pass_seconds", "pass_metres", "prey")
               if key in kwargs}
    return run_program(SpectrisFarm(**options), output, **kwargs)
