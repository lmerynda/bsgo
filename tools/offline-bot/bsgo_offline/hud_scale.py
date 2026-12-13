"""Read the upper-left HUD when it is the native large HUD at another scale.

Measured 2026-10-25 at a 3840 x 2160 client: the own-ship card, the squad panel
and the selected-target card are the native 2560 x 1440 large HUD scaled by
1.2975 from the client's top-left corner. Bar left edges, both squad columns,
the row pitch and the target card all agree within a pixel, so one factor maps
every native box. The factor depends on the in-game HUD setting as well as the
client size, so it is measured from each image rather than assumed.

Scale: the HP (red) and energy/shield (teal) bars of the HUD cards are solid
bands whose fill always starts at their left end. Their left/top corners sit at
fixed native points (own card, squad rows, target card). The own card, present
whenever the ship is in space, gives a rough factor; the other corners are
looked for where it puts them, and their left edges (within a pixel; tops move
with the text) refine it by least squares. Solo, only the own card's edge
120 native px from the origin is known, so the factor is good to about 0.6%;
the target card registers on its own bar edge, and squad buttons are searched
around their slot, so neither depends on that precision.

Text: characters are cut out by column and each is matched against reference
rasters of the same character (scaled-hud-font.json, measured at several HUD
sizes). Glyph and references are both shrunk onto one small grey grid first, so
one alphabet reads any HUD size: matching at the glyph's own pixel size failed
1, 3 and 5 at a 1.136 HUD whose size had no rasters. Three brightness
thresholds must agree, as on the native card.
Numbers are matched against digits only and titles against letters only, since
O/0, S/5 and I/1 look alike. Titles are small caps: the first letter is taller.
"""
import json
from pathlib import Path
from threading import Lock

import cv2
import numpy as np
from PIL import Image, ImageFilter


ROW_PITCH = 120.25            # native squad card pitch
COLUMN_OFFSET = 490           # native distance between the two squad columns
BAR_HEIGHT = 17               # native bar band height, rows
# Native top-left corners of bar fills: (colour, x, y, name).
ANCHORS = ([("red", 120 + COLUMN_OFFSET * c, 91 + ROW_PITCH * r, f"card{c}{r}") for c in (0, 1) for r in range(5)]
           + [("teal", 121 + COLUMN_OFFSET * c, 111 + ROW_PITCH * r, f"card{c}{r}") for c in (0, 1) for r in range(5)]
           + [("red", 922, 91, "target"), ("teal", 922, 111, "target")])
TEAL_CORNERS = {(x, y) for colour, x, y, _ in ANCHORS if colour == "teal"}
SCALES = (.6, 2.4)
MIN_RUN = 24                  # px: shortest bar row accepted at any scale
THRESHOLDS = (140, 160, 180)
DIGITS = "0123456789/%"

# Native target-card boxes (large-HUD profile), scaled per image.
CARD_HP_TEXT = (919, 86, 1091, 108)
CARD_SHIELD_TEXT = (919, 108, 1091, 130)
CARD_DISTANCE = (828, 156, 922, 179)
CARD_DISTANCE_CENTER = 875
CARD_TITLE = (838, 62, 1000, 81)   # at 0.866 the first letter starts on 842
CARD_BAR = (922, 93, 1086, 106)   # red HP bar fill rows, full width
CARD_SHIELD_BAR = (922, 113, 1086, 126)   # teal shield bar fill rows, full width
BAR_AGREEMENT = .08               # |bar fill - text ratio| accepted


def colour_masks(rgb):
    """Bar fills. Red is loose so the bar's highlight row and the pinkish edges of
    its white text stay inside the band; geometry rejects other red."""
    r, g, b = (rgb[..., channel].astype(np.int16) for channel in range(3))
    return {"red": (r >= 90) & (r >= g + 40) & (r >= b + 30),
            "teal": (b >= r + 50) & (g >= r + 40) & (g >= 80)}


def find_bars(rgb):
    """Solid horizontal bands per colour: (colour, left, top, bottom).

    The bar's white value text counts as bar, so it cannot split the band; a
    run must still start with three bar-coloured pixels.
    """
    found = []
    text = (rgb.min(2) >= 140) & (rgb.max(2).astype(np.int16) - rgb.min(2) < 65)
    for colour, mask in colour_masks(rgb).items():
        joined = mask | text
        width = joined.shape[1] - MIN_RUN + 1
        if width <= 0:
            continue
        # Run starts: bar colour begins here (a bright translucent card over a
        # bright background can look like text), the first three pixels are
        # bar-coloured and the next MIN_RUN are bar or text.
        sums = np.pad(np.cumsum(joined, axis=1, dtype=np.int32), ((0, 0), (1, 0)))
        full = sums[:, MIN_RUN:MIN_RUN + width] - sums[:, :width] == MIN_RUN
        coloured = mask[:, :width] & mask[:, 1:width + 1] & mask[:, 2:width + 2]
        begins = ~np.pad(mask, ((0, 0), (1, 0)))[:, :width]
        ys, xs = np.nonzero(full & coloured & begins)
        # Group starts into bands: the left edge may wander a few pixels and a
        # few rows may drop out where the text or a glow touches the edge.
        bands, row = [], None
        for y, left in zip(ys.tolist(), xs.tolist()):
            if y != row:
                for band in [band for band in bands if band[2] < y - 4]:
                    bands.remove(band)
                    found.append((colour, band))
                row = y
            band = next((band for band in bands if abs(band[0] - left) <= 3 and band[2] < y), None)
            if band is None:
                bands.append([left, y, y, [left]])
            else:
                band[2] = y
                band[3].append(left)
        found.extend((colour, band) for band in bands)
    return [(colour, int(np.median(lefts)), top, bottom) for colour, (_, top, bottom, lefts) in found
            if bottom - top >= 5 and len(lefts) >= .6 * (bottom - top + 1)]


