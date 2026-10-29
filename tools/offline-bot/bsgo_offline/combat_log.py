"""Read the latest resource yield ("+ 7873 X Tylium") from the chat's Combat Log tab.

After an asteroid is destroyed the log prints a white line "+ <amount> X <resource>
(Faction bonus: +<n>)"; the amount already includes the bonus (live: the daily
counter rose by exactly it). Damage lines above it are blue. The player's quest
counters stop at their limit and vanish when done, so this is the yield record.

Glyphs are cut by empty columns, words by gaps over 0.3 line heights, and digits
are matched against templates cut from real 4K damage lines
(data/combat-log/damage-digits.png). A glyph that matches no digit closely is not
guessed: the line is skipped.
"""
from functools import lru_cache
from pathlib import Path

import numpy as np
from PIL import Image

# The chat text column as fractions of the frame (live 4K: 105-800 x 1480-1990),
# right of the chat buttons, left of the two round icons at the chat's right edge
# (inside the box they merged the last lines into one) and above the news ticker.
LOG_BOX = (105 / 3840, 1480 / 2160, 800 / 3840, 1990 / 2160)
# The damage values of the template image's lines, top to bottom.
TEMPLATE_VALUES = (231, 244, 315, 193, 182, 506, 256, 276, 218, 222, 213, 135, 137)
GLYPH = (12, 18)
MATCH = .18  # mean absolute difference to the nearest digit template


def _ink(image):
    rgb = np.asarray(image.convert("RGB"), dtype=np.int16)
    red, blue = rgb[..., 0], rgb[..., 2]
    spread = rgb.max(axis=2) - rgb.min(axis=2)
    white = (rgb.min(axis=2) > 150) & (spread < 50)
    return (blue > 150) & (blue > red + 40) | white, white


def _lines(ink, minimum):
    rows = list(ink.sum(axis=1) > 1) + [False]
    out, start = [], None
    for y, value in enumerate(rows):
        if value and start is None:
            start = y
        elif not value and start is not None:
            if minimum <= y - start <= 3 * minimum:
                out.append((start, y))
            start = None
    return out


def _words(ink, top, bottom):
    columns = list(ink[top:bottom].any(axis=0)) + [False]
    glyphs, start = [], None
    for x, value in enumerate(columns):
        if value and start is None:
            start = x
        elif not value and start is not None:
            glyphs.append((start, x))
            start = None
    words, current = [], []
    for glyph in glyphs:
        if current and glyph[0] - current[-1][1] > .3 * (bottom - top):
            words.append(current)
            current = []
        current.append(glyph)
    return words + ([current] if current else [])


def _shape(mask):
    rows, columns = np.where(mask)
    if not len(rows):
        return None
    mask = mask[rows.min():rows.max()+1, columns.min():columns.max()+1]
    return np.asarray(Image.fromarray(mask.astype(np.uint8) * 255).resize(GLYPH, Image.BILINEAR),
                      dtype=np.float32) / 255


@lru_cache(maxsize=1)
def _templates():
    with Image.open(Path(__file__).parent / "data" / "combat-log" / "damage-digits.png") as image:
        ink, _ = _ink(image)
    samples = {}
    lines = _lines(ink, 12)
    if len(lines) != len(TEMPLATE_VALUES):
        raise RuntimeError("combat log digit templates do not match their values")
    for (top, bottom), value in zip(lines, TEMPLATE_VALUES):
        number = _words(ink, top, bottom)[2]  # "You deal <value> damage ..."
        for digit, (left, right) in zip(str(value), number):
            samples.setdefault(digit, []).append(_shape(ink[top:bottom, left:right]))
    return {digit: np.mean(shapes, axis=0) for digit, shapes in samples.items()}


def _digit(shape, templates):
    if shape is None:
        return None
    errors = {digit: float(np.abs(template - shape).mean()) for digit, template in templates.items()}
    best = min(errors, key=errors.get)
    return best if errors[best] <= MATCH else None


def _plus(shape):
    # A cross: ink along the middle row and the middle column, little in the corners.
    if shape is None:
        return False
    h, w = shape.shape
    corners = (shape[:h//4, :w//4].mean() + shape[:h//4, -w//4:].mean()
               + shape[-h//4:, :w//4].mean() + shape[-h//4:, -w//4:].mean()) / 4
    # Strokes are 2 px at 4K: take each row's / column's strongest pixel near the middle.
    across = shape[h//2-2:h//2+2].max(axis=0).mean()
    down = shape[:, w//2-2:w//2+2].max(axis=1).mean()
    return across > .6 and down > .6 and corners < .2


def read_last_yield(image):
    """{"amount", "line"} for the lowest yield line in the visible log, or None.

    `line` is the line's top in the crop: with the amount it tells a new line
    from the one read after the previous kill.
    """
    left, top, right, bottom = LOG_BOX
    w, h = image.size
    crop = image.crop((round(left * w), round(top * h), round(right * w), round(bottom * h)))
    ink, white = _ink(crop)
    templates = _templates()
    found = None
    for line_top, line_bottom in _lines(ink, max(8, round(12 * h / 2160))):
        if white[line_top:line_bottom].sum() < .6 * ink[line_top:line_bottom].sum():
            continue  # damage and system lines are blue
        words = _words(ink, line_top, line_bottom)
        if len(words) < 3 or len(words[0]) != 1:
            continue
        if not _plus(_shape(ink[line_top:line_bottom, words[0][0][0]:words[0][0][1]])):
            continue
        digits = [_digit(_shape(ink[line_top:line_bottom, a:b]), templates) for a, b in words[1]]
        if digits and None not in digits:
            found = {"amount": int("".join(digits)), "line": line_top}
    return found
