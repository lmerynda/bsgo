"""Weapon slots in the lower-right HUD, read at the measured HUD scale.

A fixed layout anchored to the client's bottom-right corner: rockets 1-3 down
the left side of the ship, guns 4-5 on top, rockets 6-8 down the right side.
Per slot:
- `active`: a white hexagon outline means the slot's autofire is on (its key
  was pressed at a target); it goes when the target dies. Measured 2026-10-29:
  ~40% of the outline ring white when on, none when off.
- `in_arc`: with a target selected, a slot that can reach it is lit gold
  (inner colour ~(142, 117, 46), green/red ~.82); one that cannot, and every
  slot without a target, is red ((119, 63, 27), ~.53). Gold is the arc, not
  the range: a platform at 3409 m lit rockets gold with a range of 2689 m.
- `reach`: mining-laser icons say it with red diagonal stripes instead: striped when
  the laser cannot hit the selected target (out of its arc or its range), plain when
  it can. Measured 2026-10-29 in Hatir: red-stripe share ~.40 striped and ~.01 plain
  with the laser off, ~.30 against ~.12-.18 with it firing.
`slot_centre` is where the mouse rests to show a slot's tooltip (weapon_tooltip).
"""
import numpy as np


# Ammo-plate centres, native px from the bottom-right corner (2650 x 1883 at HUD 1.1357).
PLATES = {1: (490.1, 242.3), 2: (490.1, 326.0), 3: (490.1, 408.7), 4: (408.1, 501.1),
          5: (315.7, 501.1), 6: (231.3, 408.7), 7: (231.3, 326.0), 8: (231.3, 242.3)}
PLATE_TO_HEX = (4.4, 7.9)    # the hexagon centre is up and left of its plate's digits
RING = (26, 36)              # outline ring radii, native px
ACTIVE_RING = .2             # share of ring pixels white for an active slot
GOLD_RATIO = .72             # inner green/red above this: target in the slot's arc
STRIPES = .22                # red-stripe share below this: a mining laser reaches the target
SIDES = {"left": (1, 2, 3), "right": (6, 7, 8)}


def slot_centre(slot, size, scale):
    dx, dy = PLATES[slot]
    return size[0] - (dx + PLATE_TO_HEX[0]) * scale, size[1] - (dy + PLATE_TO_HEX[1]) * scale


def slot_states(image, scale):
    """{slot: {"active": bool, "in_arc": bool, "reach": bool}} for slots 1-8."""
    rgb = np.asarray(image.convert("RGB"), dtype=int)
    size = image.size
    radius = int(round((RING[1] + 4) * scale))
    yy, xx = np.mgrid[-radius:radius, -radius:radius]
    distance = np.hypot(xx, yy)
    ring = (distance > RING[0] * scale) & (distance < RING[1] * scale)
    # Upper inner area: clear of the ammo plate in the middle.
    inner = (distance < 24 * scale) & (yy < -10 * scale)
    icon_area = (np.abs(xx) < 28 * scale) & (np.abs(yy) < 28 * scale)  # the square the stripes were measured in
    states = {}
    for slot in PLATES:
        cx, cy = slot_centre(slot, size, scale)
        x0, y0 = int(round(cx)) - radius, int(round(cy)) - radius
        patch = rgb[y0:y0 + 2 * radius, x0:x0 + 2 * radius]
        if patch.shape[:2] != ring.shape:
            states[slot] = {"active": False, "in_arc": False, "reach": False}
            continue
        white = patch.min(2) > 215
        mean = patch[inner].mean(0)
        icon = patch[icon_area]
        stripes = np.mean((icon[:, 0] > 120) & (icon[:, 1] < .45 * icon[:, 0]))
        states[slot] = {"active": bool(white[ring].mean() > ACTIVE_RING),
                        "in_arc": bool(mean[1] > GOLD_RATIO * mean[0]),
                        "reach": bool(stripes < STRIPES)}
    return states


def side_states(slots, sides=SIDES):
    """Per side: any slot firing, and whether the selected target is in that side's arc
    (two of its slots, or all of a side with fewer)."""
    return {side: {"active": any(slots[s]["active"] for s in keys),
                   "in_arc": bool(keys) and sum(slots[s]["in_arc"] for s in keys) >= min(2, len(keys))}
            for side, keys in sides.items()}
