"""Spectris farm: one NPC at a time with every weapon, from a parked ship.

The user (2026-12-02): "It should be all and always a single target with all weapons". Live in
Spectris the farm had fired at a platform with one slot key (an old per-side launcher mode wired
to slots 4 and 5, which by then held guns): a single gun on it, no rocket. So there is one way to
fire: select the target, F (every rocket) and G (every gun) at it, watch it until the rockets
stop (it died), then the next one.

States:
- look: click yellow markers within rocket range (squadmates' targets first), each re-found in a
  fresh image just before the click (a click on empty space turns the ship), and read the target
  card. Platforms come first: with Platforms and Drones chosen, small drones are only kept aside
  while the markers are scouted for a platform. A drone over `drone_max_hp` is passed over.
- target: F and G are on it; its HP is watched on the card until its rockets stop. HP not
  dropping for `stall_seconds` is noted once; it stays watched (every weapon is on it).
- waiting: nothing to shoot: look again after `look_interval`.

F and G are toggles. Live in Gemino (2026-11-13), F with rockets firing turned them all off: an F
that left no rocket firing goes again. The game clears G when its target dies; G is pressed off
only while the guns still fire (a stop, the hull guard).

Squad (Hatir, 2026-11-28): beside squadmates, each look also reads their "select their target"
buttons (squad_targets.py). Their targets come first; one that could not be used is passed over
for `pass_seconds`. Out of a squad there are no buttons and nothing changes.

Prey "blue" selects blue markers (live in Gemino: Elite Vipers among the asteroids), with the
same checks.

Hull: below `hull_rest` nothing new starts unless something is hitting the ship (live in Gemino
it rested while a 580-HP Elite Viper shot it to half). Repair: the shared auto-repair, when on.
Ammo: every look reads the shared rocket pool off the slot plates; below `restock_below` the
shared ammo restock buys a batch, when on. A pool that reads 0 ends the run.
"""
from collections import deque
import math
import time

from .ammo_plates import rocket_ammo
from .ammo_restock import AmmoRestock
from .auto_repair import AutoRepair
from .loadout import FARM_RANGE
from .program import Program, run_program
from .spectris_vision import hostile_markers
from .squad_targets import read_squad_targets
from .weapon_slots import slot_states

PLATFORM_HP = 1250