def fits(bar, anchor, scale, slack):
    """Does a found bar have the anchor's colour, corner and band height at `scale`?"""
    colour, left, top, bottom = bar
    return (colour == anchor[0] and abs(left - anchor[1] * scale) <= slack
            and abs(top - anchor[2] * scale) <= slack
            and abs((bottom - top + 1) / scale - BAR_HEIGHT) <= 4)


# Searched only to name a HUD outside SCALES: live 2026-11-26 the game's UI Scale was at 50%,
# the HUD measured 0.54 and the panel said nothing clearer than "Fresh stopped scene required".
OUTSIDE = (.3, 3.5)


def detect_scale(image):
    """The HUD factor relative to the native large HUD, with its evidence, or a reason.

    A rough factor comes from the own card's bars, searched in the corner; each
    other anchor is then looked for in a small window around where that factor
    puts it, and all corners found refine the factor. A card found only outside
    SCALES is reported as hud_too_small / hud_too_large with its `measured` factor.
    """
    scale, evidence = _detect(image, SCALES)
    if scale is None and evidence["reason"] == "own_ship_card_not_found":
        wide, _ = _detect(image, OUTSIDE)
        if wide is not None and not SCALES[0] <= wide <= SCALES[1]:
            return None, {"reason": "hud_too_small" if wide < SCALES[0] else "hud_too_large", "measured": wide}
    return scale, evidence


def _detect(image, scales):
    rgb = np.asarray(image.convert("RGB"))
    corner = rgb[:round(150 * scales[1]), :round(320 * scales[1])]
    own = find_bars(corner)
    guesses = []
    for bar in own:
        for anchor in (a for a in ANCHORS if a[3] == "card00"):
            sx, sy = bar[1] / anchor[1], bar[2] / anchor[2]
            if (bar[0] == anchor[0] and scales[0] <= sx <= scales[1] and abs(sx - sy) <= .03 * sx
                    and fits(bar, anchor, (sx + sy) / 2, 3)):
                guesses.append((sx + sy) / 2)
    if not guesses:
        return None, {"reason": "own_ship_card_not_found", "bars": len(own)}
    best = None
    for guess in sorted(set(round(g, 3) for g in guesses)):
        matched = []
        for anchor in ANCHORS:
            slack = 3 + .012 * max(anchor[1], anchor[2]) * guess
            x, y = anchor[1] * guess, anchor[2] * guess
            box = (max(0, round(x - slack - 2)), max(0, round(y - slack - 2)),
                   round(x + slack + MIN_RUN + 4), round(y + slack + (BAR_HEIGHT + 6) * guess))
            window = rgb[box[1]:box[3], box[0]:box[2]]
            found = [(c, left + box[0], top + box[1], bottom + box[1])
                     for c, left, top, bottom in find_bars(window) if left > 0]
            found = [bar for bar in found if fits(bar, anchor, guess, slack)]
            if found:
                bar = min(found, key=lambda b: abs(b[1] - x) + abs(b[2] - y))
                matched.append((bar[1], bar[2], anchor[1], anchor[2], anchor[3]))
        if best is None or len(matched) > len(best[1]):
            best = (guess, matched)
    guess, matched = best
    # Two bars must agree (solo, the own card's red and teal ones).
    if not any(name == "card00" for *_, name in matched) or len(matched) < 2:
        return None, {"reason": "own_ship_card_not_found", "bars": len(own), "matched": len(matched)}
    # Teal edges are crisp on any background; the loose red picks up a pink
    # backdrop, so a card's red bar is fitted only while its teal bar is empty.
    teal = {name for x, y, ax, ay, name in matched if (ax, ay) in TEAL_CORNERS}
    matched = [m for m in matched if (m[2], m[3]) in TEAL_CORNERS or m[4] not in teal]
    while True:
        if not any(name == "card00" for *_, name in matched):
            return None, {"reason": "own_ship_card_not_found", "bars": len(own), "matched": len(matched)}
        # Least squares through the origin over the left edges, which sit within
        # a pixel; band tops move a few rows with the text and fill, so they only
        # have to agree loosely.
        scale = sum(ax * x for x, _, ax, _, _ in matched) / sum(ax * ax for _, _, ax, _, _ in matched)
        errors = [max(abs(x - ax * scale) - 1.5 - .002 * ax * scale, abs(y - ay * scale) - 4.5 - .004 * ay * scale)
                  for x, y, ax, ay, _ in matched]
        worst = max(range(len(matched)), key=errors.__getitem__)
        if errors[worst] <= 0:
            break
        if len(matched) <= 3:
            return None, {"reason": "hud_bars_inconsistent", "excess": round(errors[worst], 2)}
        del matched[worst]   # one stray corner (scenery, a glow) does not veto the rest
    # Reach: the farthest native x fitted; the factor's error shrinks with it.
    return round(scale, 4), {"reason": None, "anchors": sorted({name for *_, name in matched}),
                             "corners": len(matched), "reach": max(ax for _, _, ax, _, _ in matched)}


