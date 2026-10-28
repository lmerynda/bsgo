"""Find squadmates' "select their target" buttons on the native large-HUD frame.

A squadmate with a target shows a red crosshair button right of their squad
card; clicking it selects that same target. Squad cards fill a fixed grid in the
upper left: two columns of five rows, the own ship first, so up to nine
squadmates. Each slot's button is matched against the measured button shape
(both its red fill and the dark crosshair), searched a few pixels around the
slot. Measured on 90 frames from 2026-10-12: buttons score 0.8-1.0 and every
empty slot 0.3 or less.

The right column's first button sits partly under the selected-target card, so
only its visible left part is matched and clicked there.

At other client sizes or HUD settings the panel is the native one scaled (see
hud_scale.py). Given the measured factor, each slot is resampled to native size
and matched the same way, a few pixels wider for the factor's error. Measured
on 340 frames at 3840 x 2160 (factor 1.2975): buttons 0.65-0.84, including pale
ones over a pink nebula, and every empty slot 0.25 or less.
"""
import numpy as np
from PIL import Image


NATIVE_SIZE = (2560, 1440)
COLUMNS = (312, 802)                 # button left edges
ROWS = (98, 218, 339, 459, 579)      # button top edges, one per squad card row
COVERED_WIDTH = 38                   # visible part of the button under the target card
SEARCH = 3                           # pixels searched around each slot
MIN_SCORE = .6
SCALED_SEARCH = 6                    # native pixels, at a measured HUD factor
SCALED_MIN_SCORE = .5

# 49 x 46 red-fill mask of one button, measured from frame-1791865545799.
TEMPLATE = np.array([[c == "#" for c in row] for row in """
.........###############################.........
.......##################################........
......################...##################......
.....#################....#################......
.....#################....##################.....
....##################......#################....
....################.........################....
...##############..............###############...
...#############.................#############...
...############...................#############..
...##########......................############..
..###########......###.....##.......###########..
..#########.......####....####.......##########..
..#########.....######....######.....###########.
..#########.....#######...######......##########.
..########......#######...########.....#########.
.########.....#########..#########......#########
.#######......####################......#########
.#######.......##################.......#########
#####...............########................#####
####.................######.................#####
####................########................#####
#####.#............##########...............#####
.#######.........##############............######
.#######......#########..########.......########.
.#########....#########..#########......########.
.#########.....########..#########.....#########.
..#########.....#######...########.....#########.
..#########.....######....######......##########.
..##########.....#####....#####......##########..
..##########.......###....#..........##########..
...##########.......................###########..
...###########.....................###########...
...#############..................############...
...###############..............##############...
...###############.............##############....
....##################......#################....
.....#################....###################....
.....#################....#################......
......#################...#################......
......#################..##################......
.......################..#################.......
.......################.#################........
........#################################........
.........###############################.........
..........#############################..........
""".split()], dtype=bool)


def slots():
    """(slot, column, row, left, top) in squad order; slot 1 is the first squadmate."""
    found = []
    for column, left in enumerate(COLUMNS):
        for row, top in enumerate(ROWS):
            if column == 0 and row == 0:
                continue  # the own ship's card
            found.append((len(found) + 1, column, row, left, top))
    return found


def red(rgb):
    rgb = rgb.astype(int)
    r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    return (r >= 150) & (r - g >= 70) & (r - b >= 60) & (g >= 40)


def match(mask, left, top, width, search=SEARCH):
    """Best overlap (IoU) of the template's first `width` columns near (left, top)."""
    template = TEMPLATE[:, :width]
    height = template.shape[0]
    best = (0., left, top)
    for dy in range(-search, search + 1):
        for dx in range(-search, search + 1):
            y, x = top + dy, left + dx
            patch = mask[y:y + height, x:x + width]
            if patch.shape != template.shape:
                continue
            union = np.count_nonzero(patch | template)
            score = np.count_nonzero(patch & template) / union if union else 0.
            if score > best[0]:
                best = (score, x, y)
    return best


def read_squad_targets(image, scale=None):
    """Squadmates whose target can be selected, in squad order, with click points.

    `scale` is the measured HUD factor; without one only the native client is read.
    """
    if scale is not None and not (scale == 1 and image.size == NATIVE_SIZE):
        return read_scaled(image, scale)
    if image.size != NATIVE_SIZE:
        return {"buttons": [], "reason": "squad_layout_unverified", "slots_checked": 0}
    height = ROWS[-1] + TEMPLATE.shape[0] + SEARCH + 1
    width = COLUMNS[-1] + TEMPLATE.shape[1] + SEARCH + 1
    mask = red(np.asarray(image.crop((0, 0, width, height)).convert("RGB")))
    buttons = []
    for slot, column, row, left, top in slots():
        visible = COVERED_WIDTH if (column, row) == (1, 0) else TEMPLATE.shape[1]
        score, x, y = match(mask, left, top, visible)
        if score >= MIN_SCORE:
            buttons.append({"slot": slot, "column": column, "row": row, "score": round(float(score), 3),
                            "point": [x + visible // 2, y + TEMPLATE.shape[0] // 2]})
    return {"buttons": buttons, "reason": None, "slots_checked": len(slots())}


def read_scaled(image, scale):
    """Each slot resampled to native size and matched there; points in image pixels."""
    margin = SCALED_SEARCH + 1
    height, width = TEMPLATE.shape
    buttons = []
    for slot, column, row, left, top in slots():
        box = (left - margin, top - margin, left + width + margin, top + height + margin)
        patch = image.crop(tuple(round(value * scale) for value in box)).convert("RGB").resize(
            (box[2] - box[0], box[3] - box[1]), Image.BOX)
        visible = COVERED_WIDTH if (column, row) == (1, 0) else width
        score, x, y = match(red(np.asarray(patch)), margin, margin, visible, SCALED_SEARCH)
        if score >= SCALED_MIN_SCORE:
            point = (box[0] + x + visible // 2, box[1] + y + height // 2)
            buttons.append({"slot": slot, "column": column, "row": row, "score": round(float(score), 3),
                            "point": [round(point[0] * scale), round(point[1] * scale)]})
    return {"buttons": buttons, "reason": None, "slots_checked": len(slots()), "hud_scale": scale}
