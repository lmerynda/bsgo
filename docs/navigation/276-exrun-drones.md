# Drone farm in 276 Exrun

Choose **Exrun drone farm** in Wingman's Activity picker, or run `wingman switch exrun_drones`.
The dock panel also offers **Exrun drones**. The activity selects the Fenrir, jumps to
276 Exrun if needed, climbs over the belt and points the stopped ship at alpha.

## Before starting

Use the Advanced Fenrir with Hounders in slots 2 through 7 and cannons in 1 and 8.
The activity does not move weapons. It checks that the six launcher plates agree when
readable. The live fit carries unlimited gun rounds. Check the fit in the hangar if
the plates are unreadable or Wingman reports `farm_gear_missing`.

The centre lies outside the mining [safe zone](276-exrun-safe-zone.md). Watch for
Colonials. Wingman checks for two or more blue contacts within 4,200 m before
moving, when turning and about once a second under throttle. While moving, one
blue contact within 3,200 m also triggers a retreat. The farm checks
within 3,000 m at each new target search. Either check stops the activity with
`colonials_nearby`. After a clean automatic stop, the controller requests a jump to
47 Tartalon. During transit, Wingman cuts throttle and boost and checks that speed
is falling so FTL can start charging during the coast. Verify arrival in the travel
log. The game can block jumps in combat.
The check only covers readable labels in the current view. It cannot distinguish
players from NPCs or guarantee escape. Return to a friendly
outpost when done. An idle ship at alpha remains exposed.

## Flight and targets

The first short leg measures the entry heading. Wingman climbs toward height 36,
then approaches (12, -12, 33.5). It shortens the boosted approach to recheck the
map before the final positioning leg. Arrival requires both the usual 400 m position
tolerance and a distance of 35 to 39.5 map units from alpha, roughly 2.6 to 3.0 km.
The drone ranges vary as they orbit. The farm takes visible yellow drones up to
2,000 HP one at a time and ignores squad target buttons. It does not chase.

High-Efficiency Seekers have 825 HP and paid 117 Cubits. High-Efficiency Hunters
have 1,650 HP and paid 169 Cubits. Verify kills against the rewards log and the
Drones mission counter. A lost selection can look like a kill in the combat loop.

## Live checks on 2026-12-29

The manual approach from Muninn stopped at (12.3, -12.9, 33.9). The farm recorded
14 kills, 2,054 Cubits and 400 rockets used in 17 minutes 30 seconds. Hull stayed
full during the trial. A Colonial Rhino destroyed the ship later while it was idle.

The first automatic run from 47 Tartalon entered at (113.3, -43.5, 1.1), climbed
to 36 and corrected from (7.7, -9.2, 38.8) to (11.7, -10.7, 34.9).
It fired on a Hunter at 2,728 m. The 169 Cubits and weekly counter at 43/60
confirmed the kill. Draken and shadow2588 attacked during the engagement and the
Fenrir was destroyed. This run exposed the legacy three-launcher slot mapping.

The second run entered at (116.4, -61.6, -1.1), climbed to 36.5 and met a Colonial
patrol during the boosted crossing. The last map reading was (2, -5.8, 40.9).
Speed readings accounted for 4,577 m over 77 map units, about 21% less than
expected. The patrol destroyed the Fenrir before the farm started. This led to
the shorter approach, in-flight patrol checks and automatic return request.

The third run entered at (117, -41.1, -2.3). During the climb, Wingman detected
blue contacts at 1,625 and 3,002 m and automatically requested 47 Tartalon.
It spent 16 seconds braking before starting travel and was destroyed during the
countdown. This led to the faster checks and earlier handoff during deceleration.

## Original map observations

The drones sit around the **map centre, inside the alpha ring**, with a loose ring of asteroids around them. Positions below are measured on the user's picture, with the scale taken from the ship's own marker and its shown position (19.3, -34.5, -1.9). They are good to about 1 unit. The map does not show their heights.

| Yellow marker | Map x, y |
| --- | --- |
| Selected by the user | 5, -6 |
| Second | 4, 0 |
| Third | 0, 3 |
| Fourth (single triangle) | -1, 2 |

The map also showed yellow markers on two dark rocks at about (-61, -32) and (-46, -58), probably platforms, and a blue marker beside the first at about (-65, -39). No outpost marker was visible at the Cylon outpost's place (92.7, -34.8).
