# NPC farm: rockets from range

The user's rules for farming NPCs with rockets (Gemino blue NPCs, 2026-12-25).

## Aggro

- An NPC does not turn on the ship until it is damaged for the first time.
- Once hit, it accelerates toward the ship and focuses it.
- An undamaged NPC that comes within 1.5 km risks focusing the ship anyway. Unless an NPC is already damaged, it must never be closer than 1.5 km.

## Firing

- Pre-deal the damage: launch every rocket at one undamaged NPC from range. The first rocket to land aggroes it, and the rest, already in flight, catch it as it accelerates toward the ship. About 15 rockets kill an ~800 HP ship before it arrives.
- Keep every rocket on that one target until it is down (`one_at_a_time`). Switching after a counted budget left survivors that closed in. Live 2026-12-25: 245 engagements for 74 kills, 116 hull rests in 1.8 h. Focused: 18 engagements for 12 kills, no rest in 23 min.
- Repair needs energy. A ship focused by survivors runs out of it, and its repairs do nothing (16 of 18 live).

## Measured

From the logs of 2026-12-25 (the distances are on the target card when fired):

| Run | Undamaged targets fired at under 1.5 km | 1.5–2.7 km | Over 2.7 km |
|---|---|---|---|
| Budget, 1.8 h | 5 of 119 | 71 | 43 |
| Focused, 23 min | 0 of 18 | 8 | 10 |

Five focused targets were dropped as out of reach (full HP after 60 s of lit launchers), at 2272–2919 m.
