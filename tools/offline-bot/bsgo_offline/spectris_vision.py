"""Hostile markers in the game view, read at the measured HUD scale (weapon slots: weapon_slots).

Hostile markers are the yellow distance labels ((166, 132, 40)) the game draws
under NPCs; the marker icon sits just above the label, and a click on it selects
the object. Labels inside HUD panels (weapon slots are a
similar gold) are ignored. The requested marker colour controls which labels are read.
"""
import numpy as np


LABEL_HEIGHT = (9, 18)       # native rows of a distance label's digits (16-17 measured)
ICON_STRIP = (34, 10)        # native px searched above a label's top, and to each side of its centre
ICON_PIXELS = 40             # icon pixels there: 85-242 live and on fixtures; a selected target's,
                             # in its red bracket, 12-27
BRACKET_ICON = (11, 20, 50, 14)  # native px around a near object's icon: left and right of the
                                 # label's left edge, and from/to above its top
# HUD widgets with gold or yellow in them, as (left, top, right, bottom) shares of the client.
PANELS = ((0, 0, .26, .13),        # own ship and target cards
          (.75, 0, 1, .35),        # assignments
          (0, .66, .30, 1),        # chat
          (.73, .6, 1, 1),         # weapon slots and abilities
          (0, .96, 1, 1),          # bottom ticker
          (.27, 0, .72, .045))     # top bar
# Clicks there would press a HUD control: radar, throttle and its buttons.
NO_CLICK = ((.40, .78, .565, 1), (.555, .79, .62, 1))


def _yellow(rgb):
    r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    return (r > 110) & (g > 85) & (b < .45 * r) & (g > .68 * r) & (g < .92 * r)


def _icon(rgb, x, top, scale, ink):
    """(count, centre) of a marker icon's gold pixels in the strip above a label whose
    digits start at row `top`. Live, faint outlined triangles ((60, 48, 15)) sat a little
    lower than a fixed 22 native px and two drones in range were never clicked. The
    selected target's icon sits in its red bracket and scores low: it is selected already."""
    above, side = int(ICON_STRIP[0] * scale), int(ICON_STRIP[1] * scale)
    y0, x0 = max(0, top - above), max(0, x - side)
    return _ink(rgb, ink, x0, y0, x + side, max(y0, top - 1))


def _bracket_icon(rgb, left, top, scale, ink):
    """(count, centre) of the icon of a near object, drawn in a gold bracket around it: the
    icon sits in the bracket's top-left corner, up and left of the label, which starts right
    of the bracket's chamfer. Live in Spectris, two platforms at 1.7-1.8 km and a drone at
    2.1 km in brackets were never clicked and the farm idled. The selected target's bracket
    carries a red hull bar and crosshair (343 red px live, 0-24 unselected): it scores 0, as
    it is selected already."""
    out, inside, high, low = (int(v * scale) for v in BRACKET_ICON)
    if _red(rgb[max(0, top - int(75 * scale)):top, max(0, left - out):left + int(90 * scale)]).sum() > 100:
        return 0, None, True
    count, centre = _ink(rgb, ink, max(0, left - out), max(0, top - high), left + inside, max(0, top - low))
    return count, centre, False


def _gold_icon(red, green, blue):
    return (red > 45) & (green > .55 * red) & (blue < .6 * red) & (red - blue > 25)


def _blue_icon(red, green, blue):
    """Faint blue triangles, (55, 59, 85) live in Gemino over a (40, 29, 41) purple sky."""
    return (blue > 55) & (blue - red > 15) & (green >= red)


ICON_INK = {"yellow": _gold_icon, "blue": _blue_icon}


def _ink(rgb, ink, x0, y0, x1, y1):
    patch = rgb[y0:y1, x0:x1]
    ys, xs = np.nonzero(ICON_INK[ink](patch[..., 0], patch[..., 1], patch[..., 2]))
    return len(ys), ((x0 + xs.mean(), y0 + ys.mean()) if len(ys) else None)


