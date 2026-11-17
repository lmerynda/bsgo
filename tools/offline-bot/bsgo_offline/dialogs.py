"""Game dialogs that answer with a click: a run must never click while one is up.

Live in Hatir (2026-11-17, at the Cylon beacon): "SQUADRON INVITATION - You have been invited
to a squadron by ___, do you accept?" with No / Yes buttons came up in the middle of the
screen while Auto-mine's scan pass was clicking rocks; a click on Yes joins another player's
squadron. The dialog is a flat dark panel ((15, 15, 15), no spread at all) centred on the
screen, its buttons a dark red ((116, 37, 37)) row under it. Flight views there spread 27-37.
Places are HUD units from the screen's centre (pixels / HUD factor; measured at 0.8678).
"""
import numpy as np

BODY = (-346, 0, 346, 75)        # the message area
BUTTONS = ((-12, 109, 127, 144), (196, 109, 334, 144))  # No, Yes
FLAT = 4.     # the body's spread: 0 live on the dialog
DARK = 40.    # its mean brightness: 15 live
RED = .5      # share of a button box in its red


def _box(rgb, scale, box):
    height, width = rgb.shape[:2]
    left, top, right, bottom = (round((width if i % 2 == 0 else height) / 2 + v * scale) for i, v in enumerate(box))
    return rgb[max(0, top):max(0, bottom), max(0, left):max(0, right)]


def dialog_shown(image, scale=None):
    """Whether a two-button game dialog covers the middle of `image`."""
    if image is None:
        return False
    rgb = np.asarray(image.convert("RGB"), dtype=np.int16)
    scale = scale or rgb.shape[0] / 1665
    body = _box(rgb, scale, BODY)
    if body.size == 0 or float(body.std()) > FLAT or float(body.mean()) > DARK:
        return False
    def red(box):
        part = _box(rgb, scale, box)
        if part.size == 0:
            return 0.
        r, g, b = part[..., 0], part[..., 1], part[..., 2]
        return float(((r > 90) & (r > g + 50) & (r > b + 50)).mean())
    return any(red(box) >= RED for box in BUTTONS)
