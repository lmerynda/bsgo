"""Conservative selected-marker scan evidence from annotated native textures.

Blue/purple scan appearance and bounded resource colors use reviewed native
marker crops. Cursor glow, gray rocks and missing/occluded markers stay unknown.
Absence of color NEVER proves unscanned. A transition needs a separately reviewed
unscanned baseline and uninterrupted local selection-track evidence. This does
not locate unselected rocks or identify world objects. Resource observations
are display-only; they do not prove a new scan, quantity, or mining reward.
"""
from dataclasses import dataclass
import colorsys
from functools import lru_cache
from pathlib import Path

import numpy as np
from PIL import Image

from .scan_catalog import CandidateObservation, overlap
from .tracking import SelectionTrack


@dataclass(frozen=True)
class SelectedMarkerLocation:
    box: tuple[int, int, int, int] | None
    reason: str
    label_matches: int = 0


def _neutral_text_mask(image, *, minimum=110):
    rgb = np.asarray(image.convert("RGB"))
    low, high = rgb.min(axis=2), rgb.max(axis=2)
    return (low > minimum) & ((high.astype(np.int16)-low) < 35)


@lru_cache(maxsize=1)
def _label_template():
    with Image.open(Path(__file__).parent / "data" / "selected-asteroid-label.png") as image:
        return _neutral_text_mask(image)


