# Fly to a farm spot by coordinates

Status: built and tested offline 2026-12-22 (tests/fly_to.rs flies a simulated ship); **not flown live yet**.

The user (2026-12-22): one click on Gemino farm makes sure the ship is the Fenrir, jumps to Gemino,
flies to **85.8, 56.1, 0.0** within **400 m**, then starts the NPC farm.

## How it works (routine `fly_to`, dashboard/src/fly_to.rs)

1. **Where**: M opens the sector map; the coordinates in its bottom bar are read (system_map.rs,
   any window size, twice alike), and M closes it.
2. **Heading**: the map does not give it, so a 250 m leg straight ahead measures it: the
   displacement is the heading. Something bright in the way turns the ship right first.
3. **Turn**: right-clicks on empty space at the angle wanted, 28 degrees at most per click.
4. **Fly**: PageUp, metres counted from the speed, PageDown early enough to coast to a stop. The map
   is read again and the next leg corrects. Until a leg goes where it was pointed (within 20
   degrees), legs stay under 700 m.
5. **Round**: the way bends round known large bodies (`SPOTS`' `around`). In Gemino that includes the
   hostile structure at the centre, 45 units wide.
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
