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

## When a bot attacks

**The user, 2026-12-28, about the ships listed below: "All of these are bots, they dont aggro until we
come close 2k line 1,5k escort, 1k strike".** Read as the bot's own class:

| Class | Attacks within | Ships |
|---|---|---|
| line | 2 km | Jotunn, Aesir, Gungnir, Vanir |
| escort | 1.5 km | Maul, Scythe, Glaive, Halberd |
| strike | 1 km | Viper (Mk II, Mk VII), Raptor, Rhino |

Example: an Expert Jotunn at 2,100 m is left alone and mining goes on; at 1,950 m the ship leaves.
An Elite Viper at 1,200 m is left alone.

Which ship is which class is general knowledge of the game, not something the user said. Two bots
have no class from anyone yet: Revenant counts as line (2 km, the careful choice) and Colonial Mining
Ship as escort (1.5 km, the user's older rule for undamaged NPCs).

## Ships

| Name | Seen |
|---|---|
| Elite Viper | Gemino, 719-860 HP |
| Expert Viper Mk VII | Gemino |
| Revenant | Hatir, Calibaan; level 255, missiles 400-500 each |
| Expert Jotunn | Hatir, Gemino; level 186, about 9,100 HP; destroyed our ship |
| Expert Raptor | Gemino; destroyed our ship twice |
| Elite Aesir | Gemino, 5,418 HP |
| Seasoned Viper Mk VII, Gungnir, Aesir, Jotunn, Rhino | Freighter in Distress |
| Expert Maul | Hatir, 2026-12-15 |
| Colonial Mining Ship | Hatir |

All are bots, by the user's word.

## What Auto-mine does

`dashboard/src/colonial_ships.rs` reads the label with Windows' text reader and holds the list.
`mining.rs`, `watch`:

- Farther than 2,150 m, a blue ship is ignored: it has no name to read yet.
- A bot counts once it is inside its attack distance, on two looks in a row (2 s apart).
- Anyone else (a player, a name not on the list, a label that could not be read) counts as before:
  within 800 m, or coming closer while our ship stands still.
- Damage ends a run whoever does it.
- Each new name goes in the log (`wingman log`, decision `blue_ship`) with its picture in the run's
  folder. An unknown one goes to the user.

`bsgo-dashboard ship-names <picture>` prints what is read on a saved picture.
