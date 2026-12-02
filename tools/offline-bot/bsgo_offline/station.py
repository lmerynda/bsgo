"""The outpost: docked or in space, the DOCK button, the hangar, COMMAND and UNDOCK.

Measured live in 51 Bonamist (2026-11-24, 2560 x 1440 fullscreen, HUD factor 0.865):
- In flight, within ~700 m of the outpost, a DOCK button sits at the top centre.
- Docked, a bar of five red buttons (Hangar, Ship Customization, Item Shop, Ship Repair,
  Dradis Contact) runs along the bottom middle and UNDOCK sits at the top centre. In flight
  the bottom middle is the radar and space: the bar's red share reads 0.68-0.87 docked and
  under 0.06 on 58 flight frames. The galaxy map is red everywhere, so it is ruled out first.
- The hangar panel: ship thumbnails in two rows, the chosen ship's name under its picture,
  COMMAND under that, then "Do you really want to command this ship? Ok / Cancel".
- After a ship change UNDOCK counts down ~29 s; arrival shows "Perform any action to enter
  the sector (will enter sector in 10 seconds)".

Places are HUD units (pixels / the HUD factor): `CENTRE` from the screen's centre, `TOP` from
its top centre, `BOTTOM` from its bottom centre.
"""
from pathlib import Path

import numpy as np

from .galaxy_map import map_shown

BAR = (-462, -140, 462, -28)       # BOTTOM: the station's button bar
BAR_RED = .5
UNDOCK = (0, 91)                   # TOP
DOCK = (0, 105)                    # TOP: the in-flight DOCK button
DOCK_BOX = (-40, 60, 40, 160)      # TOP: the DOCK button's icon and word
HANGAR = (-630, -89)               # BOTTOM
COMMAND = (-240, 465)              # CENTRE
OK = (-81, 143)                    # CENTRE: the confirm dialog's Ok
NAME_BOX = (-988, -541, -555, -506)  # CENTRE: the chosen ship's name atop its description (a hover tooltip covers the one under the picture)
# The hangar's thumbnails, row by row, CENTRE (live: 9 then 6).
SLOTS = tuple((round((x * 1.7582 - 1280) / .865), -487) for x in (547, 612, 680, 746, 808, 872, 950, 1028, 1112)) \
    + tuple((round((x * 1.7582 - 1280) / .865), -369) for x in (557, 648, 748, 848, 938, 1042))
NAMES = Path(__file__).with_name("data") / "ship-names"   # <ship>.png: a name crop at HUD factor 1
NAME_MATCH = .92  # live: the same name 1.0; "Advanced Spectre" against the Hel 0.77
# CENTRE: the two thin red rails of the hangar description's scrollbar, its positive proof (live
# 2026-11-29: 0.67-0.73 red on every hangar frame, whichever ship is chosen; 0.0 on the Item Shop,
# an upgrade window and the station lobby).
RAILS = ((-476, -486, -472, 440), (-450, -486, -446, 440))
RAIL_RED = .5
COMMAND_BOX = (-367, 444, -113, 486)  # CENTRE: around the COMMAND button
COMMAND_CROP = Path(__file__).with_name("data") / "station" / "command.png"
COMMAND_MATCH = .9  # live: 1.0 when it shows; 0.28 at most for the ship flown now (DONE instead)


def command_offered(image, scale=None):
    """Whether the chosen hangar ship offers COMMAND (not the ship flown now, which shows DONE)."""
    from PIL import Image
    if image is None or not COMMAND_CROP.exists():
        return False
    known = np.asarray(Image.open(COMMAND_CROP).convert("L"), dtype=np.float32)
    rgb = crop(image, COMMAND_BOX, "CENTRE", scale)
    seen = np.asarray(Image.fromarray(rgb.mean(axis=2).astype(np.uint8)).resize(known.shape[::-1]), dtype=np.float32)
    a, b = known - known.mean(), seen - seen.mean()
    norm = float(np.sqrt((a * a).sum() * (b * b).sum()))
    return bool(norm) and float((a * b).sum() / norm) >= COMMAND_MATCH


def scale_of(image, scale=None):
    return scale or image.size[1] / 1665


def point(image, place, anchor, scale=None):
    """`place` (HUD units from `anchor`) as a pixel."""
    s, (width, height) = scale_of(image, scale), image.size
    base = {"CENTRE": (width / 2, height / 2), "TOP": (width / 2, 0), "BOTTOM": (width / 2, height)}[anchor]
    return round(base[0] + place[0] * s), round(base[1] + place[1] * s)


