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
# Where each sector's circle sits on the map: (x, y) from the map's red area's top left corner, in
# units of that area's height (map_area). The panel is not always drawn in the same place (live:
# Hatir at (1170, 397) on 2026-11-17 and at (1152, 348) on 2026-11-24, both 2560 x 1440), and the
# area's right edge reads 2019 or 2071 as the legend's shading falls; its left, top and height hold.
# Every named sector off the 2026-11-24 map (red area (485, 128), height 1107); the X-marked ones
# are left out.
SECTORS = {"101 CRUCIS": (1.3207, 0.7561),
           "103 HELEB": (1.1436, 0.8871),
           "169 ARETIS": (0.9792, 0.3975),
           "21 TICHE": (1.1653, 0.5583),
           "227 GEMINO": (1.0126, 0.2674),
           "242 APOLLID": (1.2475, 0.8844),
           "276 EXRUN": (1.1247, 0.3875),
           "32 SERPENTOS": (1.0009, 0.5122),
           "47 TARTALON": (1.2900, 0.5456),
           "51 BONAMIST": (0.9404, 0.5917),
           "68 LEPPORIS": (1.0470, 0.6432),
           "69 OTAAN": (1.0090, 0.8681),
           "74 IMSIDA": (1.0831, 0.7859),
           "82 TENLAND": (0.8799, 0.4625),
           "84 CERBERO": (0.9413, 0.7425),
           "ABALON": (0.4941, 0.4237),
           "ALPHA CETI": (0.2132, 0.9250),
           "ANACHRON": (1.1599, 0.6775),
           "BETA ANTINI": (0.3532, 0.8970),
           "BETA PLEIADIS": (0.3107, 0.3550),
           "CALIBAAN": (0.7272, 0.2584),
           "CANARIS": (1.3261, 0.8437),
           "DELTA AURICAN": (0.5167, 0.2963),
           "DELTA CANOPIS": (0.1084, 0.5429),
           "EPSILON IORDIANI": (0.2195, 0.5845),
           "EPSILON KRAU": (0.2656, 0.8022),
           "FENRIS": (1.2078, 0.7940),
           "GAMMA GURUN": (0.3821, 0.4444),
           "HATIR": (0.6025, 0.1987),
           "HUGINN": (0.6025, 0.6323),
           "KRYPHON": (0.3921, 0.5411),
           "MARSAMXETT": (0.3460, 0.6504),
           "MUNINN": (0.8266, 0.3577),
           "MUSPELL": (0.3930, 0.2457),
           "NASTROND": (0.8401, 0.6269),
           "NILFHEL": (1.1337, 0.2602),
           "OMICRON DECIMUS": (0.5818, 0.7913),
           "OMICRON PERCEI": (0.0831, 0.6893),
           "RAASTABAN": (0.7290, 0.7579),
           "RAYET": (0.1256, 0.8916),
           "SPECTRIS": (1.2936, 0.6621),
           "TANNHAUSER": (0.7317, 0.8537),
           "TAU ALTAAR": (0.5050, 0.7091),
           "TAU CARINAI": (0.2186, 0.6938),
           "TAU NEHMET": (0.1256, 0.8031),
           "VIDOFNIR": (0.8663, 0.2222),
           "WEGELIN": (0.3930, 0.7841)}
# Map distance to light years: Bonamist -> Hatir 15.6 LY, -> Muninn 7.9, -> Nastrond 3.2 (their
# cards) all give 30.1-30.4 LY per unit.
LY_PER_UNIT = 30.2


def sector_named(text):
    """The SECTORS name for `text`: exact, or the one sector whose name contains it ("bonamist" ->
    "51 BONAMIST"); None when none or several match."""
    text = (text or "").strip().upper()
    if text in SECTORS:
        return text
    found = [name for name in SECTORS if text and text in name]
    return found[0] if len(found) == 1 else None


def distance_ly(a, b):
    (ax, ay), (bx, by) = SECTORS[a], SECTORS[b]
    return LY_PER_UNIT * ((ax - bx) ** 2 + (ay - by) ** 2) ** .5