def _labels(mask, scale, font):
    """Runs of 3-5 digits in one band of yellow, as [(left, top, right, bottom, number)].

    Names and brackets read as non-digits and break a run, so a label beside
    other yellow still counts on its own. A run with a glyph of digit height that
    reads as no digit right before or after it is dropped, not cut short: live, a
    rock against the last digit of "3915" left "391", and a threat stop for an
    enemy at 391 m."""
    columns = mask.any(0)
    edges = np.flatnonzero(np.diff(np.r_[False, columns, False]))
    found, run, spoiled = [], [], {"run": False, "right": None}
    def add(part):
        text = "".join(char for char, *_ in part)
        if 3 <= len(text) <= 5 and text[0] != "0":
            found.append((part[0][1], min(r[2] for r in part), part[-1][3], max(r[4] for r in part), int(text)))
    def flush():
        if spoiled["run"]:
            run.clear()
            spoiled["run"] = False
            return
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
        digit = char is not None and char.isdigit()
        if not digit and glyph.shape[0] <= LABEL_HEIGHT[1] * scale:
            # A spoiled glyph against a run: the number it belongs to cannot be read whole.
            if run and left - run[-1][3] <= 8 * scale:
                spoiled["run"] = True
            spoiled["right"] = int(right)
        # The second half of a split glyph starts the touching label.
        if not digit or touching or run and left - run[-1][3] > 8 * scale:
            flush()
        if digit:
            if not run and spoiled["right"] is not None and left - spoiled["right"] <= 8 * scale:
                spoiled["run"] = True
            run.append((char, int(left), int(rows[0]), int(right), int(rows[-1]) + 1))
    flush()
    return found


# The client's edges, as zero-width rectangles for `_cut`: a label running off the screen is cut
# too. Live in Hatir, an NPC's "3637" at the right edge read as 363 m and stopped a run.
EDGES = ((0., 0., 0., 1.), (1., 0., 1., 1.), (0., 0., 1., 0.), (0., 1., 1., 1.))


def _cut(box, rects, size, gap):
    """Whether a label box ends within `gap` px of a masked rectangle (shares of the client):
    its digits may run on under the HUD, so the number read is cut (a "4392" read as "392")."""
    left, top, right, bottom = box
    width, height = size
    for l, t, r, b in rects:
        l, t, r, b = l * width, t * height, r * width, b * height
        rows, columns = top < b + gap and bottom > t - gap, left < r + gap and right > l - gap
        if rows and columns:
            return True
    return False


def _crowded(text, box, scale, limit=20):
    """Whether label-coloured pixels (any marker colour) touch `box`: within 8 native px
    beside it or 4 above and below (live: 71-76 around cut readings, 0 around a lone label)."""
    left, top, right, bottom = box
    side, edge = int(8 * scale), int(4 * scale)
    around = text[max(0, top - edge):bottom + edge, max(0, left - side):right + side].sum()
    return int(around - text[top:bottom, left:right].sum()) > limit


def _blue(rgb):
    """Blue marker text, (100, 134, 196) in live captures. A blue nebula is far dimmer
    ((67, 82, 100) at its brightest) and does not match."""
    r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    return (b > 160) & (b > r + 60) & (g > r + 15) & (g < b - 30)


def _red(rgb):
    """Red marker text, (220, 70, 70) live: allied (Cylon) ships and players."""
    r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    return (r > 150) & (g < .5 * r) & (b < .5 * r)


COLOURS = {"blue": _blue, "yellow": _yellow, "red": _red}


def all_labels(image, scale, colour, font=None):
    """Every distance label of `colour`, HUD panels included: [{"x", "y", "distance"}], (x, y) the
    label's centre, nearest first. Live after a beacon jump the outpost's "443" sat against the
    chat panel, where colour_markers drops labels."""
    from .hud_scale import ScaledFont
    font = font or ScaledFont()
    mask = COLOURS[colour](np.asarray(image.convert("RGB"), dtype=int))
    found = []
    edges = np.flatnonzero(np.diff(np.r_[False, mask.any(1), False]))
    for top, bottom in zip(edges[::2], edges[1::2]):
        if bottom - top < LABEL_HEIGHT[0] * scale:
            continue
        for left, label_top, right, label_bottom, distance in _labels(mask[top:bottom], scale, font):
            found.append({"x": int((left + right) / 2), "y": int(top + (label_top + label_bottom) / 2),
                          "distance": distance})
    return sorted(found, key=lambda row: row["distance"])