def crop(image, box, anchor, scale=None):
    left, top = point(image, box[:2], anchor, scale)
    right, bottom = point(image, box[2:], anchor, scale)
    return np.asarray(image.convert("RGB").crop((left, top, right, bottom)), dtype=np.int16)


def red_share(rgb):
    if rgb.size == 0:
        return 0.
    r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    return float(((r > 90) & (r > g + 45) & (r > b + 45)).mean())


def docked(image, scale=None):
    """Whether the station's button bar shows (and not the all-red galaxy map)."""
    return image is not None and not map_shown(image) and red_share(crop(image, BAR, "BOTTOM", scale)) >= BAR_RED


def dock_offered(image, scale=None):
    """Whether the in-flight DOCK button shows at the top centre: its white icon and word (live:
    0.148 of the box white; 0.0 on every flight and map frame without it). White, not only
    bright: live 2026-12-02 Hatir's yellow nebula behind the box read 0.07-0.09 over 170 grey,
    so a dock was clicked with no button there and the dock failed."""
    if image is None or docked(image, scale) or map_shown(image):
        return False
    box = crop(image, DOCK_BOX, "TOP", scale).astype(np.int16)
    white = (box.mean(axis=2) > 170) & (box.max(axis=2) - box.min(axis=2) < 40)
    return white.size > 0 and float(white.mean()) >= .04


def friendly_names(image, scale=1.):
    """Long red name labels ("UPGRADED CYLON OUTPOST") in flight, widest first, as click points.

    Live after a beacon jump the outpost sat ~450 m off, unselected, and DOCK showed only once it
    was: a click on its name selected it; a click on its distance label did not. Red letters joined
    sideways (a word gap) make one label; the quest list, the top bar and the chat tabs are left out."""
    import cv2
    from .spectris_vision import _red
    mask = _red(np.asarray(image.convert("RGB"), dtype=int)).astype(np.uint8)
    height, width = mask.shape
    mask[:, int(.78 * width):] = 0
    mask[:int(.06 * height)] = 0
    mask[int(.92 * height):] = 0
    joined = cv2.dilate(mask, np.ones((1, max(3, int(15 * scale))), np.uint8))
    count, _, stats, _ = cv2.connectedComponentsWithStats(joined, connectivity=4)
    found = [(int(w), int(x + w / 2), int(y + h / 2)) for x, y, w, h, _ in stats[1:]
             if w >= 150 * scale and 8 * scale <= h <= 22 * scale]
    return [(x, y) for _, x, y in sorted(found, reverse=True)]


def name_crop(image, scale=None):
    """The chosen ship's name, grey, resized to HUD factor 1."""
    from PIL import Image
    rgb = crop(image, NAME_BOX, "CENTRE", scale)
    grey = Image.fromarray(rgb.mean(axis=2).astype(np.uint8))
    return np.asarray(grey.resize((NAME_BOX[2] - NAME_BOX[0], NAME_BOX[3] - NAME_BOX[1])), dtype=np.float32)


def hangar_open(image, scale=None):
    """Whether the hangar panel shows: a ship's name atop its description (live: 0.019-0.095 of
    the box over 180 grey open, 0.0 closed). The Hangar button toggles it: click only when shut.
    The Item Shop also lights that box (live 2026-11-29: the ship change took it for the hangar and
    clicked the thumbnails' places on it, one an UPGRADE button), so it must be shut, and the
    hangar's own scrollbar rails must show."""
    from .gear import shop_open
    if image is None or shop_open(image, scale) or float((name_crop(image, scale) > 180).mean()) < .01:
        return False
    return all(red_share(crop(image, rail, "CENTRE", scale)) >= RAIL_RED for rail in RAILS)


def name_score(image, ship, scale=None, names=NAMES):
    """How well the chosen ship's name matches `ship`'s learnt crop (-1..1); None unlearnt."""
    from PIL import Image
    path = Path(names) / f"{ship.lower()}.png"
    if not path.exists():
        return None
    known = np.asarray(Image.open(path).convert("L"), dtype=np.float32)
    seen = name_crop(image, scale)
    if known.shape != seen.shape:
        return None
    a, b = known - known.mean(), seen - seen.mean()
    norm = float(np.sqrt((a * a).sum() * (b * b).sum()))
    return float((a * b).sum() / norm) if norm else 0.


def learn_name(image, ship, scale=None, names=NAMES):
    from PIL import Image
    Path(names).mkdir(parents=True, exist_ok=True)
    Image.fromarray(name_crop(image, scale).astype(np.uint8)).save(Path(names) / f"{ship.lower()}.png")
