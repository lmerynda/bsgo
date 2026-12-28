# Fly to a farm spot by coordinates

Status: built and tested offline 2026-12-22 (tests/fly_to.rs flies a simulated ship); **not flown live yet**.

The user (2026-12-22): one click on Gemino farm makes sure the ship is the Fenrir, jumps to Gemino,
flies to **85.8, 56.1, 0.0** within **400 m**, then starts the NPC farm.

## How it works (routine `fly_to`, dashboard/src/fly_to.rs)

1. **Where**: M opens the sector map; the coordinates in its bottom bar are read (system_map.rs,
   any window size, twice alike), and M closes it. The box cuts off a long line
   ("105.6, -124.8, -0." in Exrun, 2026-12-28): the height may lack its decimal, never its point.
2. **Heading**: the map does not give it, so a 250 m leg straight ahead measures it: the
   displacement is the heading. Something bright in the way turns the ship right first.
3. **Turn**: right-clicks on empty space at the angle wanted, 28 degrees at most per click.
4. **Fly**: PageUp, metres counted from the speed, PageDown early enough to coast to a stop. The map
   is read again and the next leg corrects. Until a leg goes where it was pointed (within 20
   degrees), legs stay under 700 m.
5. **Round**: the way bends round known large bodies (`SPOTS`' `around`). In Gemino that includes the
   hostile structure at the centre, 45 units wide.
   So do the four Cylon stations and the capital ship by the Gemino beacon (off the map 2026-12-24).
   A leg whose metres do not fit the units moved rammed something (live: 837 m for 5.1 units): the
   heading is unknown then, and a new 250 m leg measures it.
6. **At the spot**: turn to what the farm looks at (Gemino: the near planetoid).

It ends as an auto stop with its cause: map_unread, did_not_move, no_headway, speed_unread,
steering_failed, stop_not_observed, spot_not_reached, hull_below_half, destroyed.

## Assumed until flown live

- **Scale:** about 70 m per map unit (2026-12-22: Vipers at 2575 and 2729 m stood 37-38 units off).
  Each leg measures it; before one has, arrival counts 80 m per unit.
- **View:** 60 degrees vertical field of view, the ship pointing at the middle of the view.
- **Small rocks are not avoided**, only the listed bodies. The heights of those bodies are unknown, so
  they are flown round at every height.

## First live run: check

`wingman start fly_to --spot gemino_farm`, then in the run's report.json: each `moved` decision's
`off_degrees` (steering) and the result's `metres_per_unit` (scale).

Another spot is one entry in `fly_to::SPOTS` plus arrive "spot" on its activity
([Hatir](hatir-mining-position.md) is the next candidate).

## Spectris farm (the user, 2026-12-23)

Flown by the user in the Fenrir, read off the map after each move:

1. From the beacon **straight up to height 49.4** (map 80.7, 18.4, 49.4): "only height is relevant".
   Spot field `climb`: the first legs climb at 35 degrees toward the spot until the height is within 3
   units; skipped when the ship is already within 15 units of the spot.
2. Toward the only planetoid, to about 4 km from it: **47.7, -7.2, 32.8**, "our exact spot all 3
   coordinates". Full throttle plus one click on the booster (right of the radar) on legs of 1500 m or
   more; braking as before. (Live, 63 m/s boosted; one PageDown stopped the ship in about 900 m.)
3. There: "turn the ship facing space in between two platforms first. And then move nose down by
   clicking at the bottom of the screen as that provides better camera angle for OCR". The spot faces
   the point **32.1, -27.5, -3.2**, then one right-click 10.8 degrees low (`nose_down`). The platforms
   lie well below the spot, near the planetoid's plane: live 2026-12-24, with the platform cluster
   centred by hand, a short leg went 47.0, -8.0, 34.6 -> 44.4, -11.4, 28.0 (57 degrees down) and the
   markers read 2834-3285 m, about 45 units on. Looking for them by yaw alone (the first version: still
   yellow markers either side of the middle) found at most one at a time and turned a full circle on
   both flights that day; the ship arrives pitched 40-70 degrees, so its yaw sweeps a tilted circle.

The activity flies the Fenrir and starts the Spectris preset: platforms first, drones up to 900 HP.

**The ship keeps its roll** (live 2026-12-24): turns are made in the view's own right and up, and after
a steep one the view's up is no longer the map's, also in the next run. The two flights that ended
steering_failed that day, one climbing at 90 degrees and one at 35, took the ship for level and went
40-160 degrees off; with the roll kept, the same turns predict all six legs within 5 degrees. A run
starts out assuming level; the first leg that goes more than 10 degrees off gives the roll.

**The chat panel takes clicks** (live 2026-12-24, HUD 1.51): the turns 28 degrees left and 10.8 down fell
on it and did nothing, so the first flight with the roll kept still ended steering_failed; without those
clicks its three legs are predicted within 4 degrees. Turn clicks keep off the panel (`clear_near`).

Not flown by Wingman yet: the booster click's place at other HUD
scales, and whether the booster stays on after PageDown.