class SpectrisFarm(Program):
    name = "spectris_farm"
    initial = "look"
    # Fight on at any live hull (user, 2026-11-22: "If we stop fighting we will definitely die.
    # We should at most stop looking for new targets"): state_look rests unless under fire.
    hull_floor = 0.

    def __init__(self, *, platform_hp=PLATFORM_HP, drone_max_hp=1000, platforms=True, drones=True, clicks_per_look=8,
                 look_interval=5., poll=2., stall_seconds=120., settle=.4, follow=40,
                 rocket_range=FARM_RANGE, hull_rest=.8, misclick=200,
                 pass_seconds=30., pass_metres=20, prey="yellow", hit=20, hit_window=8.,
                 repair_at=1000, repair_wait=60., repair_enabled=lambda: True,
                 rocket_slots=tuple(range(1, 9)), gun_slots=(),
                 restock_enabled=lambda: True, restock_below=300, restock_batch=2000):
        super().__init__()
        if not (platforms or drones) or prey not in ("yellow", "blue"):
            raise ValueError("targets")
        self.prey = prey  # the label colour clicked: yellow NPCs, or blue (Colonial) NPCs
        # Hull lost by more than `hit` within `hit_window` seconds: something is firing at us.
        self.hit, self.hit_window, self.hulls = hit, hit_window, deque()  # (time, hull)
        self.guns = False  # G pressed on at the watched target
        self.auto_repair = AutoRepair(enabled=repair_enabled, at=repair_at, wait=repair_wait)
        self.restock = AmmoRestock(enabled=restock_enabled, below=restock_below, batch=restock_batch)
        self.ammo = None  # the shared rocket pool at the last look
        # Which slots hold rockets (F) and guns (G): the fit the user set up (loadout.FARM_*).
        self.rocket_slots, self.gun_slots = tuple(rocket_slots), tuple(gun_slots)
        self.slots = {}  # the latest slot_states
        self.platform_hp, self.drone_max_hp = platform_hp, drone_max_hp
        self.platforms, self.drones = platforms, drones
        self.clicks_per_look, self.look_interval, self.poll = clicks_per_look, look_interval, poll
        self.stall_seconds, self.settle, self.follow = stall_seconds, settle, follow
        self.look_id = 0
        self.inspected = deque(maxlen=8)            # what the latest clicks selected, newest last
        # Markers whose click showed nothing to fire at (a drone over the HP limit, a platform not
        # wanted): their range, not clicked again for `pass_seconds`. Live, eleven clicks on
        # 1650-HP drones in a row cost two minutes between kills. Within `pass_metres` only: drones
        # bunch at 2.3-2.6 km, and an 80 m band for 60 s hid small drones too (gaps grew to 99 s).
        self.pass_seconds, self.pass_metres, self.passed = pass_seconds, pass_metres, []  # [(distance, until)]
        self.squad_passed = {}  # squadmate slot -> until: their target was clicked and not usable
        self.reset_view = False  # C pressed once since the last look that found something
        # Nothing beyond it is clicked or fired at (loadout.FARM_RANGE).
        self.rocket_range = rocket_range
        self.hull_rest, self.misclick = hull_rest, misclick
        self.target = None  # the watched target: {"what", "max_hp", "best", "drop_at", "fired_at", "distance"}
        self.counts = {"platforms": 0, "drones": 0, "clicks": 0, "stalled": 0, "squad_picks": 0}
        self.result.update(counts=self.counts)

    def loop(self):
        # The watched target's HP sits in every update: a step update carries no extras (live, the
        # panel's Drone box read "HP —" while the card showed 620 / 825).
        target = self.target or {}
        return {"counts": dict(self.counts), "engaged": {"target": target["what"]} if target else {},
                "hp": target.get("best"), "ammo": self.ammo, "inspected": list(self.inspected),
                "limits": {"platform_hp": self.platform_hp, "drone_max_hp": self.drone_max_hp,
                           "platforms": self.platforms, "drones": self.drones, "rocket_range": self.rocket_range,
                           "prey": self.prey}}

    # Readings.
    def rockets_firing(self):
        return any(self.slots.get(slot, {}).get("active") for slot in self.rocket_slots)

    def guns_firing(self):
        """The gun slots' white outline, or None when the loadout named no guns."""
        return any(self.slots.get(slot, {}).get("active") for slot in self.gun_slots) if self.gun_slots else None

    def in_arc(self):
        """Any rocket slot lit gold: the selected target is where a launcher can reach it."""
        return any(self.slots.get(slot, {}).get("in_arc") for slot in self.rocket_slots)

    def view(self, ship):
        """(image, scale) from one fresh capture; the slots read off it."""
        image = ship.capture()
        scale = ship.scale(ship.latest()) or image.size[1] / 1658  # 2160 px at the 1.3025 4K HUD
        self.slots = slot_states(image, scale)
        return image, scale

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

    def guns_off(self, ship):
        # G is a toggle the game also clears when the target dies: pressed only while they fire.
        if self.guns and self.guns_firing() is False:
            self.guns = False
            ship.cleanup_keys.discard("G")
            self.decide("guns_stopped")
        if self.guns:
            ship.press("G", reason="spectris_guns_off")
            self.guns = False
            ship.cleanup_keys.discard("G")
            self.decide("guns_off")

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
        """Click `marker`; (marker, card, snapshot) once the card has settled."""
        at = ship.click(marker["x"], marker["y"], reason)
        self.counts["clicks"] += 1
        snapshot = ship.fresh(at + self.settle)
        card = ship.card(snapshot)
        self.slots = slot_states(ship.capture(), scale)
        return marker, card, snapshot

    def kind(self, card):
        maximum = card.get("max_hp")
        if card.get("present") is not True or type(maximum) is not int:
            return None
        if maximum == self.platform_hp:
            return "platform" if card.get("current_hp") else "dead"
        return "drone" if maximum < self.drone_max_hp else "strong"

    # States.
    def state_look(self, ship):
        if not self.hull_check(ship):
            return None
        hull, maximum = ship.field(ship.latest(), "hull_current"), ship.field(ship.latest(), "hull_max")
        if type(hull) in (int, float) and type(maximum) in (int, float) and maximum and hull < self.hull_rest * maximum \
                and not self.under_fire():
            # Live, a drone rammed the ship from 2.6 km down to 49 m and took 1170 hull: start
            # nothing new until the hull has regenerated.
            self.decide("hull_recovering", hull=hull, maximum=maximum)
            return "waiting"
        image, scale = self.view(ship)
        self.ammo = rocket_ammo(image, scale, self.rocket_slots)
        slot = self.rocket_slots[-1] if self.rocket_slots else None
        if slot and self.restock.check(ammo=self.ammo, scale=scale, slot=slot, capture=ship.capture,
                                       click=lambda x, y, button: ship.click(x, y, "spectris_restock", button=button),
                                       decide=self.decide, now=time.monotonic()):
            self.counts["restocks"] = self.restock.count
            return "look"  # a fresh look once the panel is closed
        if self.ammo == 0:
            self.result.update(state="recorded", reason="out_of_ammo")
            return None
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
        excluded = {reason: [] for reason in ("out_of_rocket_range", "passed_over")}
        markers = []
        for marker in seen:
            distance = marker["distance"]
            if type(distance) is int and distance >= 1000:
                if distance > self.rocket_range:
                    excluded["out_of_rocket_range"].append(marker)
                    continue
                # With platforms first, a strong drone's range can also be a platform's range.
                if not platform_priority and any(abs(distance - d) <= self.pass_metres for d, _ in self.passed):
                    excluded["passed_over"].append(marker)
                    continue
            markers.append(marker)
        candidates = squad + markers
        self.look_id += 1
        self.trace({"event": "spectris_target_scan", "look_id": self.look_id, "colour": self.prey,
                    "frame_size": image.size, "hud_scale": scale, "vision": vision, "markers_seen": len(seen),
                    "rocket_range": self.rocket_range, "rocket_slots": self.rocket_slots, "gun_slots": self.gun_slots,
                    "squad": squad, "squad_passed": sorted(self.squad_passed), "platform_priority": platform_priority,
                    "platforms_enabled": self.platforms, "drones_enabled": self.drones,
                    "candidate_count": len(candidates), "candidates": candidates[:self.clicks_per_look],
                    "excluded": {reason: {"count": len(markers), "sample": markers[:self.clicks_per_look]}
                                 for reason, markers in excluded.items()}})
        tried = 0
        uninspected, drones = deque(candidates), []
        last_clicked = None
        while (uninspected or drones) and not ship.canceled():
            choosing_drone = not uninspected
            if tried >= self.clicks_per_look and not platform_priority:
                break
            marker = drones.pop() if choosing_drone else uninspected.popleft()
            reuse = choosing_drone and last_clicked is marker
            if not reuse:
                tried += 1
            probe = {"event": "spectris_target_probe", "look_id": self.look_id, "attempt": tried,
                     "requested_marker": marker, "rocket_range": self.rocket_range, "reused_selection": reuse}

            def record_probe(outcome, **detail):
                self.trace({**probe, "outcome": outcome, **detail})
                if "squad_slot" in marker:
                    if outcome.startswith("fire"):
                        self.counts["squad_picks"] += 1
                    elif outcome != "drone_deferred_for_platforms":
                        self.squad_passed[marker["squad_slot"]] = time.monotonic() + self.pass_seconds

            if reuse:
                self.view(ship)
                snapshot = ship.latest()
                clicked, card = marker, ship.card(snapshot)
            else:
                picked = (self.select_squad(ship, marker["squad_slot"], scale) if "squad_slot" in marker
                          else self.select(ship, (marker["x"], marker["y"]), scale))
                if picked is None:
                    record_probe("marker_lost_before_click")
                    continue
                clicked, card, snapshot = picked
                last_clicked = clicked
            kind = self.kind(card)
            probe.update(clicked_marker=clicked, observation_sequence=snapshot.sequence if snapshot else None,
                         card=card, kind=kind, in_arc=self.in_arc(),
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
                                   "hp": card.get("current_hp"), "distance": card.get("distance")})
            if not platform_priority and (kind == "platform" and not self.platforms or kind == "strong") and card.get("distance"):
                # A platform stays put (the ship is parked): unwanted, it is passed over for the run.
                self.passed.append((card["distance"], math.inf if kind == "platform"
                                    else time.monotonic() + self.pass_seconds))
            out_of_range = not (card.get("distance") or 1e9) <= self.rocket_range
            if kind == "platform":
                why = ("platforms_off" if not self.platforms else "platform_out_of_arc" if not self.in_arc()
                       else "platform_range_unreadable" if not card.get("distance")
                       else "platform_out_of_rocket_range" if out_of_range else None)
                if why:
                    self.decide("platform_skipped", why=why, distance=card.get("distance"))
                    record_probe(why)
                    continue
                record_probe("fire_platform")
                return self.fire(ship, card, "platform")
            if kind == "drone":
                why = "drones_off" if not self.drones else "out_of_rocket_range" if out_of_range else None
                if why:
                    self.inspected[-1]["skipped"] = why
                    record_probe(why)
                    continue
                if platform_priority and not choosing_drone:
                    # Keep scouting for a platform. Use this selection directly if it is still
                    # current at the end, since the selected marker's bracket cannot be clicked again.
                    drones.append(clicked)
                    record_probe("drone_deferred_for_platforms")
                    continue
                record_probe("fire_drone")
                return self.fire(ship, card, "drone")
            if kind == "strong" and self.drones:
                # Said in the trail: live, the user saw drones in range and no rockets.
                self.decide("drone_too_strong", max_hp=card.get("max_hp"), limit=self.drone_max_hp,
                            distance=card.get("distance"))
            record_probe({"strong": "drone_too_strong", "dead": "target_dead"}.get(kind, "card_unreadable"))
        if not candidates and ship.card(ship.latest()).get("present") is True and not self.reset_view:
            # The game's Target camera looks at the selection: with a far or friendly ship
            # selected, nothing in range was in view (live). C drops the selection, the camera
            # comes back behind the ship.
            ship.press("C", reason="spectris_view_reset")
            self.reset_view = True
            self.decide("view_reset")
            return "look"
        self.reset_view = False
        hidden = len(excluded["passed_over"])
        self.decide("nothing_to_fire", markers=len(seen) - len(excluded["out_of_rocket_range"]) - hidden,
                    tried=tried, passed_over=hidden)
        return "waiting"

    def fire(self, ship, card, what):
        """F and G: every rocket and every gun on the selected target, watched until the rockets
        stop (it died). F is a toggle: one that turned firing rockets off goes again."""
        busy = self.rockets_firing()
        ship.press("F", reason=f"spectris_{what}_rockets")
        if busy:
            time.sleep(self.settle)
            self.view(ship)
            if not self.rockets_firing():
                ship.press("F", reason=f"spectris_{what}_rockets_again")
                self.decide("f_toggled_off")
        if self.gun_slots and not self.guns_firing():
            ship.press("G", reason=f"spectris_{what}_guns")
            self.guns = True
            ship.cleanup_keys.add("G")  # its off-press passes any gate (a stop, the hull guard)
        now = time.monotonic()
        self.target = {"what": what, "max_hp": card["max_hp"], "best": card.get("current_hp"),
                       "drop_at": now, "fired_at": now, "distance": card.get("distance")}
        self.decide(f"{what}_fired", hp=card.get("current_hp"), max_hp=card["max_hp"],
                    distance=card.get("distance"))
        return "target"

    def state_target(self, ship):
        time.sleep(self.poll)
        if not self.hull_check(ship):
            return None
        snapshot = ship.latest()
        self.view(ship)
        target, now = self.target, time.monotonic()
        if not self.rockets_firing():
            self.counts[target["what"] + "s"] += 1
            self.decide(target["what"] + "_down")
            self.target = None
            self.guns_off(ship)
            return "look"
        hp = ship.card(snapshot).get("current_hp")
        if type(hp) is int and (target["best"] is None or hp < target["best"]):
            target.update(best=hp, drop_at=now)
        self.publish()
        if now - target["drop_at"] > self.stall_seconds and not target.get("stalled"):
            # Every weapon is on it: there is nothing else to fire with, so it stays watched.
            target["stalled"] = True
            self.counts["stalled"] += 1
            self.decide("target_stalled", what=target["what"], hp=target["best"])
        return "target"

    def state_waiting(self, ship):
        time.sleep(self.look_interval)
        return "look"

    def cleanup(self, ship):
        self.guns_off(ship)  # a stop or the hull guard mid-fight still switches them off

    def finish(self, ship):
        return {"counts": dict(self.counts), "target_at_end": self.target and self.target["what"]}


def run_spectris_farm(output, **kwargs):
    options = {key: kwargs.pop(key) for key in ("restock_enabled", "restock_below", "restock_batch",
                                                 "platform_hp", "drone_max_hp", "platforms", "drones", "clicks_per_look",
                                                 "look_interval", "poll", "stall_seconds", "settle", "follow",
                                                 "rocket_range", "hull_rest", "misclick", "hit", "hit_window",
                                                 "repair_at", "repair_wait", "repair_enabled", "rocket_slots", "gun_slots",
                                                 "pass_seconds", "pass_metres", "prey")
               if key in kwargs}
    return run_program(SpectrisFarm(**options), output, **kwargs)
