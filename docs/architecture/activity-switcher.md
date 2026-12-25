# Activity switcher: pick what Wingman does, it gets there

Status: 2026-11-24. Built and run live: the panel's Switch to "Hatir asteroid farm" in 51 Bonamist
changed the Jormung for the Hel at the Bonamist outpost, jumped Bonamist → Muninn (Sector row, 28 s)
→ Hatir (Beacon row, 31 s) and started Auto-mine there. Measured sectors only (galaxy_map.SECTORS).

## What the user wants

One panel card: "Now doing: Bonamist farm · Switch to: Hatir asteroid farm". Picking another
activity makes Wingman stop the running routine, travel (several jumps if needed), dock at the
outpost, take out the activity's ship, undock and start the activity's routine.

User decisions (2026-11-24):
- Any owned ship can be taken out in any outpost's hangar: dock wherever the chain is.
- Route: automatic from the galaxy map. A hop is any sector whose distance is not red; the
  Tylium shown is paid.
- Ships: the user's file `dashboard/config/activity-ships.json` names each activity's ship (user,
  2026-12-22: "make ship selection configurable via a file"), read at every switch. Known ships:
  Hel, Jormung, Nidhogg, Fenrir. A missing file or an unknown ship refuses the switch.
- Gemino farm runs from one click (user, 2026-12-22): ship, jumps, the flight to its spot
  ([fly-to-spot](../design/fly-to-spot.md)), the farm. The panel's Gemino farm button and F9 start it.
- The other platform farms' spots are not stored yet: after arriving, the chain stops and asks
  the user to fly to the spot, then starts the farm (a "place the ship, then F9" step).

## Activities

An activity is a preset, the way Gemino and Bonamist farms already are (wingman.py FARMS):

| Activity | Sector | Ship (as shipped) | Arrive at | Routine |
|---|---|---|---|---|
| Hatir asteroid farm | HATIR | Hel | user places ship at 73.8, -69.1, 0.8, facing the first planetoid ([plan](../design/hatir-mining-position.md)) | auto_mine (resources) |
| Bonamist farm | 51 BONAMIST | Jormung | user places ship | spectris_farm, Bonamist preset |
| Spectris farm | SPECTRIS | Fenrir | Wingman climbs to 49.4 over the beacon, flies to 47.7, -7.2, 32.8, faces between the two platforms, nose down | spectris_farm, Spectris preset (platforms, drones to 900 HP) |
| Gemino farm | GEMINO | Fenrir, as fitted | Wingman flies to 85.8, 56.1, 0.0 (±400 m) | spectris_farm, Gemino preset |

## The travel chain

