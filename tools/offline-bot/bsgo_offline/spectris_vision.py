"""Weapon slots and hostile markers, read at the measured HUD scale.

Weapon slots sit in the lower-right HUD, a fixed layout anchored to the client's
bottom-right corner: rockets 1-3 down the left side of the ship, guns 4-5 on
top, rockets 6-8 down the right side. Per slot:
- `active`: a white hexagon outline means the slot's autofire is on (its key
  was pressed at a target); it goes when the target dies. Measured 2026-10-29:
  ~40% of the outline ring white when on, none when off.
- `in_arc`: with a target selected, a slot that can reach it is lit gold
  (inner colour ~(142, 117, 46), green/red ~.82); one that cannot, and every
  slot without a target, is red ((119, 63, 27), ~.53).

Hostile markers are the yellow distance labels ((166, 132, 40)) the game draws
under NPCs; the marker icon sits ~16 native px above the label, which is where
a click selects the object. Labels inside HUD panels (weapon slots are a
similar gold) are ignored. Blue labels (players) and red (friendly) never match.
"""
import numpy as np


# Ammo-plate centres, native px from the bottom-right corner (2650 x 1883 at HUD 1.1357).
PLATES = {1: (490.1, 242.3), 2: (490.1, 326.0), 3: (490.1, 408.7), 4: (408.1, 501.1),
          5: (315.7, 501.1), 6: (231.3, 408.7), 7: (231.3, 326.0), 8: (231.3, 242.3)}
PLATE_TO_HEX = (4.4, 7.9)    # the hexagon centre is up and left of its plate's digits
RING = (26, 36)              # outline ring radii, native px
ACTIVE_RING = .2             # share of ring pixels white for an active slot
GOLD_RATIO = .72             # inner green/red above this: target in the slot's arc
SIDES = {"left": (1, 2, 3), "right": (6, 7, 8)}

LABEL_HEIGHT = (9, 18)       # native rows of a distance label's digits (16-17 measured)
ICON_ABOVE = 22              # native px from label centre up to the marker icon
ICON_PIXELS = 8              # faint yellow icon pixels there (22-90 measured; none above names or in space)
# HUD widgets with gold or yellow in them, as (left, top, right, bottom) shares of the client.
PANELS = ((0, 0, .26, .13),        # own ship and target cards
          (.75, 0, 1, .35),        # assignments
          (0, .66, .30, 1),        # chat
          (.73, .6, 1, 1),         # weapon slots and abilities
          (0, .96, 1, 1),          # bottom ticker
          (.27, 0, .72, .045))     # top bar
# Clicks there would press a HUD control: radar, throttle and its buttons.
NO_CLICK = ((.40, .78, .565, 1), (.555, .79, .62, 1))


def _hex_centre(slot, size, scale):
    dx, dy = PLATES[slot]
    return size[0] - (dx + PLATE_TO_HEX[0]) * scale, size[1] - (dy + PLATE_TO_HEX[1]) * scale


def slot_states(image, scale):
    """{slot: {"active": bool, "in_arc": bool}} for slots 1-8."""
    rgb = np.asarray(image.convert("RGB"), dtype=int)
    size = image.size
    radius = int(round((RING[1] + 4) * scale))
    yy, xx = np.mgrid[-radius:radius, -radius:radius]
    distance = np.hypot(xx, yy)
    ring = (distance > RING[0] * scale) & (distance < RING[1] * scale)
    # Upper inner area: clear of the ammo plate in the middle.
    inner = (distance < 24 * scale) & (yy < -10 * scale)
    states = {}
    for slot in PLATES:
        cx, cy = _hex_centre(slot, size, scale)
        x0, y0 = int(round(cx)) - radius, int(round(cy)) - radius
        patch = rgb[y0:y0 + 2 * radius, x0:x0 + 2 * radius]
        if patch.shape[:2] != ring.shape:
            states[slot] = {"active": False, "in_arc": False}
            continue
        white = patch.min(2) > 215
        mean = patch[inner].mean(0)
        states[slot] = {"active": bool(white[ring].mean() > ACTIVE_RING),
                        "in_arc": bool(mean[1] > GOLD_RATIO * mean[0])}
    return states


def side_states(slots):
    """Per side: any slot firing, and whether the selected target is in that side's arc."""
    return {side: {"active": any(slots[s]["active"] for s in keys),
                   "in_arc": sum(slots[s]["in_arc"] for s in keys) >= 2}
            for side, keys in SIDES.items()}


def _yellow(rgb):
    r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    return (r > 110) & (g > 85) & (b < .45 * r) & (g > .68 * r) & (g < .92 * r)


