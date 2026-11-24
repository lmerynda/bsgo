"""Game dialogs that answer with a click: a run must never click while one is up.

Live in Hatir (2026-11-17, at the Cylon beacon): "SQUADRON INVITATION - You have been invited
to a squadron by ___, do you accept?" with No / Yes buttons came up in the middle of the
screen while Auto-mine's scan pass was clicking rocks; a click on Yes joins another player's
squadron. The dialog is a flat dark panel ((15, 15, 15), no spread at all) centred on the
screen, its buttons a dark red ((116, 37, 37)) row under it. Flight views there spread 27-37.
Places are HUD units from the screen's centre (pixels / HUD factor; measured at 0.8678).

The game's exit prompt, "ARE YOU SURE YOU WANT TO EXIT THE GAME? YES / NO", is a smaller box
near the top: its inside a flat dark red ((13, 1, 1)) above the text and under the buttons.
Live it came up twice in a night (Escape from a phone over RustDesk, it seems) and the game
closed: a click on YES quits.
"""
import numpy as np

BODY = (-346, 0, 346, 75)        # the message area
BUTTONS = ((-12, 109, 127, 144), (196, 109, 334, 144))  # No, Yes
FLAT = 4.     # the body's spread: 0 live on the dialog
DARK = 40.    # its mean brightness: 15 live
RED = .5      # share of a button box in its red
EXIT_BANDS = ((-184, -574, 184, -565), (-184, -463, 184, -454))  # flat dark red inside the exit prompt


def _box(rgb, scale, box):
    height, width = rgb.shape[:2]
    left, top, right, bottom = (round((width if i % 2 == 0 else height) / 2 + v * scale) for i, v in enumerate(box))
    return rgb[max(0, top):max(0, bottom), max(0, left):max(0, right)]


def exit_prompt(rgb, scale):
    """The exit prompt's flat dark red: red 8-25, next to no green or blue (1 live; flight 6+)."""
    for band in EXIT_BANDS:
        part = _box(rgb, scale, band)
        if part.size == 0:
            return False
        r, g, b = (part[..., i] for i in range(3))
        if not (8 <= float(r.mean()) <= 25 and float(g.mean()) < 3 and float(b.mean()) < 3 and float(r.std()) < 4):
            return False
    return True


def dialog_shown(image, scale=None):
    """Whether a two-button game dialog (an invitation, the exit prompt) is up."""
    if image is None:
        return False
    rgb = np.asarray(image.convert("RGB"), dtype=np.int16)
    scale = scale or rgb.shape[0] / 1665
    if exit_prompt(rgb, scale):
        return True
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


def connection_lost(image):
    """The game's "CONNECTION LOST" screen (live 2026-11-24 03:00: a server restart or kick):
    a black screen with only a block of white text and a Close button around its centre, and
    no HUD. Live nearly all of it is under 40 and every bright pixel sits in the middle."""
    if image is None:
        return False
    grey = np.asarray(image.convert("L"), dtype=np.uint8)
    height, width = grey.shape
    if not height or not width or float((grey < 40).mean()) < .97:
        return False
    bright = grey > 150
    top, bottom, left, right = height * 3 // 10, height * 7 // 10, width * 3 // 10, width * 7 // 10
    inside = int(bright[top:bottom, left:right].sum())
    return inside >= .0005 * height * width and int(bright.sum()) - inside <= .0001 * height * width