# Where the card's left border can be, from the sector's point, in HUD units: x from, x to, y from, y to.
CARD_EDGE = (20, 50, 25, 125)
CARD_BORDER = 220   # the border line's grey: 238-248 live, over the map's red, the nebula or black
CARD_STEP = 40      # the card's body is this much lighter than what is left of it: 50-88 live


def card_shown(image, point, scale):
    """Whether the sector card shows beside `point` (the click that opened it): its left border, a
    bright 1-px line ~34 HUD units right of the click, with the card's translucent body lighter
    than what is beside it. Live 2026-11-30 the cards of Spectris and 101 Crucis hung past the
    map panel over black: their body read green 136-139, under the old light-body test's 150, so
    travel took them for no card and dropped their jump rows (Tartalon "out of range" at 3.8 LY)."""
    if image is None or point is None or not scale:
        return False
    x0, x1, y0, y1 = (round(point[i // 2] + value * scale) for i, value in enumerate(CARD_EDGE))
    grey = np.asarray(image.convert("L").crop((x0 - 4, y0, x1 + 4, y1)), dtype=np.int16)
    if grey.shape[0] < 10 or grey.shape[1] < 9:
        return False
    column = np.median(grey, axis=0)
    return any(column[x] >= CARD_BORDER and column[x + 3] >= column[x - 3] + CARD_STEP
               for x in range(4, len(column) - 4))


ROW_BAND = (60, 60, 330, 300)  # where the card's jump rows can be, from the click, in HUD units
ROW_CONTRAST = 25              # a row button is this much darker than the card within ~20 px around it
CARD_LIGHT = 120               # ... and that card is at least this light (not the map's red under it)


def jump_rows(image, point, scale):
    """The card's jump-row buttons, top down ([Sector, Beacon] for another sector in range,
    [Beacon] for the own sector, [] out of range): bands darker than the card right above and
    below them, found, not placed. Live, Bonamist's card (an outpost sector, with progress and
    carrier lines) put its Beacon row 21 px lower than Hatir's, and Otaan's, low on the panel over
    its dark frame, read body 141 / buttons 98 where Bonamist's read 187 / 130."""
    if image is None or point is None or not scale:
        return []
    left, top, right, bottom = (round(point[i % 2] + value * scale) for i, value in enumerate(ROW_BAND))
    grey = np.asarray(image.convert("L").crop((left, top, right, bottom)), dtype=np.int16)
    if grey.size == 0:
        return []
    median = np.median(grey, axis=1)
    reach = max(4, round(20 * scale))
    rows = np.zeros(len(median), bool)
    for row in range(len(median)):
        above, below = median[max(0, row - reach):row], median[row + 1:row + 1 + reach]
        if len(above) and len(below):
            # Darker than the card on both sides (the map's red under a card is darker still). Live,
            # against the lighter side only, out-of-range cards' text lines read as rows; this way
            # a Sector row is sometimes missed (Otaan's, Aretis's), and a hop then pays the Beacon.
            card = min(above.max(), below.max())
            rows[row] = card >= CARD_LIGHT and median[row] <= card - ROW_CONTRAST
    edges = np.flatnonzero(np.diff(np.r_[False, rows, False]))
    return [(round((left + right) / 2), round(top + (start + end) / 2))
            for start, end in zip(edges[::2], edges[1::2]) if end - start >= 10 * scale]


def beacon_point(image, point, scale):
    """Where the card's Beacon row is (its lowest jump row), or None."""
    rows = jump_rows(image, point, scale)
    return rows[-1] if rows else None


def known_sector(text):
    """The galaxy map's name for a sector the top bar read, misread or not ("H?IR" -> "HATIR",
    "NUNINN" -> "MUNINN"); None when too little was read to tell ("H???? ??") or when two sectors
    are as close. Live, 1 in 3 of Hatir's mining runs filed under a misread name."""
    import difflib
    from .galaxy_map import SECTORS
    text = (text or "").strip().upper()
    if text in SECTORS:
        return text
    letters = text.replace("?", "")
    scores = sorted(((difflib.SequenceMatcher(None, letters, name).ratio(), name) for name in SECTORS), reverse=True)
    if letters and scores[0][0] >= .6 and scores[0][0] - scores[1][0] >= .1:
        return scores[0][1]
    return None


def same_sector(read, name):
    """Whether a top-bar read is sector `name`: "?" stands for one letter not learnt yet, or two
    that touch (live at 1440 Hatir read "H?IR": its A and T made one glyph)."""
    import re
    read, name = (read or "").strip().upper(), (name or "").strip().upper()
    pattern = "".join(".{1,2}" if char == "?" else re.escape(char) for char in read)
    return bool(read) and re.fullmatch(pattern, name) is not None


def reads_as(read, name, other):
    """Whether a top-bar read is nearer sector `name` than `other` (letter by letter, "?" counting
    half). Live, Tenland misread "B2 TEN?ANO" while the jump to Exrun charged: no longer exactly
    "82 TENLAND", but far nearer it than "276 EXRUN"."""
    from difflib import SequenceMatcher
    read = (read or "").strip().upper()
    if not read:
        return False
    def near(target):
        return SequenceMatcher(None, read, (target or "").strip().upper()).ratio()
    return same_sector(read, name) or near(name) > near(other)


def hops_toward(here, target):
    """Sectors to try as the next hop when `target` is out of range: every sector nearer the target
    than `here` is, nearest the target first (the most progress). The ship's range is not assumed:
    ships differ (live 2026-11-30 the Jormung's circle was ~10 LY, not 12), so travel learns it
    from the cards it opens and skips sectors past a card that had no jump rows."""
    goal = distance_ly(here, target) if here in SECTORS else float("inf")
    return sorted((name for name in SECTORS if name not in (here, target) and distance_ly(name, target) < goal),
                  key=lambda name: distance_ly(name, target))


def colonial(image, sector):
    """Whether `sector`'s circle shows a Colonial (blue) outpost on the open map: hostile ground to
    jump into, so such hops are tried last. Live ring colours: Cylon (109, 23, 31), Colonial Huginn
    (79, 52, 83); half-taken circles and cards over the ring read neither."""
    point = sector_point(image, sector)
    if point is None:
        return False
    rgb = np.asarray(image.convert("RGB"), dtype=np.int16)
    y, x = np.mgrid[-38:39, -38:39]
    ring = (np.hypot(x, y) >= 22) & (np.hypot(x, y) <= 38)
    patch = rgb[point[1] - 38:point[1] + 39, point[0] - 38:point[0] + 39]
    if patch.shape[:2] != ring.shape:
        return False
    r, g, b = patch[ring].mean(axis=0)
    return r < 150 and b >= .8 * r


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
    """Where `sector`'s circle is on the open map, or None (no map, or a sector not measured yet).
    `sector` may be a top-bar read with "?" letters: live, Auto-mine read Hatir as "H??R", found no
    circle for it, skipped its reset jump and ended the run as field_dry. A read with a wrong letter
    goes to the nearest known sector (known_sector)."""
    name = (sector or "").strip().upper()
    if name not in SECTORS:
        found = [known for known in SECTORS if same_sector(name, known)]
        # Live 2026-11-29: Gemino read "??7 SEMINO" (G as S), no "?" for it, and the dock failed.
        name = found[0] if len(found) == 1 else known_sector(name)
    place = SECTORS.get(name)
    area = map_area(image) if place is not None else None
    if area is None:
        return None
    left, top, right, bottom = area
    return round(left + place[0] * (bottom - top)), round(top + place[1] * (bottom - top))


def red_share(image):
    """The share of the middle half of `image` that is the map's red."""
    width, height = image.size
    return float(red(image.crop((width // 4, height // 4, 3 * width // 4, 3 * height // 4))).mean())


def map_shown(image):
    return image is not None and red_share(image) >= MAP_RED