def _icon(rgb, x, y, scale):
    """Faint yellow pixels of a marker icon around (x, y). The selected target's
    icon sits in its red bracket and does not count: it is selected already."""
    r = int(9 * scale)
    patch = rgb[max(0, y - r):y + r, max(0, x - r):x + r]
    red, green, blue = patch[..., 0], patch[..., 1], patch[..., 2]
    return int(((red > 60) & (green > .55 * red) & (blue < .6 * red) & (red - blue > 25)).sum())


def _labels(mask, scale, font):
    """Runs of 3-5 digits in one band of yellow, as [(left, top, right, bottom, number)].

    Names and brackets read as non-digits and break a run, so a label beside
    other yellow still counts on its own."""
    columns = mask.any(0)
    edges = np.flatnonzero(np.diff(np.r_[False, columns, False]))
    found, run = [], []
    def add(part):
        text = "".join(char for char, *_ in part)
        if 3 <= len(text) <= 5 and text[0] != "0":
            found.append((part[0][1], min(r[2] for r in part), part[-1][3], max(r[4] for r in part), int(text)))
    def flush():
        if 6 <= len(run) <= 10:
            # Two labels touching ("2532" right against "2467"): split at the widest gap.
            cut = max(range(1, len(run)), key=lambda i: run[i][1] - run[i - 1][3])
            add(run[:cut]); add(run[cut:])
        else:
            add(run)
        run.clear()
    def pieces(left, right):
        """One glyph, or two where neighbouring labels touch (wider than any digit)."""
        rows = np.flatnonzero(mask[:, left:right].any(1))
        if right - left > max(.85 * (rows[-1] + 1 - rows[0]), 6):
            inside = mask[:, left:right].sum(0)
            third = (right - left) // 3
            cut = left + third + int(np.argmin(inside[third:2 * third]))
            return [(left, cut, False), (cut + 1, right, True)]
        return [(left, right, False)]
    for left, right, touching in ((a, z, t) for start, end in zip(edges[::2], edges[1::2]) for a, z, t in pieces(start, end)):
        rows = np.flatnonzero(mask[:, left:right].any(1))
        if not len(rows):
            continue
        glyph = mask[rows[0]:rows[-1] + 1, left:right]
        if glyph.shape[0] < LABEL_HEIGHT[0] * scale:
            continue  # a speck beside the digits
        # Any digit will do: the label's renderings vary (a 3 scored nearer an 8), and the
        # value is only reported. Letters of names still miss every digit.
        char = font.classify(glyph, scale, margin=0) if glyph.shape[0] <= LABEL_HEIGHT[1] * scale else None
        # The second half of a split glyph starts the touching label.
        if char is None or not char.isdigit() or touching or run and left - run[-1][3] > 8 * scale:
            flush()
        if char is not None and char.isdigit():
            run.append((char, int(left), int(rows[0]), int(right), int(rows[-1]) + 1))
    flush()
    return found


def hostile_markers(image, scale, font=None):
    """Yellow distance labels outside the HUD panels, nearest the screen centre first.

    Each is {"x", "y"} (the marker icon above the label, where a click selects
    the object), the label box and its distance in metres. Only labels that
    read as a number count, so yellow names are skipped.
    """
    from .hud_scale import ScaledFont
    font = font or ScaledFont()
    rgb = np.asarray(image.convert("RGB"), dtype=int)
    height, width = rgb.shape[:2]
    mask = _yellow(rgb)
    for left, top, right, bottom in PANELS:
        mask[int(top * height):int(bottom * height), int(left * width):int(right * width)] = False
    found = []
    # Bands of rows holding yellow (labels at about the same height share one), then digit runs.
    edges = np.flatnonzero(np.diff(np.r_[False, mask.any(1), False]))
    for top, bottom in zip(edges[::2], edges[1::2]):
        if bottom - top < LABEL_HEIGHT[0] * scale:
            continue
        for left, label_top, right, label_bottom, distance in _labels(mask[top:bottom], scale, font):
            x, y = (left + right) / 2, top + (label_top + label_bottom) / 2 - ICON_ABOVE * scale
            if y < 0 or any(l * width <= x < r * width and t * height <= y < b * height for l, t, r, b in NO_CLICK):
                continue
            if _icon(rgb, int(round(x)), int(round(y)), scale) < ICON_PIXELS:
                continue  # no marker icon there: a click would land on empty space and turn the ship
            found.append({"x": int(round(x)), "y": int(round(y)), "distance": distance,
                          "label": (left, int(top + label_top), right, int(top + label_bottom))})
    found.sort(key=lambda m: (m["x"] - width / 2) ** 2 + (m["y"] - height / 2) ** 2)
    return found
