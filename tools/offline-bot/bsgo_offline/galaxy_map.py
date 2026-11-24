"""The galaxy map (N): where a beacon jump starts.

The user resets a mined-out field by jumping to the sector's beacon from the galaxy map
(N, or the globe icon beside the radar): every asteroid goes back to unscanned. The map
covers the middle of the screen with its red "Cygnus Nebula: Veil Sector" panel; in flight
that middle is dark space and HUD. Measured: 0.73-0.75 of the middle half's pixels red with
the map open (4K and a 2075 x 1460 window), under 0.1 on 30 flight captures.

A click on the ship's own sector opens its card beside it: "HATIR, Distance 0.0 LY, ...
Jump to: Beacon 0 Tylium" (live 2026-11-17, 2560 x 1440): the jump to the own sector's beacon is
free. Its one row sits 204 x 151 HUD units right of and below the click; the 4K Spectris card's
first row ("Sector", over "Beacon") sat at 203 x 150, so rows follow the HUD factor.
"""
import numpy as np

MAP_RED = .4
# Where each sector sits on the map, from the screen's centre, in HUD units (pixels / the HUD
# factor): the map is drawn centred and scales with the HUD. Hatir measured on a 4K map (HUD 1.2975,
# (1755, 596)) and a 2560 x 1440 one (HUD 0.8678, (1170, 397)): (-127, -372) on both.
SECTORS = {"HATIR": (-127., -372.),
           # Off a 2560 x 1440 map screenshot (2026-11-24), each measured from Hatir's circle there.
           "51 BONAMIST": (303., 128.), "MUNINN": (159., -173.), "NASTROND": (177., 173.),
           "SPECTRIS": (752., 218.), "227 GEMINO": (394., -281.)}


# The card's light body and its first row, from the sector's point, in HUD units.
CARD_BODY = (60, 100, 330, 120)
FIRST_ROW = (204, 151)
CARD_GREEN = 150  # the body's mean green: 184 live on the card, 98 on the bare map there


def card_shown(image, point, scale):
    """Whether the sector card shows beside `point` (the click that opened it)."""
    if image is None or point is None or not scale:
        return False
    left, top, right, bottom = (round(point[i % 2] + value * scale) for i, value in enumerate(CARD_BODY))
    box = np.asarray(image.convert("RGB").crop((left, top, right, bottom)), dtype=np.int16)
    return box.size > 0 and float(box[..., 1].mean()) >= CARD_GREEN


def beacon_point(point, scale):
    """Where the own sector card's Beacon row is (its only row)."""
    return round(point[0] + FIRST_ROW[0] * scale), round(point[1] + FIRST_ROW[1] * scale)


def sector_point(size, scale, sector):
    """Where `sector`'s circle is on the open map, or None for a sector not measured yet."""
    offset = SECTORS.get((sector or "").strip().upper())
    if offset is None or not scale:
        return None
    return round(size[0] / 2 + offset[0] * scale), round(size[1] / 2 + offset[1] * scale)


def red_share(image):
    """The share of the middle half of `image` that is the map's red."""
    width, height = image.size
    rgb = np.asarray(image.convert("RGB").crop((width // 4, height // 4, 3 * width // 4, 3 * height // 4)),
                     dtype=np.int16)
    red = (rgb[..., 0] > 150) & (rgb[..., 0] > rgb[..., 1] + 50) & (rgb[..., 0] > rgb[..., 2] + 50)
    return float(red.mean())


def map_shown(image):
    return image is not None and red_share(image) >= MAP_RED
