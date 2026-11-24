"""The sector's name off the top bar ("HATIR", "276 EXRUN"): white letters at the far left,
followed by the red outpost line.

The letters are cut from a near-white, colourless mask (live, a sunlit rock behind the
label joined them in a plain brightness mask), and the name ends at the first wide gap.
Each glyph is matched against sector-font.json, learnt from labelled samples (`learn`);
a letter not learnt yet reads "?", so every sector still has a name of its own.
"""
import json
from pathlib import Path

import cv2
import numpy as np

from .hud_scale import ScaledFont, despeckle

FONT = Path(__file__).with_name("sector-font.json")
LETTERS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-'"


def glyphs(image):
    """[(gap before, glyph raster)] of the sector label, measured at 4K (k = height / 2160)."""
    k = image.size[1] / 2160
    band = np.asarray(image.convert("RGB").crop((0, round(18 * k), round(900 * k), round(58 * k))), dtype=int)
    spread = band.max(2) - band.min(2)
    strict = (band.min(2) > 205) & (spread < 14)
    # Whole letters from a looser mask, kept only where they hold a strict near-white pixel: at
    # 1080 (2026-11-24, 51 BONAMIST) the letters are 8 px tall, their anti-aliased strokes
    # greyer, and the strict mask alone split them into slivers.
    count, labels = cv2.connectedComponents(((band.min(2) > 120) & (spread < 40)).astype(np.uint8), connectivity=8)
    seeded = np.zeros(count, bool)
    seeded[np.unique(labels[strict])] = True
    seeded[0] = False
    mask = despeckle(seeded[labels], round(6 * k * k))
    edges = np.flatnonzero(np.diff(np.r_[False, mask.any(0), False]))
    found, last, start = [], None, None
    for left, right in zip(edges[::2], edges[1::2]):
        gap = None if last is None else (left - last) / k
        if gap is not None and gap > 60:
            break  # the red outpost line sits in this gap: the name ended
        if gap is not None and gap <= 2:
            # One empty column inside a letter (the 1080 M): letters stand 4 or more apart.
            gap, left = found.pop()[0], start
        rows = np.flatnonzero(mask[:, left:right].any(1))
        found.append((gap, mask[rows[0]:rows[-1] + 1, left:right]))
        last, start = right, left
    return found


def read_sector(image, font=None):
    """The sector's name, "?" for letters not learnt yet; None when no label shows."""
    font = font or _font()
    found = glyphs(image)
    if not found or font is None:
        return None
    text = ""
    for gap, raster in found:
        if gap is not None and gap > 9:
            text += " "
        text += font.classify(raster, 1., LETTERS, margin=0) or "?"
    return text


def learn(samples, path=FONT):
    """Write the font from [(image, its sector name)] samples: one raster per letter seen."""
    data = {"name": "sector-label", "scale": 1., "glyphs": {}}
    for image, name in samples:
        letters = name.replace(" ", "")
        found = glyphs(image)
        if len(found) != len(letters):
            raise ValueError(f"{name!r}: {len(found)} glyphs for {len(letters)} letters")
        for char, (_, raster) in zip(letters, found):
            data["glyphs"].setdefault(char, []).append(["".join("1" if v else "0" for v in row) for row in raster])
    Path(path).write_text(json.dumps(data, indent=0), encoding="utf-8")


def _font():
    return ScaledFont(FONT) if FONT.exists() else None