def scaled(box, scale):
    return tuple(round(value * scale) for value in box)


def white(image, box, threshold):
    rgb = np.asarray(image.crop(box).convert("RGB"))
    return (rgb.min(2) >= threshold) & (rgb.max(2).astype(np.int16) - rgb.min(2) < 65)


def despeckle(mask, limit, gap=0):
    """`mask` without 8-connected blobs of `limit` pixels or fewer (stars).

    With `gap`, pixels up to that many empty pixels apart count as one blob: at a HUD of
    0.76 (1920 x 1080, 2026-11-24) the hull's thin slash broke into dots a row apart, each
    small enough to be taken for a star, and the hull read "71477147".

    OpenCV labels the blobs: the flood fill in Python it replaces took a third of
    each HUD read (60 masks a 4K frame, 1.5 ms each)."""
    grouped = mask.astype(np.uint8)
    if gap:
        grouped = cv2.dilate(grouped, np.ones((2 * gap + 1,) * 2, np.uint8))
    count, labels = cv2.connectedComponents(grouped, connectivity=8)
    if count <= 1:
        return mask.copy()
    area = np.bincount(labels[mask], minlength=count)  # the blob's own pixels, not the dilation
    keep = area > limit
    keep[0] = False
    return keep[labels] & mask


def clear_edges(mask):
    """`mask` without the 8-connected blobs that touch its border."""
    count, labels, stats, _ = cv2.connectedComponentsWithStats(mask.astype(np.uint8), connectivity=8)
    left, top = stats[:, cv2.CC_STAT_LEFT], stats[:, cv2.CC_STAT_TOP]
    right, bottom = left + stats[:, cv2.CC_STAT_WIDTH], top + stats[:, cv2.CC_STAT_HEIGHT]
    keep = (left > 0) & (top > 0) & (right < mask.shape[1]) & (bottom < mask.shape[0])
    keep[0] = False
    return keep[labels]


def glyph_pieces(image, box, threshold, scale):
    """Column-separated glyphs [(left, raster)] inside `box`, or None if text touches its edge."""
    return mask_pieces(white(image, box, threshold), scale)