def locate_selected_marker(image, *, selected_asteroid_verified=False, native_equivalent=False, near=None):
    """Find one ASTEROID world label in native large-HUD flight view.

    A fresh HUD selected-asteroid observation is a separate prerequisite. This
    locator is not scene discovery; occlusion, other layouts or multiple labels
    remain unknown. It never clicks an inferred location. `native_equivalent`:
    another size resampled so the HUD is native size (read_selected_marker);
    the sidebar and lower HUD exclusions stay anchored to the right and bottom.
    `near`: a box where the label was last found; only the area around it is searched
    (read_selected_marker falls back to the whole view when that finds none).
    """
    if selected_asteroid_verified is not True:
        return SelectedMarkerLocation(None, "selected_asteroid_unverified")
    if image.size != (2560, 1440) and not (native_equivalent and image.width > 2010 and image.height > 1040):
        return SelectedMarkerLocation(None, "unsupported_selected_marker_frame_geometry")
    template = _label_template()
    height, width = template.shape
    # Exclude target-panel title, sidebar, chat and own lower control HUD.
    # The reviewed Exrun label is translucent: its complete native glyphs
    # agree at 100, while 110 erases a quarter of the template ink. Retain
    # the same precision, completeness and bounded-search requirements.
    left, top, right, bottom = 0, 200, image.width - 550, image.height - 400
    if near is not None:
        left, top = max(left, near[0] - 320), max(top, near[1] - 320)
        right, bottom = min(right, near[2] + 320), min(bottom, near[3] + 320)
        if right - left < 2 * width or bottom - top < 2 * height:
            return SelectedMarkerLocation(None, "selected_marker_absent_or_multiple")
    area = _neutral_text_mask(image.crop((left, top, right, bottom)), minimum=100)
    shape = (area.shape[0]-height+1, area.shape[1]-width+1)
    positive = list(zip(*np.where(template)))
    negative = list(zip(*np.where(~template)))
    glyphs, start = [], None
    for column, ink in enumerate(list(np.any(template, axis=0)) + [False]):
        if ink and start is None:
            start = column
        if not ink and start is not None:
            glyphs.append((start, column))
            start = None
    hits, misses = np.zeros(shape, np.uint8), np.zeros(shape, np.uint8)
    for index in range(10):
        y, x = positive[index*len(positive)//10]
        hits += area[y:y+shape[0], x:x+shape[1]]
        y, x = negative[index*len(negative)//10]
        misses += ~area[y:y+shape[0], x:x+shape[1]]
    candidates = np.where((hits >= 5) & (misses >= 9))
    if len(candidates[0]) > 4096:
        return SelectedMarkerLocation(None, "selected_marker_search_ambiguous_or_cluttered")
    matches = []
    for y, x in zip(*candidates):
        patch = area[y:y+height, x:x+width]
        common = np.count_nonzero(patch & template)
        recall = common / np.count_nonzero(template)
        precision = common / max(1, np.count_nonzero(patch))
        complete_letters = all(np.count_nonzero(patch[:, left:right] & template[:, left:right])
                               / np.count_nonzero(template[:, left:right]) >= .6
                               for left, right in glyphs)
        if recall >= .8 and precision >= .85 and complete_letters:
            matches.append((recall+precision, int(x)+left, int(y)+top))
    # Adjacent antialias matches are the same label; preserve distinct labels.
    labels = []
    for score, x, y in sorted(matches, reverse=True):
        if not any(abs(x-old_x) <= 3 and abs(y-old_y) <= 3 for _, old_x, old_y in labels):
            labels.append((score, x, y))
    # Other labelled rocks (scanned ones, squad targets) show the same label; only
    # the selected one carries the red bar across the top of its frame.
    selected = [label for label in labels if _selection_bar(image, label[1], label[2])]
    if len(selected) != 1:
        return SelectedMarkerLocation(None, "selected_marker_absent_or_multiple", len(selected))
    _, x, y = selected[0]
    return SelectedMarkerLocation((x+24, y+36, x+80, y+80),
                                  "measured_world_label_located", len(labels))


def _selection_bar(image, x, y):
    """The red bar 26-35 px under a label's top: 319-777 red px on reviewed native markers."""
    rgb = np.asarray(image.crop((x, y+24, x+100, y+38)).convert("RGB")).astype(np.int16)
    red, green, blue = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    return np.count_nonzero((red >= 120) & (red >= 2*green+20) & (red >= 2*blue+10)) >= 150


def read_label_distance(image, box, scale, font):
    """The range the game prints under the selected rock's bracket (`box`), or None.

    The fallback when the target card's range sits on bright scenery (live: a white-lit
    asteroid behind the card hid it, and an approach 1 km out dropped its rock). The
    label is neutral grey under the bracket's lower-left part; it is cut out by colour
    (bright, or grey and less blue than a nebula), and its digits are the blobs of digit
    height standing on one line. How far under `box` the line sits follows the bracket,
    which grows with the rock on screen: live 2026-11-27 at 2560 x 1440 a small far rock's
    "2659" stood 5 px under `box`, where a fixed band 22-60 px under it found nothing,
    and every rock picked under a planetoid behind the card dropped."""
    import cv2
    from .hud_scale import despeckle
    k = scale / 1.2972
    x0, y0, x1, y1 = box
    left, top = max(0, int(x0 - 70 * k)), max(0, int(y1 - 10 * k))
    rgb = np.asarray(image.crop((left, top, int(x1 + 80 * k), int(y1 + 80 * k))).convert("RGB")).astype(int)
    high, low = rgb.max(2), rgb.min(2)
    for mask in ((low > 140) & (high - low < 25), (high - low < 14) & (high > 110) & (high < 215)):
        mask = despeckle(mask, round(5 * scale * scale))
        count, labels, stats, _ = cv2.connectedComponentsWithStats(mask.astype(np.uint8), connectivity=8)
        # Digit-sized blobs (23 k tall at every HUD size); the bracket's strokes are wider or thinner.
        blobs = sorted((x, y, w, h, i) for i, (x, y, w, h, _) in enumerate(stats) if i
                       and 16 * k <= h <= 30 * k and 2 <= w <= 22 * k)
        lines = []
        for blob in blobs:
            # Same bottom and height as the line's last digit, and close beside it.
            line = next((line for line in lines if abs(line[-1][1] + line[-1][3] - blob[1] - blob[3]) <= 3 * k
                         and abs(line[-1][3] - blob[3]) <= 3 * k
                         and blob[0] - line[-1][0] - line[-1][2] <= 10 * k), None)
            if line is None:
                lines.append([blob])
            else:
                line.append(blob)
        for line in sorted(lines, key=lambda line: line[0][1]):  # the nearest line under the bracket first
            if not 3 <= len(line) <= 5:
                continue
            text = "".join(font.classify(labels[y:y + h, x:x + w] == i, scale, margin=0) or "?"
                           for x, y, w, h, i in line)
            if text.isdigit() and text[0] != "0":
                return int(text)
    return None


# Where read_selected_marker last found the label: resampling phase, frame size, box in frame pixels.
_PHASE = {"last": 1., "size": None, "box": None, "missed": 0}


def read_selected_marker(image, *, selected_asteroid_verified=False, hud_scale=None):
    """(box in image pixels or None, MarkerClassification or None, reason).

    The native frame is read as is. At another size with a measured HUD scale
    the frame is resampled by 1 / scale, so the label and its texture are native
    size for the reviewed template and pixel-count limits. The translucent label
    is sensitive to the resampling phase, so 0.3% either side is tried too: on
    100 saved 4K frames bilinear found it in 97 at the measured scale.
    """
    if image.size == (2560, 1440) and (hud_scale is None or abs(hud_scale - 1) < .01):
        attempts = [(image, 1., None)]
    elif type(hud_scale) in (int, float) and .5 <= hud_scale <= 2.5:
        # The phase that found the label last goes first: live it took 2.4 tries a frame.
        order = sorted((1., .997, 1.003), key=lambda factor: factor != _PHASE["last"])
        attempts = [(None, hud_scale * factor, factor) for factor in order]
    else:
        return None, None, "hud_scale_unverified"
    # Around the last label first, then each phase over the whole view: the search
    # over the whole view took .26 s a 4K frame live, the label moves little between frames.
    # A label not found last frame (none selected, off screen, hidden) gets one whole-view
    # try a frame, the phases taking turns: all of them took up to .8 s a frame.
    near = _PHASE["box"] if _PHASE["size"] == image.size and not _PHASE["missed"] else None
    if _PHASE["missed"]:
        attempts = [attempts[_PHASE["missed"] % len(attempts)]]
    tries = ([(*attempts[0], near)] if near else []) + [(*attempt, None) for attempt in attempts]
    resized = {}
    for native, scale, factor, around in tries:
        if native is None:
            if scale not in resized:
                resized[scale] = image.resize((round(image.width / scale), round(image.height / scale)),
                                              Image.BILINEAR)
            native = resized[scale]
        factor_to_image = image.width / native.width
        location = locate_selected_marker(native, selected_asteroid_verified=selected_asteroid_verified,
            native_equivalent=scale != 1.,
            near=around and tuple(round(value / factor_to_image) for value in around))
        if location.box is not None:
            _PHASE.update(last=factor or 1., size=image.size, missed=0,
                          box=tuple(round(value * factor_to_image) for value in location.box))
            classification = classify_selected_marker(native, location.box, marker_location_verified=True,
                                                      scaled_hud=scale != 1.)
            return tuple(round(value * factor_to_image) for value in location.box), classification, location.reason
        if location.reason == "selected_asteroid_unverified":
            return None, None, location.reason
    _PHASE["missed"] += 1
    return None, None, location.reason


@dataclass(frozen=True)
class MarkerClassification:
    scan_state: str
    reason: str
    bright_chromatic_pixels: int = 0
    bright_chromatic_fraction: float = 0.
    resource: str | None = None
    resource_reason: str = "resource_color_unverified"


def classify_selected_marker(image, box, *, marker_location_verified=False, scaled_hud=False):
    """Read a verified texture-only ROI; never search arbitrary image areas.

    `scaled_hud`: the frame was resampled from another size, where the measured
    live 4K colours apply as well (on native frames they would overlap Titanium).
    """
    if marker_location_verified is not True:
        return MarkerClassification("unknown", "selected_marker_location_unverified")
    if (len(box) != 4 or any(type(v) is not int for v in box)
            or not 0 <= box[0] < box[2] <= image.width
            or not 0 <= box[1] < box[3] <= image.height
            or not 32 <= box[2]-box[0] <= 96
            or not 32 <= box[3]-box[1] <= 96):
        return MarkerClassification("unknown", "unsupported_marker_geometry")
    crop = image.crop(box).convert("RGB")
    # Measured 036-038 baselines contain up to 1,444 blue cursor-halo pixels;
    # all but one have value <= .65. Post-scan textures contain 684-1,147
    # bright chromatic pixels in 2,200-2,970 pixels. Keep an explicit gap.
    pixels = 0
    counts = dict.fromkeys(("Water", "Titanium", "Tylium", "empty"), 0)
    lit = dict.fromkeys(("Water", "Titanium", "Tylium"), 0)
    chromatic = 0
    data = crop.tobytes()
    for red, green, blue in zip(data[::3], data[1::3], data[2::3]):
        hue, saturation, value = colorsys.rgb_to_hsv(red/255., green/255., blue/255.)
        if .5 < hue < .86 and saturation > .35 and value > .65:
            pixels += 1
        # Native Water is cyan (.51-.59), Titanium violet-blue (.61-.69).
        # Keep a hue gap so blended/ambiguous colors are not named. Yellow
        # Tylium is dimmer; red barren textures are much darker still.
        if saturation > .35:
            resource = ("Water" if .50 < hue < .595 and value > .65 else
                        "Titanium" if .605 < hue < .72 and value > .65 else
                        "Tylium" if .10 < hue < .18 and value > .55 else
                        "empty" if (hue < .025 or hue > .975) and value > .25 else None)
            # Live 4K at Hatir the scanned rocks render darker and shifted:
            # orange Tylium .06-.08, deep-blue Water ~.606, magenta Titanium ~.83
            # (user-confirmed mapping). Unscanned brown rocks stay below .8 saturation.
            if resource is None and scaled_hud and value > .3:
                resource = ("Tylium" if .045 < hue < .095 and saturation > .8 and value > .45 else
                            "Water" if .585 < hue < .63 and saturation > .6 else
                            "Titanium" if .80 < hue < .87 and saturation > .5 else None)
                if resource:
                    lit[resource] += 1
            if resource:
                counts[resource] += 1
            if resource or value > .65:
                chromatic += 1
    fraction = pixels / (crop.width * crop.height)
    resource, count = max(counts.items(), key=lambda item: item[1])
    # A substantial dominant texture is required. Tiny distant red rocks,
    # health bars intruding at crop edges and mixed UI colors stay unknown.
    # The 4K bands are saturated colours no unscanned rock reaches, so a smaller
    # rock (a 3.6 km one covered 7% of the box) is enough when it dominates.
    small = count >= 120 and lit.get(resource, 0) >= .5 * count
    if (count >= 200 and count / (crop.width * crop.height) >= .20 or small) \
            and count / max(1, chromatic) >= .75:
        return MarkerClassification("scanned", "measured_bright_scan_texture" if pixels >= 200 and fraction >= .20
            else "measured_resource_scan_texture", pixels, fraction,
            resource, "measured_selected_resource_color")
    if pixels >= 200 and fraction >= .20:
        return MarkerClassification("scanned", "measured_bright_scan_texture", pixels, fraction)
    return MarkerClassification("unknown", "scan_texture_unverified", pixels, fraction)


@dataclass(frozen=True)
class SelectedScanTransition:
    scan_state: str
    reason: str
    before_image_reference: str
    after_image_reference: str
    resource: str | None = None


def verify_selected_scan_transition(before_image, after_image, *,
                                    before: CandidateObservation, after: CandidateObservation,
                                    before_track: SelectionTrack, after_track: SelectionTrack):
    """Prove a visual transition for one uninterrupted local selected target.

    Track continuity must come from the independent per-frame SelectionTracker,
    including all selection/camera/ownership events. Probe delivery/HP equality
    alone cannot construct this proof. No native input is emitted here.
    """
    def result(state, reason):
        return SelectedScanTransition(state, reason, before.image_reference, after.image_reference)
    if (not isinstance(before, CandidateObservation) or not isinstance(after, CandidateObservation)
            or not isinstance(before_track, SelectionTrack) or not isinstance(after_track, SelectionTrack)):
        raise TypeError("candidate_and_selection_track_image_evidence_required")
    if (before.context != after.context or before.view_revision != after.view_revision
            or before_track.context != before.context or after_track.context != after.context
            or not before.selected or not after.selected
            or before_track.continuity != "confirmed" or after_track.continuity != "confirmed"
            or before_track.track_id != after_track.track_id
            or before_track.established_at != after_track.established_at
            or before_track.last_evidence_at != before.acquired_at
            or after_track.last_evidence_at != after.acquired_at
            or before.visual_signature != after.visual_signature
            or overlap(before.box, after.box) < .7):
        return result("unknown", "selected_visual_continuity_unverified")
    if (after.acquisition_sequence <= before.acquisition_sequence
            or not 0 < after.acquired_at-before.acquired_at <= 12
            or before.image_reference == after.image_reference):
        return result("unknown", "post_scan_image_not_newer")
    if (before.distance is None or after.distance is None
            or abs(before.distance-after.distance) > 5):
        return result("unknown", "stationary_target_range_unverified")
    if before.scan_state != "unscanned":
        return result("unknown", "unscanned_baseline_image_unverified")
    if before_image.size != before.context.frame_size or after_image.size != after.context.frame_size:
        return result("unknown", "image_context_geometry_mismatch")
    baseline = classify_selected_marker(before_image, before.box, marker_location_verified=True)
    observed = classify_selected_marker(after_image, after.box, marker_location_verified=True)
    if baseline.scan_state == "scanned":
        return result("unknown", "baseline_already_has_scan_texture")
    if observed.scan_state != "scanned":
        return result("unknown", observed.reason)
    return result("scanned", "selected_scan_texture_transition_verified")
