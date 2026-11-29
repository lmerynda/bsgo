"""Bounded brown-rock candidates in the native flight view, verified by HUD later.

Candidates are click proposals, not asteroid identities or unscanned claims.
Exclude native HUD, chat, sidebar, own ship and large gray planetoids. Never
authorize Z until a later selected-asteroid HUD and world marker agree.

Larger 16:9 frames (full-screen 4K) are resampled to 2560 x 1440 first: the 3D
view scales with the resolution, so rocks keep their native sizes, while the HUD
is drawn smaller than native there and stays inside the native exclusions.
"""
from concurrent.futures import ThreadPoolExecutor
import hashlib

import cv2
import numpy as np
from PIL import Image, ImageFilter


def _components(mask):
    """8-connected blobs as [left, top, right, bottom, pixels], in order of their first
    pixel (top row first). OpenCV labels them: the row spans in Python it replaces
    took a tenth of a second a 4K frame."""
    count, labels, stats, _ = cv2.connectedComponentsWithStats(np.asarray(mask, dtype=np.uint8), connectivity=8)
    first = sorted(range(1, count), key=lambda label: (stats[label, cv2.CC_STAT_TOP], int(np.argmax(
        labels[stats[label, cv2.CC_STAT_TOP]] == label))))
    return [[int(left), int(top), int(left + width), int(top + height), int(area)]
            for left, top, width, height, area in stats[first]]


def native_view(image):
    """(2560 x 1440 view, factor back to image pixels), or (None, None)."""
    if image.size == (2560, 1440):
        return image, 1.
    if image.width < 2560 or image.width * 9 != image.height * 16:
        return None, None
    return image.resize((2560, 1440), Image.BILINEAR), image.width / 2560


def _lit_speck(view, row, pad=8):
    """Small, bright and brighter than around it in the native view: lit debris no click
    selects. Live in Hatir, the clicks after which nothing changed were on proposals 16 px
    tall at brightness 47 (median), the asteroids' 40 px at 15. A small rock before a bright
    planet is bright too, but not brighter than the planet around it."""
    left, top, right, bottom = row["box"]
    if bottom - top >= 24:
        return False
    luma = np.asarray(view.convert("L").crop((left - pad, top - pad, right + pad, bottom + pad)), dtype=np.float32)
    inner = luma[pad:-pad, pad:-pad]
    if inner.size == 0:
        return False
    ring = (luma.sum() - inner.sum()) / max(1, luma.size - inner.size)
    return bool(float(inner.mean()) > 25 and float(inner.mean()) > ring + 10)


def visible_rock_candidates(image):
    full = image
    image, factor = native_view(image)
    if image is None:
        return []
    rows = [row for row in _native_candidates(image) if not _lit_speck(image, row)]
    if factor != 1.:
        rows = [{**row, "x": round(row["x"] * factor), "y": round(row["y"] * factor),
                 "box": [round(value * factor) for value in row["box"]]} for row in rows]
    rgb = np.asarray(full.convert("RGB"), dtype=np.int16)
    marked = _marker_text(rgb)
    unit = full.width / 2560
    return [row for row in rows if not _star(rgb, row) and not _near_marker(marked, row, unit)]


def _marker_text(rgb):
    """Pixels of the game's coloured marker text: red (friendly), blue and yellow (hostile)."""
    r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    return (((r > 170) & (g < 110) & (b < 110)) | ((b > 170) & (r < 140) & (b > r + 50))
            | ((r > 140) & (g > 110) & (b < 80) & (g > .68 * r)))


