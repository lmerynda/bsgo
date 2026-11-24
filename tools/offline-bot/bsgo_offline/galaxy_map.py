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
# Where each sector's circle sits on the map, as fractions of the map's red area (map_area): the
# map panel is not always drawn in the same place (live: Hatir at (1170, 397) on 2026-11-17 and at
# (1154, 346) on 2026-11-24, both 2560 x 1440), so places follow the panel, not the screen.
# Measured on the 2026-11-24 map, red area (485, 128)-(2019, 1235).
SECTORS = {"HATIR": (.4361, .1969), "51 BONAMIST": (.6786, .5926), "MUNINN": (.5965, .3577),
           "NASTROND": (.6082, .6251), "SPECTRIS": (.9329, .6612), "227 GEMINO": (.7307, .2674)}


# The card's light body, from the sector's point, in HUD units.
CARD_BODY = (60, 100, 330, 120)
CARD_GREEN = 150  # the body's mean green: 184 live on the card, 98 on the bare map there


def card_shown(image, point, scale):
    """Whether the sector card shows beside `point` (the click that opened it)."""
    if image is None or point is None or not scale:
        return False
    left, top, right, bottom = (round(point[i % 2] + value * scale) for i, value in enumerate(CARD_BODY))
    box = np.asarray(image.convert("RGB").crop((left, top, right, bottom)), dtype=np.int16)
    return box.size > 0 and float(box[..., 1].mean()) >= CARD_GREEN


ROW_BAND = (60, 60, 330, 300)  # where the card's jump rows can be, from the click, in HUD units
ROW_GREY = (95, 165)           # a row button's median grey across the band: ~130 live
CARD_LIGHT = 175               # the card around it: 187-205 live


def jump_rows(image, point, scale):
    """The card's jump-row buttons, top down ([Sector, Beacon] for another sector in range,
    [Beacon] for the own sector, [] out of range): mid-grey bands on the light card, found, not
    placed. Live, Bonamist's card (an outpost sector, with progress and carrier lines) put its
    Beacon row 21 px lower than Hatir's."""
    if image is None or point is None or not scale:
        return []
    left, top, right, bottom = (round(point[i % 2] + value * scale) for i, value in enumerate(ROW_BAND))
    grey = np.asarray(image.convert("L").crop((left, top, right, bottom)), dtype=np.int16)
    if grey.size == 0:
        return []
    median = np.median(grey, axis=1)
    rows = (median >= ROW_GREY[0]) & (median <= ROW_GREY[1])
    edges = np.flatnonzero(np.diff(np.r_[False, rows, False]))
    edge = max(2, round(4 * scale))
    def light(row):
        return 0 <= row < len(median) and median[row] >= CARD_LIGHT
    # A button sits inside the card: light card right above and below it (the map's red under the
    # card reads as mid-grey too, live under Hatir's).
    return [(round((left + right) / 2), round(top + (start + end) / 2))
            for start, end in zip(edges[::2], edges[1::2])
            if end - start >= 10 * scale and light(start - edge) and light(end - 1 + edge)]


def beacon_point(image, point, scale):
    """Where the card's Beacon row is (its lowest jump row), or None."""
    rows = jump_rows(image, point, scale)
    return rows[-1] if rows else None


def same_sector(read, name):
    """Whether a top-bar read is sector `name`: "?" stands for one letter not learnt yet, or two
    that touch (live at 1440 Hatir read "H?IR": its A and T made one glyph)."""
    import re
    read, name = (read or "").strip().upper(), (name or "").strip().upper()
    pattern = "".join(".{1,2}" if char == "?" else re.escape(char) for char in read)
    return bool(read) and re.fullmatch(pattern, name) is not None


def nearest_hops(here, target):
    """Measured sectors to try as a hop when `target` is out of range, nearest the target first
    (map distance), never `here` or `target`."""
    goal = SECTORS[target]
    return sorted((name for name in SECTORS if name not in (here, target)),
                  key=lambda name: (SECTORS[name][0] - goal[0]) ** 2 + (SECTORS[name][1] - goal[1]) ** 2)


def red(image):
    rgb = np.asarray(image.convert("RGB"), dtype=np.int16)
    return (rgb[..., 0] > 150) & (rgb[..., 0] > rgb[..., 1] + 50) & (rgb[..., 0] > rgb[..., 2] + 50)


def map_area(image):
    """The map's red area (left, top, right, bottom): the rows red across the middle columns and
    the columns red across the middle rows. None without a map."""
    if image is None:
        return None
    mask = red(image)
    height, width = mask.shape
    rows = np.flatnonzero(mask[:, width * 3 // 8:width * 5 // 8].mean(1) > .5)
    columns = np.flatnonzero(mask[height * 3 // 8:height * 5 // 8].mean(0) > .5)
    if not len(rows) or not len(columns):
        return None
    return int(columns[0]), int(rows[0]), int(columns[-1]), int(rows[-1])


def sector_point(image, sector):
    """Where `sector`'s circle is on the open map, or None (no map, or a sector not measured yet)."""
    place = SECTORS.get((sector or "").strip().upper())
    area = map_area(image) if place is not None else None
    if area is None:
        return None
    left, top, right, bottom = area
    return round(left + place[0] * (right - left)), round(top + place[1] * (bottom - top))


def red_share(image):
    """The share of the middle half of `image` that is the map's red."""
    width, height = image.size
    return float(red(image.crop((width // 4, height // 4, 3 * width // 4, 3 * height // 4))).mean())


def map_shown(image):
    return image is not None and red_share(image) >= MAP_RED