One state machine (a Program, so it gets run_program's decisions, timeline, events and the
observability log's manual/auto stop classification). From what it reads, never from what it
assumes:

1. **where** — sector (sector.py ✅), docked or in space (station bar vs flight HUD: new), ship
   (hangar ship name, or the HUD portrait: new).
2. **stop** the running routine (dashboard API ✅).
3. **ship first, where we are** (user, 2026-11-24): if the current sector has an outpost and the
   ship must change, change it here before any long jump:
   a. **beacon jump in the own sector** — galaxy map (N), click the own sector, "Beacon 0
      Tylium" (Auto-mine's beacon_jump ✅). It lands at the jump beacon, next to the outpost and
      inside dock range: no flying to the outpost.
   b. **dock** — select the outpost, the DOCK button at the top centre (within ~700 m).
   c. **ship** — Hangar, the activity's ship, COMMAND, Ok.
   d. **undock** once the ~29 s countdown ends; wait out "Perform any action to enter".
4. **jump**, hop by hop, in space only: galaxy map (N), click the destination; if it has no jump
   rows (red distance), pick the in-range sector nearest the destination by map distance, jump,
   repeat. The last hop takes the destination's Beacon row. Each sector's map position is
   measured once and kept (galaxy_map.SECTORS has Hatir ✅). ~40 s per jump; Tylium paid as shown.
5. **arrive** — Hatir (the user, 2026-12-15): the mining spot is 73.8, -69.1, 0.8 on the sector
   map, facing the first planetoid right of the outpost; the beacon's side of the field ran dry.
   The switch flies there (fly_to spot `hatir_mining`, facing the planetoid at about 74, -12) and
   starts Auto-mine in place ([plan](../design/hatir-mining-position.md)). Platform spots still stop
   with "fly the <ship> to the farm spot, then press F9".
6. **start** the routine with the activity's request ✅.

If the current sector has no outpost, the chain jumps first (step 4) to the nearest sector with
one, or straight to the destination when its outpost will do, and changes ship there (step 3
b-d after its beacon arrival).

Every step has a timeout and a concrete failure cause (auto stop): `jump_out_of_range`,
`tylium_short`, `dock_failed`, `ship_not_in_hangar`, `game_disconnected`, ...

## Build order (each verified live before the next)

1. ✅ Activities (activities.py) + the panel's Switch card (/api/activity). Reads: docked (the
   station's red button bar), DOCK offered, hangar open, the hangar ship's name (station.py).
2. ✅ Ship change (ship_change.py): select the outpost by its name label, or beacon-jump first;
   dock, Hangar, the ship by its learnt name crop, COMMAND, Ok, undock until the hull reads. The
   ship flown now is known by its hull maximum (Hel 5005, Jormung 7147, Fenrir 4719): no dock for it.
3. ✅ Travel (travel.py): the destination's card; out of range (no rows), measured sectors nearest
   it are tried and the first in range is jumped to on its Sector row; the destination on its
   Beacon row. Arrival: the top bar names another sector and the hull reads.
4. ✅ The chain Bonamist → Hatir asteroid farm (live). The way back to a platform farm ends at its
   sector's beacon with "fly to the spot, then press F9".

## Measured live (2026-11-24, 51 Bonamist, 2560 x 1440 fullscreen, explored with computer use)

- **Finding the outpost**: the system map (grid icon left of the radar) shows every object; a
  hover gives name and range ("Upgraded Cylon Outpost 5484m", "Cylon Jump Beacon 5242m") and
  our coordinates sit at its bottom ("48.2, 114.0, 2.9"). A left-click on an object selects it.
  Coordinates mean a farm spot *can* be stored and flown to later (the user chose "user flies
  there" for now).
- **Dock**: select the outpost, fly at it (PageUp throttle; it was straight ahead after selecting
  from the map), and at ~700 m a **DOCK** button appears at the top centre. One click docks at
  once: no flight-in animation to wait for.
- **Station**: UNDOCK at the top centre; a bottom bar Hangar / Ship Customization / Item Shop /
  Ship Repair / Dradis Contact.
- **Hangar**: a grid of ship thumbnails (owned and buyable: "You haven't enough merits to buy"
  on Nidhogg). Clicking one shows its name at the panel's top left (Advanced Hel, Advanced
  Jormung, ...). **COMMAND** under the ship picture, then a dialog "Do you really want to command
  this ship? Ok / Cancel". After a change the UNDOCK button becomes a ~29 s countdown.
- **Undock**: the UNDOCK button; arrival shows "Perform any action to enter the sector (will
  enter in 10 seconds)", as after a jump.
- **Jumps**: the galaxy map (N) names every sector. Docked, every other sector's distance is
  red and its card has no jump rows: jumps start **in space** only (the own-sector Beacon row is
  offered docked too). In space, an in-range sector's card lists "JUMP TO: Sector N Tylium /
  Beacon N Tylium" (Nastrond 3.2 LY: 711 / 1209; Muninn 7.9 LY: 1769 / 3007). Hatir at 15.6 LY
  is red with no rows: out of range, so Bonamist → Hatir needs a hop (e.g. via Muninn). A big
  circle around the own sector marks the range.
- **Input**: hangar and map-close clicks work as plain clicks; in-flight HUD buttons (DOCK, the
  gear menu) and galaxy-map sector clicks needed a slow press (move, down, 0.15 s, up). Wingman's
  own input backend already clicks the map (Auto-mine's beacon jump).

## Learnt building it (2026-11-24, live)

- The galaxy map panel is not always drawn in the same place (Hatir 51 px higher than on
  11-17): sector points are fractions of the map's red area, found in each frame.
- The own sector's card differs by sector (Bonamist's Beacon row 21 px lower than Hatir's): the
  row is found as the mid-grey button inside the light card, not placed.
- After the beacon jump the outpost is ~450 m off but not selected, so DOCK does not show. A click
  on its name label selects it; a click on its distance label does not.
- The top bar's sector name is tinted pink in Bonamist's red nebula: letters are told by a
  spread under a quarter of their brightness.
- Hovering a hangar thumbnail opens a stats tooltip over the name under the picture and over the
  station bar; the name atop the description panel stays clear. "Advanced Spectre" scores 0.77
  against the Hel's crop, so a match needs 0.92.
- The Hangar button toggles the panel; after Ok, UNDOCK goes to a loading screen first.

## Remaining unknowns

- The active ship before docking (today the change always docks, even for the ship flown now).
- All 47 named sectors are measured from one 2026-11-24 map; X-marked sectors are not. Only the
  Bonamist → Muninn → Hatir route has been flown.
- The Hel's loadout at Hatir (Auto-mine expects it as before).

## The day (`wingman day`, 2026-12-24)

The user's end goal: "just run it automatically every day, including changing ships, taking new
missions in Tartalon". The day is switches in a row, run in the dashboard (like the panel's
Switch), from `dashboard/config/day.json`:

    {"timed": [{"activity": "spectris_farm", "minutes": 45}], "then": "gemino_farm"}

