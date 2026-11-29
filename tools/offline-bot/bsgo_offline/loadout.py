"""Auto-mine's start-up read of the ship's weapons: each slot's tooltip, and the farms' fixed fit.

A program on the ship layer: rest the mouse on each weapon slot until its
tooltip shows, read it (weapon_tooltip), then move the mouse off the HUD. The
result, per slot, is the weapon's maximum range and optimal range (None where
the tooltip has none, such as rockets' optimal range, or the slot is empty), its
minimum damage and its reload. Auto-mine takes its laser slots and firing distances from it.
Nothing is clicked or pressed.

The farms (Spectris farm and its Gemino, Bonamist and Hatir uses, and Auto-fight) read nothing:
the user sets the ship up before starting one, and they assume this fit. The user, 2026-11-29:
"we just fire stuff at NPCs below 2,7k range", "we can just assume that we can do it".
"""
import time

from .program import Program, run_program
from .weapon_slots import PLATES, slot_centre
from .weapon_tooltip import TooltipFont, ranges, read_tooltip


# Jormung as read live on 2026-11-28/29: rockets of 2805, 2805 and 2750 m (Damage 55, Reload
# 7.71 s) in slots 1-3, guns of 2000 m (optimal 1320 m) in 4-8.
FARM_ROCKET_SLOTS = (1, 2, 3)
FARM_GUN_SLOTS = (4, 5, 6, 7, 8)
FARM_RANGE = 2700.  # NPCs within this are fired at
FARM_ROCKET_DAMAGE, FARM_ROCKET_RELOAD = 55., 7.71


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
