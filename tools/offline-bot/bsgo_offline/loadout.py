"""Wingman's start-up read of the ship's weapons: each slot's tooltip, once per game window.

A program on the ship layer: rest the mouse on each weapon slot until its
tooltip shows, read it (weapon_tooltip), then move the mouse off the HUD. The
result, per slot, is the weapon's maximum range and optimal range (None where
the tooltip has none, such as rockets' optimal range, or the slot is empty), its
minimum damage and its reload. Modes take their ranges from it: Spectris farm its
rocket range and salvo maths, mining its firing distances. Nothing is clicked or pressed.
"""
import time

from .program import Program, run_program
from .weapon_slots import PLATES, slot_centre
from .weapon_tooltip import TooltipFont, ranges, read_tooltip


class ReadLoadout(Program):
    name = "loadout"
    initial = "read"

    def __init__(self, *, slots=tuple(PLATES), settle=1.5, tries=3):
        super().__init__()
        self.slots, self.settle, self.tries = slots, settle, tries
        self.weapons = {}
        self.result.update(weapons=self.weapons)

    def loop(self):
        return {"weapons": dict(self.weapons)}

    def state_read(self, ship):
        image = ship.capture()
        scale = ship.scale(ship.latest()) or image.size[1] / 1658
        font = TooltipFont()
        away = (image.size[0] // 2, image.size[1] // 8)  # over the top of the view, clear of the HUD
        for slot in self.slots:
            x, y = (int(round(v)) for v in slot_centre(slot, image.size, scale))
            stats = None
            for attempt in range(self.tries):
                # Off the HUD first: live, sliding from slot 1 straight to slot 2 showed no tooltip
                # for 2, 3 and 6-8. Then two moves, so the cursor comes to rest on the slot.
                ship.hover(away[0], away[1], reason="loadout_away")
                time.sleep(.3)
                ship.hover(x - 6, y - 6, reason="loadout_slot")
                ship.hover(x, y, reason="loadout_slot")
                time.sleep(self.settle * (attempt + 1))
                stats = read_tooltip(ship.capture(), font)
                if ranges(stats)[0] is not None:
                    break  # a tooltip read without its Range line is tried again (live: most slots once)
            reach, optimal = ranges(stats)
            damage, reload = ((stats or {}).get("Damage") or [None])[0], ((stats or {}).get("Reload") or [None])[0]
            self.weapons[slot] = {"range": reach, "optimal": optimal, "damage": damage, "reload": reload}
            self.decide("weapon_read", slot=slot, range=reach, optimal=optimal, damage=damage, reload=reload)
        # Off the HUD, over the top of the view, so no tooltip stays up.
        ship.hover(away[0], away[1], reason="loadout_done")
        self.result.update(state="recorded", reason="read")
        return None

    def finish(self, ship):
        return {"weapons": dict(self.weapons)}


def read_loadout(output, **kwargs):
    """{slot: {"range", "optimal"}}; run_program's keyword arguments."""
    result = run_program(ReadLoadout(), output, **kwargs)
    return result.get("weapons") or {}


def rocket_range(weapons, default):
    """The longest maximum range over the missile slots that read, else `default`: past a shorter
    launcher's range the others still fire. Live in Gemino, rockets of 2689 and 2750 m."""
    lasers = laser_slots(weapons)
    reach = [w["range"] for slot, w in weapons.items() if w.get("range") and int(slot) not in lasers]
    return max(reach) if reach else default


def rocket_salvo(weapons, default_damage, default_reload):
    """(minimum damage of one rocket, reload in seconds) over the missile slots that read: the
    lowest damage and the longest reload, so a salvo count made from them is never short. Live in
    Gemino (2026-10-29 tooltip): Damage 55 - 150, Reload 9 s."""
    lasers = laser_slots(weapons)
    rockets = [w for slot, w in weapons.items() if int(slot) not in lasers and w.get("range")]
    damage = [w["damage"] for w in rockets if w.get("damage")]
    reload = [w["reload"] for w in rockets if w.get("reload")]
    return (min(damage) if damage else default_damage), (max(reload) if reload else default_reload)


def gun_optimal(weapons):
    """The shortest optimal range over the guns and mining lasers (they show one), or None."""
    optimal = [w["optimal"] for w in weapons.values() if w.get("optimal")]
    return min(optimal) if optimal else None


def laser_slots(weapons):
    """The slots of the guns and mining lasers, in order: they show an optimal range, or the
    range of a slot that did. Live, slot 8's optimal line went unread beside slot 1's identical
    2000 m laser, and it passed for a rocket: nothing past 1990 m was fired at."""
    ranges = {w["range"] for w in weapons.values() if w.get("optimal") and w.get("range")}
    return tuple(sorted(int(slot) for slot, w in weapons.items()
                        if w.get("optimal") or w.get("range") in ranges))


def mining_ranges(weapons, *, fire_from=1200., fire_on=1000., stop_at=700.):
    """Auto-mine's distances from the mining weapons when they read: fire from where the ship
    is up to 85% of their maximum range (less damage past the optimal range, but no flight:
    live in Hatir, a 120 m approach to a rock at 832 m flew into another rock at 30 m/s and
    cost 2640 hull, and one to a rock at 1297 m cost 2462; at 90% of the 1595 m reach four
    lasers did not break a rock at 1407 m in 180 s, while rocks at 1208-1273 m broke); when a flight is needed, weapons on at 85% of
    the optimal range and the stop aimed at 60% of it."""
    optimal = gun_optimal(weapons)
    if optimal:
        reach = min(w["range"] for w in weapons.values() if w.get("optimal") and w.get("range"))
        fire_from = round(min(max(optimal, .85 * reach), 1900.), 1)  # under Auto-mine's 2 km target limit
        fire_on, stop_at = round(min(fire_on, .85 * optimal), 1), round(min(stop_at, .6 * optimal), 1)
    return {"fire_from": fire_from, "fire_on": fire_on, "stop_at": stop_at}