def text_masks(image, box, scale):
    """Text masks of `box`, one per strategy, for white HUD text on any background:
    - brightness thresholds (white text on dark space);
    - brightness above the local background, a median of the surroundings (text on a
      bright but even backdrop, such as a nebula);
    - bright and colourless (white text before a blue nebula), and near-white (before a
      sunlit tinted rock).
    Live, before a white-blue nebula only one threshold read a card's HP, short of the
    two agreeing reads required; the other strategies read it as well."""
    for threshold in THRESHOLDS:
        yield white(image, box, threshold)
    pad = int(20 * scale)
    around = image.crop((box[0] - pad, box[1] - pad, box[2] + pad, box[3] + pad)).convert("RGB")
    rgb = np.asarray(around).astype(np.int16)
    background = np.asarray(around.convert("L").filter(ImageFilter.MedianFilter(2 * (int(6 * scale) // 2) + 1)))
    inner = (slice(pad, pad + box[3] - box[1]), slice(pad, pad + box[2] - box[0]))
    above = rgb.mean(2) - background
    for step in (35, 55):
        yield (above > step)[inner]
    yield ((rgb.min(2) > 175) & (rgb.max(2) - rgb.min(2) < 18))[inner]
    # Near-white and colourless: live in Hatir, a sunlit beige rock behind the card took every
    # other mask but the one above, and the title needs two that agree.
    yield ((rgb.min(2) > 210) & (rgb.max(2) - rgb.min(2) < 12))[inner]


def mask_pieces(mask, scale, gap=0):
    """Column-separated glyphs [(left, raster)] of a text mask, or None if text touches its edge.

    Stars are removed first: blobs of up to 5 native pixels (8 at 4K); the thin
    slash can break into pieces of about a dozen. With `gap` 1, for "current/max" text, a
    one-pixel gap does not split a glyph: the 0.76 slash (see despeckle). Not for other text:
    noise before a nebula joined into a digit and read as a range.
    """
    mask = despeckle(mask, round(5 * scale * scale), gap)
    if mask[:1].any() or mask[-1:].any() or mask[:, :1].any() or mask[:, -1:].any():
        return None
    edges = np.flatnonzero(np.diff(np.r_[False, mask.any(0), False]))
    found = []
    for left, right in zip(edges[::2], edges[1::2]):
        # A star above or below a letter is a separate block of rows: keep the tallest.
        rows = np.flatnonzero(mask[:, left:right].any(1))
        blocks = np.split(rows, np.flatnonzero(np.diff(rows) > 1 + gap) + 1)
        block = max(blocks, key=len)
        glyph = mask[block[0]:block[-1] + 1, left:right]
        # Stars beside the text are specks, far shorter than any glyph (9 native rows).
        if glyph.sum() > 3 * scale * scale and glyph.shape[0] >= 5 * scale:
            found.append((int(left), glyph))
    return found


GRID = (8, 12)        # (w, h) every glyph and reference is shrunk onto before comparing
GRID_ERROR = .18      # mean grey difference accepted for the best character
GRID_MARGIN = .03     # ... which must beat the runner-up by this much


def _grid(mask):
    return np.asarray(Image.fromarray(mask.astype(np.uint8) * 255).resize(GRID, Image.BILINEAR), dtype=float) / 255


class ScaledFont:
    def __init__(self, path=None):
        path = Path(path) if path else Path(__file__).with_name("scaled-hud-font.json")
        data = json.loads(path.read_text(encoding="utf-8"))
        self.name, self.scale = data["name"], data["scale"]
        # Each raster keeps the scale it was measured at: rasters of a small HUD
        # (the windowed set) are not 4K rasters shrunk, whose strokes land a row off.
        # Every measured raster, whatever its HUD size, is one more sample of its character.
        self.glyphs = [(char, _grid(np.array([[c == "1" for c in row] for row in rows], dtype=bool)),
                        len(rows[0]) / len(rows))
                       for glyphs in [data["glyphs"]] + [extra["glyphs"] for extra in data.get("sets", ())]
                       for char, variants in glyphs.items() for rows in variants]

    def classify(self, glyph, scale, alphabet=DIGITS, margin=GRID_MARGIN):
        """The glyph's character from `alphabet`, or None when it is not clearly one.

        `scale` is not needed: shapes are compared on the shared grid, and the
        width-to-height proportion must agree. `margin` 0 takes the best match
        even when a runner-up is as close (to tell digits from letters only)."""
        shape, aspect = _grid(glyph), glyph.shape[1] / glyph.shape[0]
        scores = {}
        for char, raster, proportion in self.glyphs:
            if char not in alphabet or abs(aspect - proportion) > .25 + .2 * proportion:
                continue
            scores[char] = min(float(np.mean(np.abs(shape - raster))), scores.get(char, 1.))
        ranked = sorted((error, char) for char, error in scores.items())
        if not ranked or ranked[0][0] > GRID_ERROR or len(ranked) > 1 and ranked[1][0] - ranked[0][0] < margin:
            return None
        return ranked[0][1]

    def text(self, image, box, scale, alphabet=DIGITS, gap=0, clear=False):
        """Text in `box` read the same by two or more strategies (text_masks), or None.
        `gap` 1 for "current/max" text (mask_pieces). `clear`: scenery touching the box's
        edge is dropped (clear_edges) instead of voiding the strategy."""
        readings = []
        for mask in text_masks(image, box, scale):
            found = mask_pieces(clear_edges(mask) if clear else mask, scale, gap)
            if not found:
                continue
            chars = [self.classify(glyph, scale, alphabet) for _, glyph in found]
            if None not in chars:
                readings.append("".join(chars))
        # A thin slash drops out of the brightness masks first: those read "150150" for the
        # "150/150" another mask saw whole (HUD scale 1.01, 2026-11-22). The same digits
        # without it back the reading with it.
        for reading in readings:
            if "/" in reading and readings.count(reading) + readings.count(reading.replace("/", "")) >= 2:
                return reading
        for reading in readings:
            if readings.count(reading) >= 2:
                return reading
        return None


def number(text):
    return int(text) if text and text.isdigit() and (len(text) == 1 or text[0] != "0") and len(text) <= 6 else None


def ratio(text):
    """'current/max' or 'NN%' as (current, maximum, unit), or None."""
    if not text:
        return None
    if text.endswith("%") and text.count("%") == 1:
        value = number(text[:-1])
        return (value, 100, "percent") if value is not None and value <= 100 else None
    parts = text.split("/")
    if len(parts) != 2:
        return None
    current, maximum = number(parts[0]), number(parts[1])
    if current is None or maximum is None or not 0 < maximum or current > maximum:
        return None
    return current, maximum, "points"


def bar_fill(image, box):
    """Filled fraction of a red bar: the rightmost column bright red in a quarter of its rows."""
    rgb = np.asarray(image.crop(box).convert("RGB"))
    r, g, b = (rgb[..., channel].astype(np.int16) for channel in range(3))
    filled = ((r >= 130) & (r >= 2 * g + 20) & (r >= 2 * b + 10)).mean(0) >= .25
    if not filled[:3].any():
        return 0. if not filled.any() else None
    columns = np.flatnonzero(filled)
    return round(float(columns[-1] + 1) / filled.size, 3)


def shield_fill(image, box):
    """Fraction of the shield bar's columns teal in a quarter of their rows."""
    teal = colour_masks(np.asarray(image.crop(box).convert("RGB")))["teal"]
    return float((teal.mean(0) >= .25).mean())


def inside_bar(image, box):
    """`box` narrowed to the bar it holds text on, or unchanged when no bar is found.

    Bar pixels are coloured (the fill) or dark (the empty part); its digits are
    white. Live, a bright asteroid behind the target card put white rock inside
    the text boxes, which voided two of the three thresholds."""
    rgb = np.asarray(image.crop(box).convert("RGB")).astype(np.int16)
    high, low = rgb.max(2), rgb.min(2)
    interior = (high - low > 50) | (high < 70)
    rows = np.flatnonzero(interior.mean(1) >= .5)
    if len(rows) < 4:
        return box
    columns = np.flatnonzero(interior[rows[0]:rows[-1] + 1].mean(0) >= .4)
    if len(columns) < 4:
        return box
    # Sideways only: the digits fill most of the bar's height, so a box cut to the
    # bar's rows touches them; above and below the bar the box was clear.
    return (box[0] + int(columns[0]), box[1], box[0] + int(columns[-1]) + 1, box[3])


def asteroid_label(image, scale):
    """The selected object is an asteroid by its world label: one ASTEROID label with the
    red selection bar, which the game draws on the selected object only. For a card whose
    title is lost on bright scenery (live 2026-12-13: Hatir's sunlit planetoid behind the
    card; the label under the rock stood on dark space)."""
    from .selected_scan_vision import read_selected_marker
    box, _, _ = read_selected_marker(image, selected_asteroid_verified=True, hud_scale=scale)
    return box is not None


def shifted(box, scale, dx):
    left, top, right, bottom = scaled(box, scale)
    return (left + dx, top, right + dx, bottom)


class ScaledCardReader:
    """The selected-target card at a measured HUD scale."""
    def __init__(self, font=None):
        self.font = font or ScaledFont()

    @staticmethod
    def offset(image, scale):
        """Horizontal correction from the card's own bar edge (teal, else red), or 0.

        The card sits 922 native px from the origin, where a solo factor can be
        several pixels off; its bars' left edges are exact.
        """
        rgb = np.asarray(image.convert("RGB"))
        for anchor in (a for a in reversed(ANCHORS) if a[3] == "target"):
            slack = 3 + .012 * anchor[1] * scale
            x, y = anchor[1] * scale, anchor[2] * scale
            box = (max(0, round(x - slack - 2)), max(0, round(y - 6)),
                   round(x + slack + MIN_RUN + 4), round(y + 6 + (BAR_HEIGHT + 6) * scale))
            found = [(c, left + box[0], top + box[1], bottom + box[1])
                     for c, left, top, bottom in find_bars(rgb[box[1]:box[3], box[0]:box[2]]) if left > 0]
            found = [bar for bar in found if fits(bar, anchor, scale, slack)]
            if found:
                return round(min(found, key=lambda b: abs(b[1] - x))[1] - x)
        return 0

    def asteroid_title(self, image, scale, dx=0):
        """The card title is ASTEROID: eight letters, at least seven read in place, by
        two or more text strategies (text_masks). One letter may be spoiled by a touching
        star; another name does not put seven of these letters in their places. Live, the
        title before a bright grey rock failed the brightness thresholds while HP and
        range read, and every click of a pass waited out its 4 s for a selection."""
        agree = 0
        box = shifted(CARD_TITLE, scale, dx)
        for mask in text_masks(image, box, scale):
            # The box is wide enough for longer names: scenery reaching into it from the
            # side (live, a bright rock past the D) is dropped rather than voiding the read.
            found = mask_pieces(clear_edges(mask), scale)
            if found and len(found) in (7, 8):
                chars = [self.font.classify(glyph, scale, "ASTEROID") for _, glyph in found]
                # Or its first six: scenery from the right spoils the I and D first.
                agree += (sum(char == want for char, want in zip(chars, "ASTEROID")) >= 7
                          or "".join(map(str, chars[:6])) == "ASTERO")
        return agree >= 2

    def bar_text(self, image, box, scale):
        """Text on a card bar: in the box narrowed to the bar first (bright scenery
        beside the bar), else in the box as measured, else in the narrowed box with the
        scenery that touches its edges dropped. Live 2026-12-13 in Hatir, the sunlit
        planetoid behind the translucent card lit the rows above the bar, only one
        strategy read the HP, and no click of a pass counted as selecting a rock.
        A digit cut off at the edge leaves a ratio the bar's fill rejects (read)."""
        narrowed = inside_bar(image, box)
        return ((self.font.text(image, narrowed, scale, gap=1) if narrowed != box else None)
                or self.font.text(image, box, scale, gap=1)
                or self.font.text(image, narrowed, scale, gap=1, clear=True))

    def read(self, image, scale):
        result = dict(present=None, kind=None, current_hp=None, max_hp=None, shield_current=None,
                      shield_max=None, distance=None, hp_unit=None, hp_fill=None,
                      reason="selected_target_card_unverified", display_only=True,
                      profile="scaled-target-card", hud_scale=scale)
        dx = self.offset(image, scale)
        hp, shield = (ratio(self.bar_text(image, shifted(box, scale, dx), scale))
                      for box in (CARD_HP_TEXT, CARD_SHIELD_TEXT))
        fill = bar_fill(image, shifted(CARD_BAR, scale, dx))
        if hp and fill is not None and abs(fill - hp[0] / hp[1]) > BAR_AGREEMENT:
            hp = None   # the text and the bar disagree: a misread or a stale overlay
        box = shifted(CARD_DISTANCE, scale, dx)
        text = self.font.text(image, box, scale)
        distance = number(text)
        if distance is not None:
            found = glyph_pieces(image, box, 160, scale) or []
            if found:
                center = box[0] + (found[0][0] + found[-1][0] + found[-1][1].shape[1]) / 2
                if abs(center - CARD_DISTANCE_CENTER * scale - dx) > 3 * scale:
                    distance = None
        if hp is None and distance is None:
            return {**result, "hp_fill": fill}
        # Asteroids carry no shield: the label search (up to .8 s) runs only for a card whose
        # shield bar holds no teal (NPC cards measured .87-.95 filled, asteroid cards 0).
        asteroid = self.asteroid_title(image, scale, dx) or (
            hp is not None and shield_fill(image, shifted(CARD_SHIELD_BAR, scale, dx)) < .05
            and asteroid_label(image, scale))
        return {**result, "present": True, "kind": "asteroid" if asteroid else None,
                "current_hp": hp[0] if hp else None, "max_hp": hp[1] if hp else None,
                "hp_unit": hp[2] if hp else None, "hp_fill": fill,
                "shield_current": shield[0] if shield else None, "shield_max": shield[1] if shield else None,
                "distance": distance, "card_offset": dx, "reason": None}


class HudScaleTracker:
    """The HUD factor for one capture context, confirmed across frames.

    Confirmed after REQUIRED detections within CHANGE of each other. The
    published factor is the median of the recent detections that reached
    farthest from the origin (a squad's right column or the target card pin it
    to about 0.1%; the own card alone to about 0.6%). REQUIRED detections that
    agree with each other and lie more than CHANGE away mean the HUD setting
    changed and replace the factor; a single one changes nothing, nor do frames
    without a HUD (loading, docked).

    One tracker is the startup calibration of a game window: recognizers built
    later for routines share it (thread-safe) and start calibrated, as long as
    they pass the same window `context`.
    """
    REQUIRED, KEEP, CHANGE = 3, 15, .02

    def __init__(self):
        self._lock = Lock()
        self.reset()

    def reset(self):
        with self._lock:
            self._context, self._history, self._pending, self._shown = None, [], [], None

    def update(self, image, *, context):
        scale, evidence = detect_scale(image)
        with self._lock:
            return self._record(scale, evidence, context)

    def _record(self, scale, evidence, context):
        if context != self._context:
            self._context, self._history, self._pending = context, [], []
        if scale is not None:
            detection = (scale, evidence["reach"])
            if self._history and abs(scale - float(np.median([s for s, _ in self._history]))) > self.CHANGE:
                # One odd frame keeps the factor; REQUIRED agreeing frames at another are a new HUD
                # setting. Live 2026-12-13 in Hatir, one frame matched a squad corner in scenery and
                # measured 0.65 against 0.7028: starting over left the HUD unread and ended a scan pass.
                self._pending = [p for p in self._pending if abs(p[0] - scale) <= self.CHANGE] + [detection]
                if len(self._pending) >= self.REQUIRED:
                    self._history, self._pending = self._pending, []
            else:
                self._pending = []
                self._history = (self._history + [detection])[-self.KEEP:]
        confirmed = len(self._history) >= self.REQUIRED
        reach = max((r for _, r in self._history), default=None)
        best = [s for s, r in self._history if r == reach]
        published = round(float(np.median(best)), 4) if confirmed else None
        shown = self._shown
        if (confirmed or shown) and (shown is None or confirmed != shown[0]
                                     or confirmed and abs(published - shown[1]) > .005):
            # Confirmed, changed or lost: once per change (event_log), never per frame.
            from . import event_log
            event_log.emit("observation", "hud_scale", scale=published, previous=shown and shown[1],
                           status="confirmed" if confirmed else "confirming" if self._history else "unverified")
            self._shown = (confirmed, published)
        elif shown is None:
            self._shown = (confirmed, published)
        return {"scale": published,
                "status": "confirmed" if confirmed else "confirming" if self._history else "unverified",
                "reason": None if confirmed else evidence.get("reason") or "hud_scale_confirming",
                "measured": None if confirmed else evidence.get("measured"),
                "frame_scale": scale, "detections": len(self._history), "reach": reach,
                "required": self.REQUIRED, "anchors": evidence.get("anchors")}


# The speed readout is centred at the bottom of the client and scales from there.
SPEED_BOX = (1370, 1058, 1467, 1095)      # native, generous around speed_box
SPEED_DIGIT = (21, 13)                     # native digit cell, rows x columns
SEGMENTS = {  # lit segments (a top, b upper right, c lower right, d bottom, e lower left, f upper left, g middle)
    "abcdef": "0", "bc": "1", "abdeg": "2", "abcdg": "3", "bcfg": "4", "acdfg": "5", "acdefg": "6",
    "cdefg": "6", "abc": "7", "abcf": "7", "abcdefg": "8", "abcdfg": "9", "abcfg": "9"}


def bottom_centre(box, scale, size):
    """A native box anchored at the client's bottom centre, in image pixels."""
    width, height = size
    return (round(width / 2 + (box[0] - 1280) * scale), round(height - (1440 - box[1]) * scale),
            round(width / 2 + (box[2] - 1280) * scale), round(height - (1440 - box[3]) * scale))


def seven_segment(cell):
    """The digit a seven-segment cell shows, or None.

    Every segment must be clearly on or clearly off; a segment half covered by
    other text or scenery makes the digit unknown rather than another digit.
    """
    h, w = cell.shape
    regions = {"a": ((0, .12), (.3, .7)), "b": ((.18, .4), (.78, 1)), "c": ((.6, .82), (.78, 1)),
               "d": ((.88, 1), (.3, .7)), "e": ((.6, .82), (0, .22)), "f": ((.18, .4), (0, .22)),
               "g": ((.44, .56), (.3, .7))}
    lit = ""
    for name, (rows, cols) in regions.items():
        ink = cell[int(rows[0] * h):max(int(rows[0] * h) + 1, int(rows[1] * h)),
                   int(cols[0] * w):max(int(cols[0] * w) + 1, int(cols[1] * w))].mean()
        if .15 < ink < .6:
            return None
        lit += name if ink >= .6 else ""
    return SEGMENTS.get(lit)


def read_speed_mask(mask, scale):
    """'DD.D' from a white mask of the readout, or None."""
    if mask[:1].any() or mask[-1:].any() or mask[:, :1].any() or mask[:, -1:].any():
        return None
    height, width = SPEED_DIGIT[0] * scale, SPEED_DIGIT[1] * scale
    edges = np.flatnonzero(np.diff(np.r_[False, mask.any(0), False]))
    pieces = [(int(left), int(right)) for left, right in zip(edges[::2], edges[1::2])]
    rows = np.flatnonzero(mask.any(1))
    if not pieces or not len(rows):
        return None
    top, bottom = int(rows[0]), int(rows[-1]) + 1
    if abs((bottom - top) - height) > 1.5 + .05 * height:
        return None
    text = ""
    for left, right in pieces:
        ys = np.flatnonzero(mask[:, left:right].any(1))
        if right - left <= .4 * width and ys[0] - top >= .6 * height:
            text += "."          # the decimal dot sits on the baseline
            continue
        if right - left > width + 2:
            return None          # touching digits or scenery
        cell = mask[top:bottom, max(0, right - round(width)):right]   # a narrow 1 is right-aligned
        digit = seven_segment(cell)
        if digit is None:
            return None
        text += digit
    whole, dot, tenth = text.partition(".")
    if not dot or len(tenth) != 1 or not whole or len(whole) > 3 or len(whole) > 1 and whole[0] == "0":
        return None
    return float(text)


def read_speed_scenery(mask, scale):
    """'DD.D' out of a mask with scenery in it, or None: only the band of rows the digits'
    height holds the most ink in, read from the right (tenth, dot, whole digits; scenery right
    of them skipped) up to the first piece that is no digit. Live, a sunlit rock behind the
    readout left bright bits
    above and beside the digits, and the speed read as unreadable while stopped."""
    height, width = SPEED_DIGIT[0] * scale, SPEED_DIGIT[1] * scale
    rows = mask.sum(1)
    span = round(height)
    if len(rows) < span:
        return None
    ink = np.convolve(rows, np.ones(span), mode="valid")
    top = int(np.argmax(ink))
    band = np.zeros_like(mask)
    band[max(0, top - 1):top + span + 1] = mask[max(0, top - 1):top + span + 1]
    edges = np.flatnonzero(np.diff(np.r_[False, band.any(0), False]))
    pieces = list(zip(edges[::2], edges[1::2]))[::-1]
    text = ""
    for left, right in pieces:
        ys = np.flatnonzero(band[:, left:right].any(1))
        tall = abs((ys[-1] + 1 - ys[0]) - height) <= 1.5 + .05 * height
        if "." not in text and text and right - left <= .4 * width and ys[0] - top >= .6 * height:
            text = "." + text
            continue
        digit = seven_segment(band[ys[0]:ys[-1] + 1, max(0, right - round(width)):right]) if (
            tall and right - left <= width + 2) else None
        if digit is None:
            if not text:
                continue  # scenery right of the number
            break  # scenery left of it: the number ended
        text = digit + text
    whole, dot, tenth = text.partition(".")
    if not dot or len(tenth) != 1 or not whole or len(whole) > 3 or len(whole) > 1 and whole[0] == "0":
        return None
    return float(text)


def read_speed(image, scale):
    """Speed from the bottom-centre readout, agreed by two or more masks, or None.

    Masks: the brightness thresholds, then near-white and colourless (white digits before a
    sunlit rock); each read as is, else with the scenery left out (read_speed_scenery)."""
    box = bottom_centre(SPEED_BOX, scale, image.size)
    # Stars behind the readout are specks; live, over a bright nebula they stretched the digits'
    # height at two of the three thresholds and the speed read as unreadable while stopped.
    rgb = np.asarray(image.crop(box).convert("RGB")).astype(np.int16)
    # 120 as well: at HUD scale 1.01 (2026-11-22) the digits draw as thin outlines, and only 140
    # kept their strokes whole of the shared thresholds, short of the two reads that must agree.
    masks = [white(image, box, threshold) for threshold in (120,) + THRESHOLDS] + [
        (rgb.min(2) > 210) & (rgb.max(2) - rgb.min(2) < 12),
        (rgb.min(2) > 175) & (rgb.max(2) - rgb.min(2) < 18)]
    readings = []
    for mask in masks:
        mask = despeckle(mask, round(5 * scale * scale))
        value = read_speed_mask(mask, scale)
        readings.append(value if value is not None else read_speed_scenery(mask, scale))
    readings = [value for value in readings if value is not None]
    return next((value for value in readings if readings.count(value) >= 2), None)


OWN_HULL_TEXT = (118, 86, 290, 108)         # native own-card HP bar text
OWN_ENERGY_TEXT = (118, 108, 290, 130)
CARD_PORTRAIT = (840, 84, 912, 158)


class ScaledHudReader:
    """The fields the native large-HUD reader gives the mining routines, at a measured scale.

    Same names and meanings: `asteroid_selected` is a classification (False
    with no card or another card); target HP, identity and portrait exist only
    for an asteroid; numbers are None when unreadable.
    """
    def __init__(self, font=None):
        self.font = font or ScaledFont()
        self.card = ScaledCardReader(self.font)

    def read(self, image, scale):
        hull = ratio(self.font.text(image, scaled(OWN_HULL_TEXT, scale), scale, gap=1))
        energy = ratio(self.font.text(image, scaled(OWN_ENERGY_TEXT, scale), scale, gap=1))
        return {**self.target(image, scale), "speed": read_speed(image, scale),
                "hull_current": hull[0] if hull and hull[2] == "points" else None,
                "hull_max": hull[1] if hull and hull[2] == "points" else None,
                "energy_current": energy[0] if energy and energy[2] == "points" else None,
                "energy_max": energy[1] if energy and energy[2] == "points" else None,
                "hud_scale": scale}

    def target(self, image, scale):
        """The selected target's fields alone (the native reader's fallback reads only these)."""
        card = self.card.read(image, scale)
        asteroid = card["present"] is True and card["kind"] == "asteroid"
        points = asteroid and card["hp_unit"] == "points"
        portrait = None
        if asteroid:
            box = shifted(CARD_PORTRAIT, scale, card["card_offset"])
            portrait = (np.asarray(image.crop(box).convert("L").resize((12, 12))) // 32).flatten().tolist()
        maximum = card["max_hp"] if points else None
        distance = card["distance"]
        if asteroid and distance is None:
            # The card's range on bright scenery: the range under the rock's bracket instead.
            from .selected_scan_vision import read_label_distance, read_selected_marker
            box, _, _ = read_selected_marker(image, selected_asteroid_verified=True, hud_scale=scale)
            distance = read_label_distance(image, box, scale, self.font) if box else None
        return {"distance": distance, "asteroid_selected": asteroid,
                "target_max_hp": maximum, "target_current_hp": card["current_hp"] if points else None,
                "target_identity": f"asteroid:hp:{maximum}" if maximum is not None else None,
                "target_portrait": portrait, "card": card}
