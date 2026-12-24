# Hatir asteroid mining: the starting position

Status: built 2026-12-24, first live flight pending. The `hatir_mining` switch flies to the spot by
the map ([fly-to-spot](fly-to-spot.md), spot `hatir_mining`), faces the planetoid right of the
outpost (about 74, -12, read off the map from the beacon at 61.0, -85.6) and starts
`auto_mine --in-place`. Resetting should come back here the same way (not built).

## The position

- **Where:** sector map (M) coordinates **73.8, -69.1, 0.8**. The map's bottom bar shows the
  ship's own coordinates next to "Hatir".
- **Facing:** the first planetoid to the right of the outpost. On the map, that is the planetoid
  just inside the outer ring, to the right of and below the centre. The outpost is at the bottom
  of the map, left of the ship.
- **Around:** a dense field of small rocks between the outpost and that planetoid. The user flew
  the ship here. Auto-mine picked a Tylium rock at 719 m within a minute (run c339dd55).
- **Reference frame:** `logs/mining/live-20261003/manual-assist-6ec0236306c14f769ace5208062f518f/frames/02-mapwait.png`
  (the map open at the position; not in the repo).

## Why it matters (what went wrong on 2026-12-15)

Over 46 minutes Auto-mine left this field and mined one rock:

1. **Survey mode broke in a sparse view.** Its views ran out below 25 scanned rocks, so it flew to
   far rocks (4.4 km, then 2.5 km). Each flight started the count again.
2. **Beacon jump.** Meant to reset the asteroids, it put the ship at the beacon by the outpost.
   That side of the field was dry for Tylium, Titanium and Water.
3. **Moves.** Three random 2.5 km moves found nothing, and the run ended with field_dry.

Done so far:

- **`f1c8da3`:** `auto_mine --in-place` stays put: no beacon jumps, moves or long flights; when the
  spot runs dry it waits a minute and scans again.
- **The Hatir activity:** the `hatir_mining` switch now ends with "fly the Hel to 73.8, -69.1,
  0.8 …, then press F9" instead of mining wherever the beacon jump lands.

## The experiment: auto positioning

Goal: from anywhere in Hatir (after the ship change's undock, a beacon jump, or a reset), Wingman
flies to the position, stops there, faces the planetoid, and starts Auto-mine in place.

1. **Read where we are.** Open the sector map (M) and read the coordinates in its bottom bar
   (three numbers). Use the digit reading already used for other HUD numbers. Measured placement
   only: the bar scales with the HUD factor (0.72 now), never fixed pixels. Close the map with M.
2. **Read where the target is.** Two ways to try:
   - On the map: the ship arrow and its view cone give heading. The target is a fixed map point,
     because the sector map is fixed for Hatir. Click the target on the map, if the game steers
     there from a map click.
   - In flight: select the planetoid (or the outpost) and read its distance from the target card.
     Steer by clicking on it and stop by distance.
3. **Fly.** Set heading with a right-click toward the target, then throttle with PageUp. Only
   PageUp and PageDown move the throttle. Brake on approach (PageDown), the way Auto-mine brakes
   at 1 km.
4. **Check.** Re-open the map and read the coordinates again. Accept within a tolerance (try
   0.5 units; measure what one unit is in metres first). Otherwise correct and repeat, at most a
   few times.
5. **Face the planetoid.** Turn until the planetoid is in the centre of the view, or until the
   view cone on the map points at it.
6. **Mine:** `auto_mine --in-place` with the chosen resources.

## Resetting

The reset brings the asteroids back unscanned: a beacon jump, or dock and undock at the outpost
(see the memory note on resetting asteroid scans). Both leave the ship at the outpost or beacon,
not at the position. After a reset, the same positioning (steps 1–6) brings it back. A reset is
used when the field is dry. In place, Auto-mine waits for respawns, so a reset is a
separate, deliberate step: try it when waiting brings nothing for a while (the threshold is part
of the experiment).

## To measure tonight

- How long the flight from the beacon or outpost to the position takes, and how often the first
  heading needs a correction.
- Whether a map click steers the ship (it would save reading headings in flight).
- Rocks per hour at the position with `--in-place`, against Hatir's 24.9 rocks/h across all runs
  (`stats bench`).
- How long respawns take at the position before a reset pays off.

## First manual run (2026-12-16)

Driven by hand with `ui_probe` steps from the outpost undock (60.5, -94.0, 16.0) to 73.2, -70.4, 2.6,
about 2 units from the position, in five legs (about 6 minutes, most of it reading maps).

- **Map clicks do not steer.** A double-click on the target on the sector map left the ship still.
- **Map geometry (HUD 0.72, 2560x1440):** about 7.2 px per map unit, origin at the map's centre
  crosshair, x to the right, the second number up (north), the third is height. The red ring with
  the view cone is centred on the ship. The position is at about (1815, 1221) on the map; the
  planetoid it faces at about (1795, 790), straight north of it.
- **Steering:** a right-click on empty space turns the stopped ship toward that point. A click
  670 px right of the centre turned it about 30 degrees; the turn is only known after flying, from
  the change in map coordinates. Clicks below the centre pitch it down.
- **Distance:** two PageUp presses for 30 s, then two PageDown, covered about 13.7 map units
  (stop included); one press for 10 s about 4.7.
- **Facing:** a right-click on the planetoid itself turned the ship to face it.
- The run ended when the connection dropped (the user left: enemies were taking the outpost).

To automate: read the three coordinates from the map's bottom bar, fly a short leg, re-read to get
the actual bearing, correct with right-clicks, repeat until within about 2 units, then right-click
the planetoid.