def colour_markers(image, scale, colour, font=None):
    """Distance labels of one marker colour ("blue", "yellow", "red") outside the HUD panels and
    controls:
    [{"x", "y", "distance", "colour"}], (x, y) the label's centre. Which colour is friend or
    foe is factions.py's."""
    from .hud_scale import ScaledFont
    font = font or ScaledFont()
    rgb = np.asarray(image.convert("RGB"), dtype=int)
    height, width = rgb.shape[:2]
    mask = COLOURS[colour](rgb)
    # The radar and throttle controls too: live in Spectris, a blue there stopped the farm for a
    # "player at 392 m" nobody could see.
    for left, top, right, bottom in PANELS + NO_CLICK:
        mask[int(top * height):int(bottom * height), int(left * width):int(right * width)] = False
    found, text = [], None
    edges = np.flatnonzero(np.diff(np.r_[False, mask.any(1), False]))
    for top, bottom in zip(edges[::2], edges[1::2]):
        if bottom - top < LABEL_HEIGHT[0] * scale:
            continue
        for left, label_top, right, label_bottom, distance in _labels(mask[top:bottom], scale, font):
            box = (left, top + label_top, right, top + label_bottom)
            if _cut(box, PANELS + NO_CLICK + EDGES, (width, height), 8 * scale):
                continue
            if distance < 1000:
                # Three digits among other labels are a longer number partly covered: live, in a
                # cluster of players at 3.7-4.3 km, "3758" read 375 and "3967" read 967.
                if text is None:
                    text = _blue(rgb) | _yellow(rgb) | _red(rgb)
                if _crowded(text, box, scale):
                    continue
            found.append({"x": int((left + right) / 2), "y": int(top + (label_top + label_bottom) / 2),
                          "distance": distance, "colour": colour})
    return found


def hostile_markers(image, scale, font=None, colour="yellow", *, diagnostics=None):
    """Distance labels of `colour` (yellow NPCs; blue where the farm hunts Colonial NPCs)
    outside the HUD panels, nearest the screen centre first.

    Each is {"x", "y"} (the marker icon above the label, where a click selects
    the object), the label box and its distance in metres. Only labels that
    read as a number count, so yellow names are skipped. When supplied,
    `diagnostics` receives the counts of numeric reads and their rejections.
    """
    from .hud_scale import ScaledFont
    font = font or ScaledFont()
    rgb = np.asarray(image.convert("RGB"), dtype=int)
    height, width = rgb.shape[:2]
    mask = COLOURS[colour](rgb)
    for left, top, right, bottom in PANELS:
        mask[int(top * height):int(bottom * height), int(left * width):int(right * width)] = False
    found = []
    counts = dict(labels_read=0, clipped_at_hud=0, icon_missing=0, selected_bracket=0, no_click_zone=0)
    # Bands of rows holding yellow (labels at about the same height share one), then digit runs.
    edges = np.flatnonzero(np.diff(np.r_[False, mask.any(1), False]))
    for top, bottom in zip(edges[::2], edges[1::2]):
        if bottom - top < LABEL_HEIGHT[0] * scale:
            continue
        for left, label_top, right, label_bottom, distance in _labels(mask[top:bottom], scale, font):
            counts["labels_read"] += 1
            if _cut((left, top + label_top, right, top + label_bottom), PANELS + EDGES, (width, height), 8 * scale):
                counts["clipped_at_hud"] += 1
                continue
            count, centre = _icon(rgb, int(round((left + right) / 2)), top + label_top, scale, colour)
            if count < ICON_PIXELS:
                count, centre, selected = _bracket_icon(rgb, left, top + label_top, scale, colour)
                if selected:
                    counts["selected_bracket"] += 1
                    continue
            if count < ICON_PIXELS:
                counts["icon_missing"] += 1
                continue  # no marker icon there: a click would land on empty space and turn the ship
            x, y = centre
            if any(l * width <= x < r * width and t * height <= y < b * height for l, t, r, b in NO_CLICK):
                counts["no_click_zone"] += 1
                continue
            found.append({"x": int(round(x)), "y": int(round(y)), "distance": distance,
                          "label": (left, int(top + label_top), right, int(top + label_bottom))})
    found.sort(key=lambda m: (m["x"] - width / 2) ** 2 + (m["y"] - height / 2) ** 2)
    if diagnostics is not None:
        diagnostics.update(counts)
    return found
