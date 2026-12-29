# Colonial ships: NPC or player

Started 2026-12-28 at the user's word: "We need to start building a database of these colonials as I
think you keep running from NPCs".

**The rule (the user, 2026-12-28): "NPC have only ship name. So there is only as many of them."**
An NPC's label is its ship name alone, often with a rank in front ("Expert Jotunn"). Any other name
is a player. A player's label can add lines: the ship, a title in `[ ]`, a squadron in `< >`. So a
ship name on the second line does not make an NPC; the first line decides.

**How the list grows:** each new blue ship name goes to the user, who says NPC or not. Player names
are not kept here.

## Reading the name

- The label above a ship shows its name only within about 2.2 km (nearest blue marker seen without
  one: 2,203 m; farthest name read: 2,159 m, saved stops of November and December). Farther out there
  is only the marker and the distance.
- A selected ship's name and level stand in the target card, top centre, farther out too. The card
  cuts long names ("Enhanced Raid...", level 95). Not yet tried on a blue ship.

## Ships

| Name | NPC? | Seen |
|---|---|---|
| Elite Viper | yes, the user 2026-11-04 | Gemino, 719-860 HP |
| Expert Viper Mk VII | yes, the user 2026-11-04 | Gemino |
| Revenant | yes, the user 2026-12-27 | Hatir, Calibaan; level 255, missiles 400-500 each |
| Expert Jotunn | by the rule | Hatir, Gemino; level 186, about 9,100 HP; destroyed our ship |
| Expert Raptor | by the rule | Gemino; destroyed our ship twice |
| Elite Aesir | by the rule | Gemino, 5,418 HP |
| Seasoned Viper Mk VII, Gungnir, Aesir, Jotunn, Rhino | by the rule | Freighter in Distress |
| Colonial Mining Ship | by the rule | Hatir |

An NPC is not harmless: the three that destroyed our ship are on this list.

## Not built yet

Auto-mine (`mining.rs`, `watch`) goes by the marker's colour alone and leaves for every blue ship
that comes near. It does not read names or use this list.
