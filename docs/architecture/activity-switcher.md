# Activity switcher: pick what Wingman does, it gets there

Status: design, 2026-11-24. Nothing built yet beyond the pieces marked ✅.

## What the user wants

One panel card: "Now doing: Bonamist farm · Switch to: Hatir asteroid farm". Picking another
activity makes Wingman stop the running routine, travel (several jumps if needed), dock at the
outpost, take out the activity's ship, undock and start the activity's routine.

User decisions (2026-11-24):
- Any owned ship can be taken out in any outpost's hangar: dock wherever the chain is.
- Route: automatic from the galaxy map. A hop is any sector whose distance is not red; the
  Tylium shown is paid.
- Ships: **Hel** mines (Hatir asteroid farm), **Jormung** (Jormungandr) farms NPCs
  (Bonamist, Spectris, Gemino farms).
- Platform farm spots have no coordinates on screen: after arriving, the chain stops and asks
  the user to fly to the spot, then starts the farm (a "place the ship, then F9" step).

## Activities

An activity is a preset, the way Gemino and Bonamist farms already are (wingman.py FARMS):

| Activity | Sector | Ship | Arrive at | Routine |
|---|---|---|---|---|
| Hatir asteroid farm | HATIR | Hel | sector beacon | auto_mine (resources) |
| Bonamist farm | 51 BONAMIST | Jormung | user places ship | spectris_farm, Bonamist preset |
| Spectris farm | SPECTRIS | Jormung | user places ship | spectris_farm |
| Gemino farm | GEMINO | Jormung | user places ship | spectris_farm, Gemino preset |

## The travel chain

One state machine (a Program, so it gets run_program's decisions, timeline, events and the
observability log's manual/auto stop classification). From what it reads, never from what it
assumes:

1. **where** — sector (sector.py ✅), docked or in space (hangar screen vs flight HUD: new), ship
   (hangar ship name, or the HUD portrait: new).
2. **stop** the running routine (dashboard API ✅).
3. **dock** if the ship must change: select the outpost, dock (new: measure live).
4. **ship** — hangar: pick the activity's ship (new: measure live). Any outpost works.
5. **jump**, hop by hop: galaxy map (N ✅), click the destination; if its distance is red, pick
   the in-range sector nearest the destination by map distance, jump, repeat. Each sector's map
   position is measured once and kept (galaxy_map.SECTORS has Hatir ✅). Jumps can start from the
   hangar (N works docked, memory bsgo-jumping), so dock → swap → jump → arrive at the beacon
   avoids an extra undock. ~40 s per jump; Tylium paid as shown.
6. **undock** (Launch) if still docked (new: measure live).
7. **arrive** — Hatir: at the beacon, Auto-mine's own transit finds rocks ✅. Platform spots: stop
   with "fly to the spot, then press F9" and wait.
8. **start** the routine with the activity's request ✅.

Every step has a timeout and a concrete failure cause (auto stop): `jump_out_of_range`,
`tylium_short`, `dock_failed`, `ship_not_in_hangar`, `game_disconnected`, ...

## Build order (each verified live before the next)

1. Activities + panel card (switch only between routines in the current sector; shows sector,
   ship, docked/in space). Location reads: docked vs in space, ship name.
2. Dock, hangar ship change, undock — measured live at the Bonamist outpost.
3. Galaxy-map jumps to a named sector; multi-hop routing; sector positions learnt per hop.
4. The full chain Bonamist farm → Hatir asteroid farm and back, with the event log.

## Unknowns to measure live

- The dock action: key or button, required range, what the screen shows while docking.
- The hangar: where the ship list is, how a ship is chosen, the Launch button.
- The galaxy map card for another sector: "Jump to: Sector / Beacon" rows, the Tylium cost,
  red distances; the jump's charge-up and arrival dialog (Hatir's is known).
