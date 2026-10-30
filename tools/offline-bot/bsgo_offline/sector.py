"""The sector's name off the top bar ("HATIR", "276 EXRUN"): white letters at the far left,
followed by the red outpost line.

The letters are cut from a near-white, colourless mask (live, a sunlit rock behind the
label joined them in a plain brightness mask), and the name ends at the first wide gap.
Each glyph is matched against sector-font.json, learnt from labelled samples (`learn`);
a letter not learnt yet reads "?", so every sector still has a name of its own.
"""
import json
from pathlib import Path

import numpy as np

from .hud_scale import ScaledFont, despeckle

FONT = Path(__file__).with_name("sector-font.json")
LETTERS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-'"


def glyphs(image):
    """[(gap before, glyph raster)] of the sector label, measured at 4K (k = height / 2160)."""
    k = image.size[1] / 2160
    band = np.asarray(image.convert("RGB").crop((0, round(18 * k), round(900 * k), round(58 * k))), dtype=int)
    mask = despeckle((band.min(2) > 205) & (band.max(2) - band.min(2) < 14), round(6 * k * k))
    edges = np.flatnonzero(np.diff(np.r_[False, mask.any(0), False]))
    found, last = [], None
    for left, right in zip(edges[::2], edges[1::2]):
        gap = None if last is None else (left - last) / k
        if gap is not None and gap > 60:
            break  # the red outpost line sits in this gap: the name ended
        rows = np.flatnonzero(mask[:, left:right].any(1))
        found.append((gap, mask[rows[0]:rows[-1] + 1, left:right]))
        last = right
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
