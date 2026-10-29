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
- drone: both platforms down: one remembered small drone gets the keys of the
  side whose arc it is in; it is watched on its card until it dies, or its HP
  stops dropping for `stall_seconds` (then its keys toggle those slots off).
- waiting: nothing to shoot: look again after `look_interval`.

Never pressed: F, guns, and any slot key at the end. A slot key with no live
target would start firing at whatever is selected, so firing slots are left to
stop on their own as their targets die. A hull below half ends the run.
"""
from collections import deque
import math
import time

from .program import Program, run_program
from .spectris_vision import SIDES, hostile_markers, side_states, slot_states

PLATFORM_HP = 1250


class SpectrisFarm(Program):
    name = "spectris_farm"
    initial = "look"

    def __init__(self, *, platform_hp=PLATFORM_HP, drone_max_hp=1000, drones=True, clicks_per_look=8,
                 look_interval=5., relook=8., poll=2., stall_seconds=25., settle=.4, follow=40, same_platform=80,
                 rocket_range=3000.):
        super().__init__()
        self.platform_hp, self.drone_max_hp, self.drones = platform_hp, drone_max_hp, drones
        self.clicks_per_look, self.look_interval, self.poll = clicks_per_look, look_interval, poll
        self.stall_seconds, self.settle, self.follow = stall_seconds, settle, follow
        self.relook, self.next_look = relook, 0.   # a free side with no platform found: look again this often
        self.inspected = deque(maxlen=8)            # what the latest clicks selected, newest last
        # side -> {"distance", "point"}: the two platforms of this spot, learned once. The ship is
        # parked, so each keeps its range; its screen point moves as the camera follows selections.
        self.known = {}
        self.same_platform = same_platform  # metres: a platform this far from a known one is another
        self.down = set()        # sides whose platform died and has not been seen alive since
        # Nothing beyond it is clicked or fired at. Live, the spot's pair was at 2295 and 2532 m and
        # a third platform at 3409 m lit the right slots gold too: gold is the arc, not the range.
        self.rocket_range = rocket_range
        self.engaged = {}        # side -> "platform" | "drone" while its slots fire at it
        self.drone = None        # the drone being watched: {"side", "best", "drop_at", ...}
        self.counts = {"platforms": 0, "drones": 0, "clicks": 0, "given_up": 0}
        self.result.update(counts=self.counts)

    def loop(self):
        return {"counts": dict(self.counts), "engaged": dict(self.engaged),
                "known": {side: known["distance"] for side, known in self.known.items()},
                "inspected": list(self.inspected),
                "limits": {"platform_hp": self.platform_hp, "drone_max_hp": self.drone_max_hp,
                           "drones": self.drones, "rocket_range": self.rocket_range}}

    # Readings.
    def view(self, ship):
        """(image, scale, sides) from one fresh capture."""
        image = ship.capture()
        scale = ship.scale(ship.latest()) or image.size[1] / 1658  # 2160 px at the 1.3025 4K HUD
        return image, scale, side_states(slot_states(image, scale))

    def hull_check(self, ship):
        if ship.hull_lost(ship.latest()):
            self.result.update(state="recorded", reason="hull_below_half")
            return False
        return True

    def select(self, ship, point, scale):
        """Click the marker nearest `point` in a fresh image; (marker, card, sides) or None.

        The marker must still be within `follow` px: a drone that moved off is not
        clicked at its old spot, where the click would turn the ship.
        """
        image = ship.capture()
        near = [m for m in hostile_markers(image, scale)
                if math.hypot(m["x"] - point[0], m["y"] - point[1]) <= self.follow * scale]
        if not near:
            return None
        marker = min(near, key=lambda m: math.hypot(m["x"] - point[0], m["y"] - point[1]))
        at = ship.click(marker["x"], marker["y"], "spectris_select")
        self.counts["clicks"] += 1
        snapshot = ship.fresh(at + self.settle)
        card = ship.card(snapshot)
        image = ship.capture()
        return marker, card, side_states(slot_states(image, scale))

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
        for slot in SIDES[side]:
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

    # States.
    def state_look(self, ship):
        if not self.hull_check(ship):
            return None
        image, scale, sides = self.view(ship)
        self.settle_engaged(sides)
        free = [side for side in SIDES if not sides[side]["active"]]
        if not free:
            return "firing"
        # Out of rocket range by its label: not clicked. Three digits are a label partly hidden
        # by a neighbour (2532 read 258), so only four-digit readings are trusted for this.
        markers = [m for m in hostile_markers(image, scale)
                   if not (type(m["distance"]) is int and m["distance"] >= 1000 and m["distance"] > self.rocket_range)]
        # Only this spot's two platforms are worked: once both are known, only their markers are
        # clicked (other markers only to find a drone, when both are down). Until then, markers
        # of known platforms first, then the rest nearest the centre.
        learning = len(self.known) < len(SIDES)
        ours = [m for m in markers if self.platform_side(m) in free]
        others = [m for m in markers if self.platform_side(m) is None]
        # Drones only once both platforms are down (a live one's marker can be missed for a moment).
        both_down = self.down >= set(SIDES)
        candidates = ours + (others if learning or self.drones and both_down and not self.engaged else [])
        drone, tried = None, 0
        for marker in candidates:
            if not free or tried >= self.clicks_per_look or ship.canceled():
                break
            if marker in others and not learning and (self.engaged or drone):
                break  # drones are for when both platforms are down; one is enough
            tried += 1
            picked = self.select(ship, (marker["x"], marker["y"]), scale)
            if picked is None:
                continue
            clicked, card, sides = picked
            kind = self.kind(card)
            arc = [side for side in SIDES if sides[side]["in_arc"]]
            self.inspected.append({"label": clicked["distance"], "kind": kind, "max_hp": card.get("max_hp"),
                                   "hp": card.get("current_hp"), "distance": card.get("distance"), "arc": arc})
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
            elif kind == "drone" and drone is None and any(side in free for side in arc) \
                    and (card.get("distance") or 1e9) <= self.rocket_range:
                drone = {"point": (clicked["x"], clicked["y"]), "max_hp": card["max_hp"]}
        self.next_look = time.monotonic() + self.relook
        if self.engaged:
            return "firing"
        if drone and self.drones:
            return self.engage_drone(ship, drone, scale)
        self.decide("nothing_to_fire", markers=len(markers), tried=tried)
        return "waiting"

    def engage_drone(self, ship, drone, scale):
        picked = self.select(ship, drone["point"], scale)
        if picked is None:
            self.decide("drone_lost")
            return "waiting"
        clicked, card, sides = picked
        free = [side for side in SIDES if sides[side]["in_arc"] and not sides[side]["active"]]
        if self.kind(card) != "drone" or card["max_hp"] != drone["max_hp"] or not free:
            self.decide("drone_lost")
            return "look"
        side = free[0]
        self.fire(ship, side, "drone")
        self.drone = {"side": side, "max_hp": card["max_hp"], "best": card.get("current_hp"),
                      "drop_at": time.monotonic()}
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
        if not sides[drone["side"]]["active"]:
            self.engaged.pop(drone["side"], None)
            self.counts["drones"] += 1
            self.decide("drone_down", side=drone["side"])
            self.drone = None
            return "look"
        hp = ship.card(snapshot).get("current_hp")
        if type(hp) is int and (drone["best"] is None or hp < drone["best"]):
            drone.update(best=hp, drop_at=now)
        if now - drone["drop_at"] > self.stall_seconds:
            # Its slots still fire at a target they do not hurt: toggle them off.
            for slot in SIDES[drone["side"]]:
                ship.press(str(slot), reason="spectris_drone_off")
            self.engaged.pop(drone["side"], None)
            self.counts["given_up"] += 1
            self.decide("drone_given_up", side=drone["side"], hp=drone["best"])
            self.drone = None
            return "look"
        return "drone"

    def state_waiting(self, ship):
        time.sleep(self.look_interval)
        return "look"

    def finish(self, ship):
        return {"counts": dict(self.counts), "engaged_at_end": dict(self.engaged)}


def run_spectris_farm(output, **kwargs):
    options = {key: kwargs.pop(key) for key in ("platform_hp", "drone_max_hp", "drones", "clicks_per_look",
                                                 "look_interval", "relook", "poll", "stall_seconds", "settle", "follow",
                                                 "same_platform", "rocket_range")
               if key in kwargs}
    return run_program(SpectrisFarm(**options), output, **kwargs)
