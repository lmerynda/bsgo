"""Weapon stats off the game's tooltip, which shows while the mouse rests on a weapon slot.

The tooltip is a panel of flat (15, 15, 15) under the slot, with one stat per row:
a label on the left ("Range", "Optimal Range", ...), the value on the right
("200 - 2688.89", "1271.11 m"). Rows differ by weapon (rockets have no Optimal
Range), so rows are found by their label, not their place. Labels are matched as
whole words and digits one by one against references cut from real tooltips
(weapon-tooltip-font.json), both on a shared grid, so any HUD size reads.
A dot and a dash are told by shape. Measured 2026-10-29 on a 4K client:
- Type F1(M) 'Hounder' Heavy Missile Battery: Range 200 - 2688.89, no Optimal Range;
- Type E2(M) 'Crippler' Heavy Cannon: Range 0 - 2000, Optimal Range 1271.11 m.
"""
import json
from pathlib import Path
import re

import numpy as np
from PIL import Image

FONT = Path(__file__).with_name("weapon-tooltip-font.json")
BACKGROUND = 15            # the panel's flat grey
TEXT = 110                 # text pixels: every channel above this
GRID = (8, 12)             # (w, h) digits are compared on
WORD_GRID = (40, 8)        # (w, h) labels are compared on
LABELS = ("Damage", "Armor Piercing", "Range", "Optimal Range", "Turn Speed", "Speed", "Accuracy",
          "Critical Offense", "Reload", "Power Cost", "Firing Arc")


def _grid(mask, size):
    return np.asarray(Image.fromarray(mask.astype(np.uint8) * 255).resize(size, Image.BILINEAR), dtype=float) / 255


def panel(rgb):
    """(left, top, right, bottom) of the tooltip's flat panel, or None."""
    flat = (np.abs(rgb - BACKGROUND) <= 2).all(2)
    columns = np.flatnonzero(flat.mean(0) > .25)
    if not len(columns):
        return None
    # The panel's columns, joined across the thin borders inside it.
    runs = np.split(columns, np.flatnonzero(np.diff(columns) > 40) + 1)
    run = max(runs, key=len)
    rows = np.flatnonzero(flat[:, run[0]:run[-1] + 1].mean(1) > .45)
    if not len(rows):
        return None
    runs = np.split(rows, np.flatnonzero(np.diff(rows) > 40) + 1)
    rows = max(runs, key=len)
    if run[-1] - run[0] < 200 or rows[-1] - rows[0] < 200:
        return None
    return int(run[0]), int(rows[0]), int(run[-1]) + 1, int(rows[-1]) + 1


def rows(rgb, box):
    """[(label mask, value mask)] per text row with a label and a value."""
    left, top, right, bottom = box
    text = rgb[top:bottom, left:right].min(2) > TEXT
    lines = np.flatnonzero(text.sum(1) >= 2)
    found = []
    for band in np.split(lines, np.flatnonzero(np.diff(lines) > 2) + 1):
        if len(band) < 8:
            continue
        line = text[band[0]:band[-1] + 1]
        xs = np.flatnonzero(line.any(0))
        gaps = np.diff(xs)
        if not len(gaps):
            continue
        cut = int(np.argmax(gaps))
        # Words are a few px apart; label and value are a wide column gap apart.
        if gaps[cut] < 6 * line.shape[0] / 26 * 8:
            continue
        found.append((_trim(line[:, xs[0]:xs[cut] + 1]), _trim(line[:, xs[cut + 1]:xs[-1] + 1])))
    return found


def _trim(mask):
    ys, xs = np.nonzero(mask)
    return mask[ys.min():ys.max() + 1, xs.min():xs.max() + 1] if len(ys) else mask


def glyphs(mask):
    """Column-separated glyphs of a value, left to right, with their row span in the value."""
    columns = np.flatnonzero(np.diff(np.r_[False, mask.any(0), False]))
    out = []
    for left, right in zip(columns[::2], columns[1::2]):
        ys = np.flatnonzero(mask[:, left:right].any(1))
        out.append((mask[ys[0]:ys[-1] + 1, left:right], int(ys[0]), int(ys[-1]) + 1, int(left)))
    return out


class TooltipFont:
    def __init__(self, path=FONT):
        data = json.loads(Path(path).read_text(encoding="utf-8"))
        raster = lambda rows: np.array([[c == "1" for c in row] for row in rows], dtype=bool)
        self.labels = [(name, _grid(raster(rows), WORD_GRID), len(rows[0]) / len(rows))
                       for name, variants in data["labels"].items() for rows in variants]
        self.digits = [(char, _grid(raster(rows), GRID), len(rows[0]) / len(rows))
                       for char, variants in data["digits"].items() for rows in variants]

    def label(self, mask):
        shape, aspect = _grid(mask, WORD_GRID), mask.shape[1] / mask.shape[0]
        scores = sorted((float(np.mean(np.abs(shape - ref))), name) for name, ref, ratio in self.labels
                        if abs(aspect - ratio) <= .15 * ratio)
        return scores[0][1] if scores and scores[0][0] < .2 else None

    def char(self, glyph, top, bottom, height):
        """A digit, '.', '-', or None (letters, units, degree signs)."""
        h, w = glyph.shape
        if h <= .3 * height and bottom >= .8 * height:
            return "."
        if h <= .3 * height and w >= 1.5 * h and .3 * height <= (top + bottom) / 2 <= .7 * height:
            return "-"
        if h < .7 * height:
            return None
        shape, aspect = _grid(glyph, GRID), w / h
        scores = sorted((float(np.mean(np.abs(shape - ref))), char) for char, ref, ratio in self.digits
                        if abs(aspect - ratio) <= .25 + .2 * ratio)
        return scores[0][1] if scores and scores[0][0] < .2 else None

    def numbers(self, mask):
        """The numbers in a value ("200 - 2688.89" -> [200.0, 2688.89])."""
        height = mask.shape[0]
        parts = glyphs(mask)
        # Digits set the line height; a unit's letters can be shorter.
        tall = [b - t for _, t, b, _ in parts if b - t >= .7 * height]
        height = max(tall) if tall else height
        text = "".join(self.char(g, t, b, height) or " " for g, t, b, _ in parts)
        return [float(n) for n in re.findall(r"\d+(?:\.\d+)?", text)]


def read_tooltip(image, font=None):
    """{label: [numbers]} for the weapon tooltip on screen, or None when none shows."""
    font = font or TooltipFont()
    rgb = np.asarray(image.convert("RGB"), dtype=int)
    box = panel(rgb)
    if box is None:
        return None
    stats = {}
    for label, value in rows(rgb, box):
        name = font.label(label)
        if name and name not in stats:
            stats[name] = font.numbers(value)
    return stats or None


def ranges(stats):
    """(max range, optimal range) in metres from read_tooltip's stats; either may be None."""
    stats = stats or {}
    reach = stats.get("Range") or []
    optimal = stats.get("Optimal Range") or []
    return (reach[-1] if len(reach) >= 2 else None), (optimal[0] if optimal else None)