def _near_marker(marked, row, unit):
    """A proposal by a ship's marker label: ships carry markers, unselected rocks do not.
    Live, nine clicks that selected nothing were so placed, and no rock that verified."""
    x, y, reach = row["x"], row["y"], round(107 * unit)
    window = marked[max(0, y - reach // 2):y + reach, max(0, x - reach):x + reach]
    return int(window.sum()) > 40 * unit * unit


def _star(rgb, row):
    """A small, bright, blue-white glow: a star, not a rock. Live, a third of the clicks
    that selected nothing were on such glows; none of the rocks that verified looked so."""
    x0, y0, x1, y1 = row["box"]
    patch = rgb[y0:y1, x0:x1].reshape(-1, 3)
    if not len(patch) or row["area"] >= 600:  # native px: rocks this big are never stars
        return False
    return int(patch.max()) >= 230 and float(patch[:, 2].mean() - patch[:, 0].mean()) > 10


_SPLIT = ThreadPoolExecutor(1, thread_name_prefix="contrast")


def _native_candidates(image):
    # The two searches run side by side (contrast .39 s, brown .14 s a 4K frame live).
    contrast = _SPLIT.submit(_contrast_candidates, image)
    brown = _brown_candidates(image)
    # Grey rocks (Vidofnir) fail the brown mask: add contrast proposals that are
    # not already covered by a brown one.
    def covered(row):
        x, y = row["x"], row["y"]
        return any(box[0] - 10 <= x <= box[2] + 10 and box[1] - 10 <= y <= box[3] + 10
                   for box in (other["box"] for other in brown))
    rows = brown + [row for row in contrast.result() if not covered(row)]
    return sorted(rows, key=lambda row: -row["area"])[:64]


def _close(mask):
    """5x5 closing (dilate, then erode) as box-blur thresholds: the same pixels as
    MaxFilter(5) then MinFilter(5), about ten times faster at 2560 x 1440."""
    grown = np.asarray(Image.fromarray(mask.astype(np.uint8) * 255).filter(ImageFilter.BoxBlur(2))) > 5
    return np.asarray(Image.fromarray(grown.astype(np.uint8) * 255).filter(ImageFilter.BoxBlur(2))) >= 250


def _hud_free(mask):
    """Clear the HUD in the native view: top bar and cards, chat, radar block,
    bottom bar, the right column (quests, weapons) and the own ship. Below y 925
    was all cleared before, though rocks fill the space between chat and radar."""
    mask[:200] = False
    mask[1360:] = False
    mask[800:, :690] = False
    mask[1020:, 1000:1560] = False
    mask[:, 2010:] = False
    mask[625:925, 1080:1460] = False
    return mask


def _contrast_candidates(image, *, delta=12, radius=24):
    """Neutral rocks set apart from their surroundings by brightness, either way.

    Live 4K Vidofnir: grey rocks lit on dark space, dark ones in front of a bright
    planet or a pale nebula; both differ by 12+ from a 49 px box average, while
    smooth nebula and planet surfaces do not.
    """
    rgb = np.asarray(image.convert("RGB"), dtype=np.int16)
    gray = image.convert("L")
    luma = np.asarray(gray, dtype=np.int16)
    around = np.asarray(gray.filter(ImageFilter.BoxBlur(radius)), dtype=np.int16)
    chroma = rgb.max(axis=2) - rgb.min(axis=2)
    mask = _hud_free((np.abs(luma - around) >= delta) & (chroma <= 45) & (luma <= 230))
    # Darker than the surroundings only: live in Spectris, dark rocks before a
    # bright streaky nebula merged with its streaks in the two-sided mask.
    darker = _hud_free((luma <= around - 20) & (chroma <= 45))
    rows, columns = np.gradient(luma.astype(np.float32))
    gradient = np.hypot(rows, columns)
    body = _textured_body(luma)
    candidates = []
    def covered(x, y):
        return any(b[0] - 10 <= x <= b[2] + 10 and b[1] - 10 <= y <= b[3] + 10
                   for b in (row["box"] for row in candidates))
    for dark, (left, top, right, bottom, area) in [(False, c) for c in _components(_close(mask))] +             [(True, c) for c in _components(_close(darker))]:
        width, height = right-left, bottom-top
        # As the brown path: planetoids are bigger than 105 px (live, the largest
        # proposal was one, clicked first; selecting it swung the view).
        if not (8 <= width <= 105 and 8 <= height <= 105 and area >= 40
                and area / (width * height) >= .3 and max(width, height) <= 3.5 * min(width, height)):
            continue
        inside = luma[top:bottom, left:right]
        if float(inside.std()) < 6:
            continue
        # Rocks have shadowed pixels; planet clouds do not (live: the darkest
        # tenth of rocks 12-35, of cloud patches 45-69). Small rocks in front of
        # a bright planet show the planet in their box (darkest tenth 44-71) but
        # have a shadowed and a lit side: darkest twentieth 25+ below the box
        # average, brightest twentieth 8+ above; clouds are 4 above at most.
        level = float(np.median(around[top:bottom, left:right]))
        drop = level - np.percentile(inside, 5)
        if dark:
            # A rock's outline is crisp, a wisp's or a cloud's soft: the strongest
            # edges (90th percentile gradient around it) per unit of darkness were
            # 0.29-0.40 for rocks, 0.12-0.21 for nebula wisps and planet clouds.
            edge = float(np.percentile(gradient[max(0, top-4):bottom+4, max(0, left-4):right+4], 90))
            if drop < 25 or not .25 <= edge / drop <= .6 or covered((left+right) // 2, (top+bottom) // 2):
                continue
        else:
            lit_and_shadowed = (max(width, height) <= 40 and drop >= 25
                                and np.percentile(inside, 95) - level >= 8)
            large = width >= 14 and height >= 12 and area >= 110  # smaller dots: mostly stars
            if not (lit_and_shadowed or large and np.percentile(inside, 10) <= 40):
                continue
        # Crater spots on a planetoid sit inside a large bright textured body
        # (live: 37-48% of the 8 px blocks within 64 px; rocks at most 35%).
        cx, cy = (left+right) // 16, (top+bottom) // 16
        if float(body[max(0, cy-8):cy+9, max(0, cx-8):cx+9].mean()) > .36:
            continue
        # Names, markers, quest and sector text are saturated ink of any colour.
        near = rgb[max(0, top-10):bottom+10, max(0, left-10):right+10]
        if np.count_nonzero(near.max(axis=2) - near.min(axis=2) > 90) > 15:
            continue
        ys, xs = np.where((darker if dark else mask)[top:bottom, left:right])
        index = np.argmin((xs-width/2)**2 + (ys-height/2)**2)
        x, y = left+int(xs[index]), top+int(ys[index])
        signature = hashlib.sha256(image.crop((left, top, right, bottom)).resize((12, 12)).tobytes()).hexdigest()[:16]
        candidates.append({"x": x, "y": y, "box": [left, top, right, bottom],
                           "signature": signature, "area": area})
    return candidates


def _textured_body(luma, block=8):
    """Per 8 x 8 block: bright and textured, as a planetoid's surface is."""
    h, w = luma.shape[0] // block, luma.shape[1] // block
    blocks = luma[:h*block, :w*block].reshape(h, block, w, block).astype(np.float32)
    return (blocks.mean(axis=(1, 3)) > 30) & (blocks.std(axis=(1, 3)) > 8)


def _brown_candidates(image):
    rgb = np.asarray(image.convert("RGB"), dtype=np.int16)
    red, green, blue = rgb[:, :, 0], rgb[:, :, 1], rgb[:, :, 2]
    luma = np.asarray(image.convert("L"))
    mask = ((red > 25) & (red < 180) & (red > green * 1.04) & (red < green * 1.6)
            & (green > blue * 1.05) & (green < blue * 1.9))
    _hud_free(mask)
    # Close small texture gaps; proposals still require substantial source ink.
    closed = _close(mask)
    candidates = []
    for left, top, right, bottom, area in _components(closed):
        width, height = right-left, bottom-top
        if not (12 <= width <= 105 and 10 <= height <= 105 and area >= 90
                and area / (width * height) >= .35):
            continue
        if np.count_nonzero(mask[top:bottom, left:right]) < 60:
            continue
        patch = rgb[top:bottom, left:right]
        if float(patch.max(axis=2).std()) < 7:
            continue
        # Rocks stand out from dark space; Hatir's brown nebula and planetoid
        # surfaces do not (live 4K: rocks 26-44 inside a 5-14 ring, nebula
        # patches within 3 of their ring).
        pad = 6
        outer = luma[max(0, top-pad):bottom+pad, max(0, left-pad):right+pad].astype(float)
        outer[top-max(0, top-pad):bottom-max(0, top-pad), left-max(0, left-pad):right-max(0, left-pad)] = np.nan
        ring, inner = float(np.nanmedian(outer)), float(np.median(luma[top:bottom, left:right]))
        if ring > 20 or inner < ring + 8:
            continue
        # Player names, ship markers and their distances are saturated red ink.
        near = rgb[max(0, top-10):bottom+10, max(0, left-10):right+10]
        if np.count_nonzero((near[..., 0] > 120) & (near[..., 0] > 2 * near[..., 1] + 20)) > 15:
            continue
        # Click a source-mask pixel near the center, not a closed-background gap.
        ys, xs = np.where(mask[top:bottom, left:right])
        index = np.argmin((xs-width/2)**2 + (ys-height/2)**2)
        x, y = left+int(xs[index]), top+int(ys[index])
        signature = hashlib.sha256(image.crop((left, top, right, bottom)).resize((12, 12)).tobytes()).hexdigest()[:16]
        candidates.append({"x": x, "y": y, "box": [left, top, right, bottom],
                           "signature": signature, "area": area})
    return sorted(candidates, key=lambda row: -row["area"])[:64]


# Scanned-rock colours on frames resampled from 4K (selected_scan_vision's live
# bands), as PIL HSV bytes: hue range, minimum saturation, minimum value. Lit by a
# bright nebula the tints wash out: live, a gold Tylium rock read hue 32 at saturation
# 130 and a purple Titanium rock hue 196 at 109, and neither was found. In a dark patch
# of Hatir, Water rocks read hue 141-148 at value 28-57: the band reaches down to those.
SCANNED_BANDS = {"Tylium": ((11, 36), 120, 115), "Water": ((138, 162), 150, 25),
                 "Titanium": ((190, 222), 100, 77)}


def scanned_rocks(image, resources=None, *, minimum_area=60):
    """Scanned rocks of the given resources in the flight view, largest first.

    Rows are {"x", "y", "box", "area", "resource"} in image pixels; area is in
    native px. A colour blob is a rock to click, not proof of its resource:
    selecting it and reading the marker confirms that.
    """
    view, factor = native_view(image)
    if view is None:
        return []
    hsv = np.asarray(view.convert("HSV"), dtype=np.int16)
    hue, saturation, value = hsv[..., 0], hsv[..., 1], hsv[..., 2]
    rows = []
    for resource, ((low, high), min_s, min_v) in SCANNED_BANDS.items():
        if resources is not None and resource not in resources:
            continue
        mask = (hue >= low) & (hue <= high) & (saturation >= min_s) & (value >= min_v)
        _hud_free(mask)
        closed = Image.fromarray(mask.astype(np.uint8) * 255).filter(ImageFilter.MaxFilter(3)).filter(ImageFilter.MinFilter(3))
        for left, top, right, bottom, area in _components(np.asarray(closed) > 0):
            if area < minimum_area or right - left > 160 or bottom - top > 160:
                continue
            ys, xs = np.where(mask[top:bottom, left:right])
            if len(xs) < minimum_area // 2:
                continue
            index = np.argmin((xs-xs.mean())**2 + (ys-ys.mean())**2)
            x, y = left + int(xs[index]), top + int(ys[index])
            rows.append({"x": round(x * factor), "y": round(y * factor), "area": int(area), "resource": resource,
                         "box": [round(v * factor) for v in (left, top, right, bottom)]})
    return sorted(rows, key=lambda row: -row["area"])


def _clear_point(image, rows):
    """`clear(x, y)`: dark empty space, off every proposal's box (a click there
    steers the ship; a click on a rock would select it)."""
    unit = image.width / 2560
    luma = np.asarray(image.convert("L"))
    pad, half = round(30 * unit), round(6 * unit)
    def clear(x, y):
        if not (half <= x < image.width-half and half <= y < image.height-half):
            return False
        if any(box[0]-pad <= x <= box[2]+pad and box[1]-pad <= y <= box[3]+pad
               for box in (row["box"] for row in rows)):
            return False
        patch = luma[y-half:y+half, x-half:x+half]
        # Dark, or an even patch of sky: live, open space before a bright nebula read 40-90
        # (never "dark") with a spread under 5, and every turn failed for want of dark space.
        return float(patch.mean()) < 25 or float(patch.std()) < 5
    return clear


def dense_heading(image, *, radius=350, minimum=3, choose=None, straight=False):
    """An empty-space point inside the densest cluster of proposed rocks, or None.

    Scanned rocks are coloured and never proposed, so the proposals are the
    unscanned (or out-of-range) ones. A left click on empty space steers the
    ship toward it, so the point keeps clear of every proposal's box and sits on
    dark pixels; a click on a rock would select it instead. Returns
    {"x", "y", "rocks"} in image pixels; radius is native px. With `choose`
    (such as `random.choice`) any cluster of at least `minimum` rocks may be
    taken instead of the densest: rocks are everywhere, so any field will do. With `straight` the
    cluster needing the smallest turn is taken (along the belt).
    """
    rows = visible_rock_candidates(image)
    if len(rows) < minimum:
        return None
    unit = image.width / 2560
    reach = (radius * unit) ** 2
    def members(row):
        return [other for other in rows if (other["x"]-row["x"])**2 + (other["y"]-row["y"])**2 <= reach]
    clusters = [cluster for cluster in (members(row) for row in rows) if len(cluster) >= minimum]
    if not clusters:
        return None
    if choose:
        distinct = {tuple(sorted((row["x"], row["y"]) for row in cluster)): cluster for cluster in clusters}
        cluster = choose([distinct[key] for key in sorted(distinct)])
    elif straight:
        # Along the belt: the cluster nearest the middle of the view, the smallest turn, so the ship
        # keeps on in one direction. The user, 2026-11-29: from the beacon "we can easily scan 150
        # asteroids there by moving with the belt, not towards the center of the map" (turning to
        # the densest cluster each time, the Hel drifted off and was destroyed).
        middle = (image.width / 2, image.height / 2)
        def turn(cluster):
            cx = sum(row["x"] for row in cluster) / len(cluster)
            cy = sum(row["y"] for row in cluster) / len(cluster)
            return (cx - middle[0]) ** 2 + (cy - middle[1]) ** 2
        cluster = min(clusters, key=turn)
    else:
        cluster = max(clusters, key=len)
    cx = sum(row["x"] for row in cluster) / len(cluster)
    cy = sum(row["y"] for row in cluster) / len(cluster)
    clear = _clear_point(image, rows)
    # Nearest clear point to the centroid, searched on rings of growing radius.
    for ring in range(0, round(200 * unit), max(1, round(10 * unit))):
        for step in range(max(1, ring // 4)):
            angle = 2 * np.pi * step / max(1, ring // 4)
            x, y = round(cx + ring * np.cos(angle)), round(cy + ring * np.sin(angle))
            if clear(x, y):
                return {"x": x, "y": y, "rocks": len(cluster)}
    return None


def turn_point(image):
    """Empty space (dark or even) near the right edge of the view, else the left,
    clear of the HUD (native x 2010 on is the target card) and of every rock: a
    click there turns the stopped ship that way. {"x", "y"} in image pixels, or None."""
    clear = _clear_point(image, visible_rock_candidates(image))
    unit = image.width / 2560
    # The right edge first, then the left (live: the outpost filled the right edge).
    for columns in (range(1950, 1690, -40), range(610, 870, 40)):
        for nx in columns:
            for ny in (560, 480, 640, 400, 720, 320, 800):
                x, y = round(nx * unit), round(ny * unit)
                if clear(x, y):
                    return {"x": x, "y": y}
    return None


def pitch_point(image, up=True):
    """Empty space near the top of the view (`up`), else near the bottom, clear of the
    HUD and of every rock: a right-click there pitches the ship that way. Live, eight
    turns all around showed empty sky while big rocks sat above, under the top bar.
    {"x", "y"} in image pixels, or None."""
    clear = _clear_point(image, visible_rock_candidates(image))
    unit = image.width / 2560
    rows = (240, 290, 340) if up else (960, 930, 990)
    for ny in rows:
        for nx in (1280, 1180, 1380, 1080, 1480, 980, 1580):
            x, y = round(nx * unit), round(ny * unit)
            if clear(x, y):
                return {"x": x, "y": y}
    return None


BRIGHT_VIEW = 70   # median luma of the view: live, 11-19 in dark space, 84-126 before a bright nebula


def view_brightness(image):
    """Median brightness of the game view (HUD edges left out), 0-255."""
    luma = np.asarray(image.convert("L").resize((384, 216)), dtype=np.int16)
    return int(np.median(luma[20:160, 40:300]))


BRIGHT_CARD = 90   # median luma behind the target card: live 13-31 in dark space, 103-189 when its text failed


def card_brightness(image):
    """Median brightness behind the target card, top centre-left of the view. Live, the
    view's median read 36 while the card's text sat on a bright rock (103) and failed."""
    luma = np.asarray(image.convert("L"), dtype=np.int16)
    height, width = luma.shape
    return int(np.median(luma[int(.02 * height):int(.13 * height), int(.26 * width):int(.39 * width)]))


def too_bright(image):
    return view_brightness(image) > BRIGHT_VIEW or card_brightness(image) > BRIGHT_CARD


def darkest_turn_point(image):
    """The clear turn point (as turn_point's, either edge) with the darkest sky around it,
    or None. Before a bright nebula every white-on-dark reading fails (live: the rock card's
    range went unreadable mid-approach); turning toward dark sky puts dark space behind the HUD."""
    clear = _clear_point(image, visible_rock_candidates(image))
    unit = image.width / 2560
    luma = np.asarray(image.convert("L"), dtype=np.int16)
    radius = round(80 * unit)
    best = None
    for nx in list(range(1950, 1690, -40)) + list(range(610, 870, 40)):
        for ny in (560, 480, 640, 400, 720, 320, 800):
            x, y = round(nx * unit), round(ny * unit)
            if not clear(x, y):
                continue
            darkness = float(luma[max(0, y - radius):y + radius, max(0, x - radius):x + radius].mean())
            if best is None or darkness < best[0]:
                best = (darkness, {"x": x, "y": y})
    return best[1] if best else None


def view_fingerprint(image):
    """Coarse stationary-view guard; dynamic HUD and our ship are excluded."""
    image, _ = native_view(image)
    if image is None:
        return None
    small = np.asarray(image.convert("L").resize((160, 90)), dtype=np.uint8).copy()
    small[:13] = 0
    small[58:] = 0
    small[:, 125:] = 0
    small[39:58, 67:92] = 0
    return small.tobytes()


def same_view(first, current):
    if not isinstance(first, bytes) or not isinstance(current, bytes) or len(first) != 14400 or len(current) != 14400:
        return False
    delta = np.abs(np.frombuffer(first, np.uint8).astype(np.int16) - np.frombuffer(current, np.uint8))
    return float(delta.mean()) <= 3 and float(np.mean(delta > 32)) <= .025
