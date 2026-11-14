"""The ammo count on a weapon slot's plate: the white digits under its hexagon.

Placed by the measured HUD scale from the client's bottom-right corner (weapon_slots
PLATES), in a box around the plate centre. A firing slot's white outline ring crosses
the box's lower right (live, 1552 read as five glyphs); it always reaches the box's
bottom edge and the digits never do, so blobs touching an edge are dropped. Glyphs are white (every channel above 170) and compared with
references cut from real frames (ammo-plate-digits.json) on a shared grid, so other
HUD sizes read too. All rocket slots share one pool (live in Gemino: "Heavy HE
Warhead x683" in the ammo panel, 683 on every rocket plate).
"""
import json
from pathlib import Path

import numpy as np
from PIL import Image

from .weapon_slots import PLATES

BANK = Path(__file__).with_name("ammo-plate-digits.json")
BOX = (-22, -7, 24, 13)  # native px around the plate centre: left, top, right, bottom
WHITE = 170
GRID = (6, 9)
_bank = None


def _grid(mask):
    return np.asarray(Image.fromarray(mask.astype(np.uint8) * 255).resize(GRID, Image.BILINEAR), dtype=float) / 255


def _references():
    global _bank
    if _bank is None:
        data = json.loads(BANK.read_text(encoding="utf-8"))["digits"]
        _bank = [(digit, _grid(np.array([[c == "1" for c in row] for row in rows])), len(rows[0]) / len(rows))
                 for digit, variants in data.items() for rows in variants]
    return _bank


def _without_edge_blobs(mask):
    """`mask` less every 8-connected blob touching its bottom or sides: a firing slot's outline
    ring. It may share columns with the last digit (live: 1552 read 155), never pixels."""
    height, width = mask.shape
    seen, keep = np.zeros_like(mask), mask.copy()
    for y0, x0 in zip(*np.nonzero(mask)):
        if seen[y0, x0]:
            continue
        stack, blob, edge = [(y0, x0)], [], False
        seen[y0, x0] = True
        while stack:
            y, x = stack.pop()
            blob.append((y, x))
            edge = edge or y == height - 1 or x in (0, width - 1)
            for ny in (y - 1, y, y + 1):
                for nx in (x - 1, x, x + 1):
                    if 0 <= ny < height and 0 <= nx < width and mask[ny, nx] and not seen[ny, nx]:
                        seen[ny, nx] = True
                        stack.append((ny, nx))
        if edge:
            for y, x in blob:
                keep[y, x] = False
    return keep


def read_ammo(image, scale, slot):
    """The count on `slot`'s plate, or None when it does not read cleanly."""
    width, height = image.size
    dx, dy = PLATES[slot]
    cx, cy = width - dx * scale, height - dy * scale
    box = tuple(int(round(c + d * scale)) for c, d in zip((cx, cy, cx, cy), BOX))
    rgb = np.asarray(image.crop(box).convert("RGB"), dtype=int)
    mask = _without_edge_blobs(rgb.min(2) > WHITE)
    edges = np.flatnonzero(np.diff(np.r_[False, mask.any(0), False]))
    runs = list(zip(edges[::2], edges[1::2]))
    if not 1 <= len(runs) <= 5:
        return None
    text, heights = "", []
    for left, right in runs:
        ys = np.flatnonzero(mask[:, left:right].any(1))
        glyph = mask[ys[0]:ys[-1] + 1, left:right]
        heights.append(glyph.shape[0])
        aspect = glyph.shape[1] / glyph.shape[0]
        if aspect < .35:  # a "1" is a narrow bar
            text += "1"
            continue
        shape = _grid(glyph)
        scores = sorted((float(np.mean(np.abs(shape - ref))), digit) for digit, ref, ratio in _references()
                        if digit != "1")
        if scores[0][0] > .18 or scores[1][0] - scores[0][0] < .04:
            return None
        text += scores[0][1]
    if max(heights) - min(heights) > 1 or max(heights) < 6 * scale or text[0] == "0" and len(text) > 1:
        return None
    return int(text)


def rocket_ammo(image, scale, rocket_slots):
    """The shared rocket pool: the reading most rocket plates agree on, or None."""
    readings = [read_ammo(image, scale, slot) for slot in rocket_slots]
    readings = [r for r in readings if r is not None]
    if not readings:
        return None
    best = max(set(readings), key=readings.count)
    return best if readings.count(best) * 2 > len(readings) or len(readings) == 1 else None