Each timed part switches, then runs its minutes; the next part's switch stops it. The last part
runs on until stopped. A part that cannot switch ends the day with its cause (the operator
incidents take it from there); `stop-everything` ends it. `wingman day status` shows the part
and when it ends. Live 2026-12-24: Spectris 45 min, then the switch to Gemino, the farm running.

Found that day, for what the day should hold:

- **Quests drop out of the list when done.** "DAILY 0/6" in the evening meant six left of the
  morning's twelve, not a reset. Platforms and Drones (daily and weekly) were done, so a Spectris
  part gave nothing more that week. A day picked by the open quests needs the list read
  (Pilot Log > ASSIGNMENTS, below); not built.
- **Missions are Pilot Log (I) > ASSIGNMENTS**, anywhere: each quest with objectives, rewards
  and a COMPLETE button once done, and COMPLETE ALL. 47 Tartalon's ring station has no DOCK (flown
  to right over its hub) and its own card has no Beacon row. What "taking new missions in
  Tartalon" means is the user's to say; nothing is claimed or taken by Wingman yet.
- **Claiming waits for merit room** (the user, 2026-12-24): "We should not claim these missions
  with pvp. Merits gains are capped and we can manage how much we are getting by delaying
  completing that specific mission to the next day so that these merit gains count towards
  separate tomorrow quota." The cap shows in Pilot Log > INFO ("Merit cap (day / week): 500/500
  3174/7000" that evening). A claim step, when built, reads the day cap first and leaves every
  COMPLETE (and COMPLETE ALL) alone while it is full; the PvP mission is never claimed by Wingman.
  The others (the user, same evening): "We can claim all the other missions, but we need to do it
  one by one and you should ask me before collecting them. It is once a day so no big deal to
  have that wait for me." Each row's own COMPLETE, never COMPLETE ALL, and only after the user says
  yes that day.
- Not scheduled: starting the day by itself each day is standing automation, the user's call.
- **Mining takes what the dailies still need** (the user, 2026-12-24): "Once tylium and titanium on
  daily is done, then do mine just water." Mining starts on Tylium and Titanium; when both daily
  rows read 100000/100000, Auto-mine takes Water only (`wingman resources Water`). Done by hand that
  evening; Wingman does not read the quest rows to switch by itself yet. Its scan passes count
  toward Asteroids scanned (daily 150) while it mines.
- **Asteroid scanning while Hatir is Colonial** (the user, 2026-12-25 00:10, after a player killed
  the Hel in Hatir and Exrun's beacon area proved sparse): "Try Gemini, right from the outpost,
  maintain planetoid to the left side while outpost is behind you." So in 227 Gemino the scan run
  starts at the Cylon outpost and heads away from it, the outpost behind the ship and the planetoid
  on its left, and keeps that line as it moves.
- **Scan Field presses Z after every click without checking the selection** (the user,
  2026-12-25: "There is no penalty for hitting scan if the target is not valid. In general the
  approach should be to follow process and catch errors to rectify them or restart the whole
  procedure instead of verifying every single thing."). Measured that night on one Gemino field
  reset by dock/undock: 18 scans in 85 s blind against 15 in 134 s verified.
- **Game rules found while scanning blind** (live 2026-12-25, Gemino):
  - Z on an asteroid that is already scanned opens "CALL MINING SHIP ... COST: 100.0" with Cancel
    and Order; no scan counts while it is up. The scan pass answers Cancel, never Order.
  - Scans sent under the 10 s "Perform any action to enter the sector" banner after undocking do
    not count; the undock waits for it to go.
  - Dock/undock reset the field once and then not on four repeats within 40 minutes: the weekly
    counter, not the reset, says whether a field is fresh.
- Open: the scan line's direction on the map. Three fly_to arrivals by the Gemino outpost showed
  views that do not match the facing fly_to reported, so the line (outpost behind, planetoid on the
  left) waits for the user to confirm it on screen.
