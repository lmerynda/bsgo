# Mining near a standing outpost

The user, 2026-12-28: "if they destroyed the outpost we should quickly jump away. we usually mine near the outpost."

- Mine in a sector whose Cylon outpost stands. The top bar's red line tells: `OUTPOST PROGRESS: 100.0%` standing (below 100% it is being built), `OUTPOST REPAIRING: 59:32` destroyed, `OUTPOST N/A` a home sector.
- `REPAIRING` on two threat looks in a row ends Auto-mine with `outpost_destroyed`; no retreat flight, the controller starts the jump to 47 Tartalon (`manual_assist::HOME`). The frame is kept as `outpost-destroyed.png`.
- The next sector is one with a red circle on the galaxy map; blue is Colonial, half blue is contested, none has no outpost.

`examples/outpost_probe` prints what a saved frame reads: 0.0 on ten Calibaan frames with the outpost destroyed, 0.50 in Aretis and Exrun.

## Swept belts refill

The user, 2026-12-28: "since rocks regenerate when they are destroyed and initially spawn no material but then gain some, we should probably jump back to the same sector after a belt has been swept."

- A destroyed rock comes back. It has no ore at first and gains some with time, so a rock read as empty right after a sweep is not empty for good.
- A swept belt is therefore left for a while and visited again: jump out, then back to the same sector (if its outpost still stands).
- How long the refill takes is not known yet.

Aretis (169), the same day: the user's belt runs down the east side of the map, x 72 to 130, y 65 to -60, away from the centre. Rocks with Tylium, Titanium and Water were mined around (76, -3, 11); one Tylium rock there paid 40,844. Platforms stand at about (80, -34), (82, -43), (79, -47) and (51, -40), so the southern end is not safe.
