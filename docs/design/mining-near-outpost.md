# Mining near a standing outpost

The user, 2026-12-28: "if they destroyed the outpost we should quickly jump away. we usually mine near the outpost."

- Mine in a sector whose Cylon outpost stands. The top bar's red line tells: `OUTPOST PROGRESS: 100.0%` standing (below 100% it is being built), `OUTPOST REPAIRING: 59:32` destroyed, `OUTPOST N/A` a home sector.
- `REPAIRING` on two threat looks in a row ends Auto-mine with `outpost_destroyed`; no retreat flight, the controller starts the jump to 47 Tartalon (`manual_assist::HOME`). The frame is kept as `outpost-destroyed.png`.
- The next sector is one with a red circle on the galaxy map; blue is Colonial, half blue is contested, none has no outpost.

`examples/outpost_probe` prints what a saved frame reads: 0.0 on ten Calibaan frames with the outpost destroyed, 0.50 in Aretis and Exrun.
