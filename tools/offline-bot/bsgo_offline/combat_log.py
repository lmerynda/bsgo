"""The game's own record of what a run earned: the chat's Combat Log tab.

After a kill the log prints a white line "+ <amount> X <item> (Faction bonus: +<n>)"; the
amount already includes the bonus (live: the daily counter rose by exactly it). Damage lines
are blue. Quest counters stop at their limit and vanish when done, so this is the record.

The lines show only on the Combat Log tab: live, the chat sat on Wing and on System from
Oct 31 and 79 rocks went unread with no word said. `RewardLog` clicks the tab when a run
starts, reads every capture it is handed, and writes each new line to `rewards.jsonl`.
A click only ever lands on a tab row it has read, since a click on empty space steers the ship.

Glyphs are cut by empty columns, words by gaps over 0.3 line heights, and digits are matched
against templates cut from real 4K damage lines (data/combat-log/damage-digits.png). A glyph
that matches no digit closely is not guessed: the line is skipped. An item name is matched
as a whole against data/combat-log/reward-words/<name>.png; a line with a name not known yet
still counts its amount under None, and its picture is kept in `reward-lines/` to learn from.
"""
from collections import Counter
from functools import lru_cache
import json
from pathlib import Path
import time

import numpy as np
from PIL import Image

from .hud_scale import detect_scale

# The chat sits in the HUD's lower left. Its places below are measured on a 4K client, in pixels
# from that corner, and follow the HUD factor measured from each game (hud_scale.detect_scale):
# 0.866 at 2560 x 1440, 1.136 on a 2650 x 1883 window, 1.2975 here. `MEASURED_AT` is that 4K factor.
MEASURED_AT = 1.2975
# The chat text column: right of the chat buttons, left of the two round icons at the chat's right
# edge (inside the box they merged the last lines into one) and above the news ticker.
LOG_BOX = (105, 680, 800, 170)  # left, top above the bottom edge, right, bottom above it
# Digit template images and the damage values of their lines, top to bottom ("You deal <value> ...").
# The glyphs rasterize differently per HUD size: the second set was cut from a HUD of 1.01 at
# 2560 x 1440 (live 2026-11-22: the first set read "247" as "24?" and nothing at all at 1.0165).
TEMPLATE_SETS = (("damage-digits.png", (231, 244, 315, 193, 182, 506, 256, 276, 218, 222, 213, 135, 137)),
                 ("damage-digits-hud101.png", (58, 274, 260, 142, 143, 62, 101, 69, 40, 52, 150, 200, 134, 62)))
# The chat's tabs: the tab shown is filled salmon, the others near black.
TABS = {"system": (100, 265), "squadron": (265, 468), "wing": (468, 685), "combat_log": (685, 890)}
TAB_ROW = (130, 89)  # top and bottom above the frame's bottom edge
TAB_FILLED, TAB_EMPTY = .8, .2
GLYPH = (12, 18)
WORD = (64, 16)
WORD_MATCH = .16  # mean absolute difference to the nearest known item name
KEEP_LINES = 20   # pictures of lines with an unknown item, per run
REMEASURE = 60.   # seconds between measures of the HUD factor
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
    """digit -> its mean shape in each template set."""
    templates = {}
    for name, values in TEMPLATE_SETS:
        with Image.open(Path(__file__).parent / "data" / "combat-log" / name) as image:
            ink, _ = _ink(image)
        samples = {}
        lines = _lines(ink, 12)
        if len(lines) != len(values):
            raise RuntimeError("combat log digit templates do not match their values: " + name)
        for (top, bottom), value in zip(lines, values):
            number = _words(ink, top, bottom)[2]  # "You deal <value> damage ..."
            for digit, (left, right) in zip(str(value), number):
                samples.setdefault(digit, []).append(_shape(ink[top:bottom, left:right]))
        for digit, shapes in samples.items():
            templates.setdefault(digit, []).append(np.mean(shapes, axis=0))
    return templates


def _digit(shape, templates):
    if shape is None:
        return None
    errors = {digit: min(float(np.abs(template - shape).mean()) for template in shapes)
              for digit, shapes in templates.items()}
    best = min(errors, key=errors.get)
    return best if errors[best] <= MATCH else None


def _plus(shape):
    # A cross: ink along the middle row and the middle column, little in the corners.
    if shape is None:
        return False
    h, w = shape.shape
    corners = (shape[:h//4, :w//4].mean() + shape[:h//4, -w//4:].mean()
               + shape[-h//4:, :w//4].mean() + shape[-h//4:, -w//4:].mean()) / 4
    # Thin strokes, faint once resized and a little off centre: how much of the width and height
    # the middle third inks at all (live: a HUD of 1.136 read too faint for a mean of its values).
    inked = shape > .4
    across = inked[h//3:h-h//3].any(axis=0).mean()
    down = inked[:, w//3:w-w//3].any(axis=1).mean()
    return across > .8 and down > .8 and corners < .2


@lru_cache(maxsize=1)
def _known_words():
    """item name -> its word shapes. "Titanium-hud101.png" is Titanium as a HUD of 1.01 draws it:
    there the T's thin bar is too faint to count as ink. "Water-2560.png" is Water at 2560 x 1440
    (HUD 1.0), averaged over every height in the log: live 2026-12-06 Water lines at some heights
    resampled just past the match and counted with no name."""
    words = {}
    for path in sorted((Path(__file__).parent / "data" / "combat-log" / "reward-words").glob("*.png")):
        with Image.open(path) as image:
            words.setdefault(path.stem.split("-")[0], []).append(np.asarray(image.convert("L"), dtype=np.float32) / 255)
    return words


def word_shape(mask):
    """A word's ink cut to its edges and resized to `WORD`, as the templates are kept."""
    rows, columns = np.where(mask)
    if not len(rows):
        return None
    mask = mask[rows.min():rows.max()+1, columns.min():columns.max()+1]
    return np.asarray(Image.fromarray(mask.astype(np.uint8) * 255).resize(WORD, Image.BILINEAR),
                      dtype=np.float32) / 255


def _amount(ink, top, bottom, words, templates):
    """(amount, index of the item's word) of "+ 118 X Cubits", or None. A narrow 1 can read as a
    word of its own (live: 118 read as 1), so digits run on up to the lone "X"; a line with any
    glyph between them that is not a digit, or with no "X", is skipped rather than guessed."""
    digits = []
    for index, word in enumerate(words[1:], 1):
        read = [_digit(_shape(ink[top:bottom, a:b]), templates) for a, b in word]
        if None not in read:
            digits += read
        elif len(word) == 1 and digits and index + 1 < len(words):
            return int("".join(digits)), index + 1
        else:
            return None
    return None


def _item(ink, top, bottom, glyphs, left):
    """The known item name the glyphs from the item's first one spell, or None. Word gaps follow
    the HUD size (live 2026-11-22: at 1.01 the T of "Titanium" stood apart, at 1.0165 the word ran
    into "(Booster"), so each run of 1 to 12 glyphs from the first is tried and the best fit wins.
    Each run starts at `left`, just past the "X": a thin T bar can fall outside its glyph's columns."""
    known = {}
    for end in glyphs[:12]:
        shape = word_shape(ink[top:bottom, left:end[1]])
        if shape is None:
            continue
        for name, shapes in _known_words().items():
            known[name] = min([known.get(name, 1.)] + [float(np.abs(word - shape).mean()) for word in shapes])
    best = min(known, key=known.get) if known else None
    return best if best and known[best] <= WORD_MATCH else None


def _factor(image, scale):
    """Pixels here per measured pixel: from the HUD factor, else (not measured yet) the frame's
    height, which the game's own HUD follows."""
    return scale / MEASURED_AT if scale else image.size[1] / 2160


def active_tab(image, scale=None):
    """Which chat tab shows, by its salmon fill: "combat_log", "wing", ...; None when the row
    does not read as one filled tab among empty ones (chat hidden, another layout)."""
    k, height = _factor(image, scale), image.size[1]
    pixels = np.asarray(image.crop((0, height - round(TAB_ROW[0] * k), round(900 * k), height - round(TAB_ROW[1] * k))).convert("RGB"),
                        dtype=np.int16)
    filled = (pixels[..., 0] > 170) & (pixels[..., 1] > 50) & (pixels[..., 1] < 140)
    shares = {name: float(filled[:, round((left + 8) * k):round((right - 8) * k)].mean())
              for name, (left, right) in TABS.items()}
    full = [name for name, share in shares.items() if share >= TAB_FILLED]
    return full[0] if len(full) == 1 and all(share < TAB_EMPTY for name, share in shares.items() if name != full[0]) else None


def combat_log_tab_point(image, scale=None):
    k, (left, right) = _factor(image, scale), TABS["combat_log"]
    return round((left + right) / 2 * k), image.size[1] - round(sum(TAB_ROW) / 2 * k)


def _log_origin(image, scale):
    """The log box's corners in `image`."""
    k, height = _factor(image, scale), image.size[1]
    left, top, right, bottom = LOG_BOX
    return round(left * k), height - round(top * k), round(right * k), height - round(bottom * k)


def read_rewards(image, scale=None):
    """The reward lines in the visible log, top to bottom: {"amount", "item", "top", "bottom"}.
    `top` is the line's place in the log at its measured size: lines only ever scroll up. The log
    is brought to that size first, as the digit templates are (read at their own size, an 8 and
    the "+" failed from a HUD of 0.87). Half that size is too small to tell every digit: such a
    line is skipped, not guessed."""
    crop, k = image.crop(_log_origin(image, scale)), _factor(image, scale)
    if abs(k - 1) > .01:
        crop = crop.resize((round(crop.width / k), round(crop.height / k)), Image.BICUBIC)
    ink, white = _ink(crop)
    templates = _templates()
    found = []
    for line_top, line_bottom in _lines(ink, 12):
        if white[line_top:line_bottom].sum() < .6 * ink[line_top:line_bottom].sum():
            continue  # damage and system lines are blue
        words = _words(ink, line_top, line_bottom)
        if len(words) < 3 or len(words[0]) != 1:
            continue
        if not _plus(_shape(ink[line_top:line_bottom, words[0][0][0]:words[0][0][1]])):
            continue
        read = _amount(ink, line_top, line_bottom, words, templates)
        if read:
            found.append({"amount": read[0], "item": _item(ink, line_top, line_bottom, [glyph for word in words[read[1]:] for glyph in word],
                                                 words[read[1] - 1][-1][1] + 1),
                          "top": line_top, "bottom": line_bottom})
    return found


def _red(crop):
    rgb = np.asarray(crop.convert("RGB"), dtype=np.int16)
    return (rgb[..., 0] > 150) & (rgb[..., 0] > rgb[..., 1] + 90) & (rgb[..., 0] > rgb[..., 2] + 90)


@lru_cache(maxsize=1)
def _ram_word():
    with Image.open(Path(__file__).parent / "data" / "combat-log" / "ram-words" / "asteroid.png") as image:
        return np.asarray(image.convert("L"), dtype=np.float32) / 255


def rammed(image, scale=None):
    """Whether the log's newest line is red and starts with "Asteroid": "Asteroid deals 2462
    damage to you" is a collision, not an attack. Live in Hatir, an approach braked at 998 m at
    30 m/s hit a rock for 2462 and the run retreated, at full throttle, through the field.
    Damage taken is red; a line under it in another colour (a reward, a scan) means it is old."""
    crop, k = image.crop(_log_origin(image, scale)), _factor(image, scale)
    if abs(k - 1) > .01:
        crop = crop.resize((round(crop.width / k), round(crop.height / k)), Image.BICUBIC)
    ink, _ = _ink(crop)
    red = _red(crop)
    lines = _lines(ink | red, 12)
    if not lines:
        return False
    top, bottom = lines[-1]
    if red[top:bottom].sum() < .6 * (ink | red)[top:bottom].sum():
        return False
    words = _words(red, top, bottom)
    shape = word_shape(red[top:bottom, words[0][0][0]:words[0][-1][1]]) if words else None
    return shape is not None and float(np.abs(_ram_word() - shape).mean()) <= WORD_MATCH


class RewardLog:
    """One run's rewards. Hand it every capture (`tapped` wraps the run's frame source); a line
    is new when it was not in the image before at the same place or higher up. What the log
    showed before the run, or before the tab came back, is not counted."""
    def __init__(self, directory, every=.5):
        self.directory, self.every = Path(directory), every
        self.previous, self.looked = None, 0.
        self.newest = None  # when the newest frame read was taken (time.monotonic)
        self.totals, self.unclaimed = Counter(), []
        self.lines = 0
        self.status = {"tab_at_start": None, "switched": False, "tab_left": 0, "hud_scale": None}
        self.click = None  # switch()'s click, kept while the tab has not read yet (ensure())
        self.kept = 0
        self.mismatches = 0
        self.measured = 0.

    def _write(self, row):
        try:
            self.directory.mkdir(parents=True, exist_ok=True)
            with open(self.directory / "rewards.jsonl", "a", encoding="utf-8") as out:
                out.write(json.dumps(row) + "\n")
        except OSError:
            pass  # a reading only: never ends a run

    def _scale(self, image):
        """The HUD factor measured off the game, again every `REMEASURE` s: the player may change it.
        Unmeasured (a menu, no own card in view) the last one holds."""
        if self.status["hud_scale"] is None or time.monotonic() - self.measured >= REMEASURE:
            scale, _ = detect_scale(image)
            self.measured = time.monotonic()
            self.status["hud_scale"] = scale or self.status["hud_scale"]
        return self.status["hud_scale"]

    def tapped(self, frame):
        if frame is None:
            return None
        def tap():
            taken = time.monotonic()
            image = frame()
            self.offer(image, taken)
            return image
        return tap

    def offer(self, image, taken):
        """Reads `image`, taken at `taken` (time.monotonic), unless one was read within `every` s.
        A scan pass hands it each of its frames too."""
        if image is not None and time.monotonic() - self.looked >= self.every:
            self.see(image, taken)

    def see(self, image, taken=None):
        """Reads `image`; the new lines. Never raises: a reading must not end a run.

        A frame taken before the newest one read is passed over: its lines sit lower, as new ones
        would. Live 2026-12-05, with a scan pass's frames read beside the run's own, an older frame
        came after a newer one and two Tylium lines (7711, 8445) counted twice each."""
        if taken is not None:
            if self.newest is not None and taken < self.newest:
                return []
            self.newest = taken
        self.looked = time.monotonic()
        try:
            scale = self._scale(image)
            tab = active_tab(image, scale)
            if tab not in (None, "combat_log"):
                if self.previous is not None:
                    self.status["tab_left"] += 1
                    self._write({"at": round(time.time(), 1), "note": "tab_left", "tab": tab})
                self.previous = None
                return []
            lines = read_rewards(image, scale)
        except Exception as exc:
            self._write({"at": round(time.time(), 1), "note": "unreadable", "error": type(exc).__name__})
            return []
        if self.previous is None:
            self.previous = lines
            return []
        if not lines and self.previous:
            # Reward lines only scroll: a log that showed some and now none is hidden, not empty.
            # Live in Hatir, the galaxy map of a beacon jump hid it, and every line in view when
            # it came back counted again (one 2742 three times).
            return []
        start, seen_to = self._overlap(self.previous, lines)
        if start == 0 and len(self.previous) > 1 and len(lines) > 1 and self.mismatches < KEEP_LINES:
            # Nothing in view lines up with the frame before: all of it counts. Kept to check.
            # One line before and after is the usual case while mining: a rock's damage lines
            # push the last reward out of view.
            self.mismatches += 1
            self._write({"at": round(time.time(), 1), "note": "no_overlap",
                         "before": [l["amount"] for l in self.previous], "now": [l["amount"] for l in lines]})
            try:
                folder = self.directory / "reward-lines"
                folder.mkdir(parents=True, exist_ok=True)
                image.crop(_log_origin(image, scale)).save(folder / f"no-overlap-{self.mismatches:02d}.png")
            except OSError:
                pass
        new = lines[start:]
        # The newest lines before, not read on this frame and nothing after them: kept, so they do
        # not count again once they read.
        self.previous = lines + self.previous[seen_to:] if start and not new else lines
        for line in new:
            self._record(line, image, scale)
        return new

    @staticmethod
    def _overlap(before, now):
        """Where the new lines start in `now`, and where the run they follow ends in `before`: after
        the longest run of `before`'s lines found in it, each scrolled up or still. Its newest lines
        need not be in it: live 2026-12-10 the newest line did not read on one frame, and both
        lines counted again when it did. Lines above that run do not matter: live in
        Hatir, a top line that read differently on one frame made every line under it count
        again (one 3311 six times). An item name that did not read on one of the two frames
        matches any: live at 2560, one "Water" read as unknown for a frame and counted twice.
        Still means less than half a line lower: the HUD factor is measured again every minute,
        and live in Hatir a factor 0.1% larger put the same "+ 1526 X Water" a pixel lower, and it
        counted six times. A new line comes a whole line lower."""
        def same(old, line):
            slack = (old["bottom"] - old["top"]) / 2
            return (old["amount"] == line["amount"] and line["top"] <= old["top"] + slack
                    and (old["item"] == line["item"] or None in (old["item"], line["item"])))
        best = (0, 0, len(before))  # (lines matched, where the new ones start, where they end in before)
        for end in range(len(now), 0, -1):
            for upto in range(len(before), 0, -1):
                for count in range(min(upto, end), best[0], -1):
                    if all(same(old, line) for old, line in zip(before[upto - count:upto], now[end - count:end])):
                        best = (count, end, upto)
                        break
        return best[1], best[2]

    def _record(self, line, image, scale):
        line["seen"] = time.monotonic()
        self.totals[line["item"]] += line["amount"]
        self.lines += 1
        self.unclaimed.append(line)
        self._write({"at": round(time.time(), 1), "amount": line["amount"], "item": line["item"]})
        if line["item"] is None and self.kept < KEEP_LINES:
            self.kept += 1
            try:
                left, y, right, _ = _log_origin(image, scale)
                k = _factor(image, scale)
                folder = self.directory / "reward-lines"
                folder.mkdir(parents=True, exist_ok=True)
                image.crop((left, y + round(line["top"] * k) - 2, right, y + round(line["bottom"] * k) + 2)).save(
                    folder / f"{self.kept:02d}-{line['amount']}.png")
            except OSError:
                pass

    def claim(self, item, within=120.):
        """The oldest line of `item` (or of an unknown item) no rock has taken yet, else the oldest
        line of any item, or None. A rock's scan colour can misread: live 2026-12-05 Water and
        Titanium rocks read as Tylium, found no Tylium line, and a later Titanium rock took the
        stale line instead of its own. A line seen more than `within` s ago no rock takes."""
        now = time.monotonic()
        self.unclaimed = [line for line in self.unclaimed if now - line["seen"] <= within]
        for line in self.unclaimed:
            if line["item"] in (item, None):
                self.unclaimed.remove(line)
                return line
        return self.unclaimed.pop(0) if self.unclaimed else None

    def switch(self, capture, click, settle=.5):
        """At a run's start: the Combat Log tab, clicked only on a tab row that reads. Nothing here
        ends a run: a reading must not, and a dispatcher or capture that really failed says so at
        the run's next step (a refused click may be a stop just come in)."""
        try:
            image = capture()
            scale = self._scale(image) if image is not None else None
            tab = active_tab(image, scale) if image is not None else None
            self.status["tab_at_start"] = tab
            self.click = click if tab is None else None
            if tab not in (None, "combat_log"):
                click(*combat_log_tab_point(image, scale))
                self.status["switched"] = True
                time.sleep(settle)
                image = capture()
                self.status["tab_after_switch"] = active_tab(image, scale) if image is not None else None
        except Exception as exc:
            image = None
            self.status["switch_failed"] = f"{type(exc).__name__}: {exc}"[:80]
        self._write({"at": round(time.time(), 1), "note": "start", **self.status})
        self.previous = None
        if image is not None:
            self.see(image)

    def ensure(self, capture):
        """At a run's safe step: the Combat Log tab, when the tab did not read at the start. Live
        2026-12-08, right after the game window was fitted, the start frame read no tab, the run
        never switched, and the Squadron tab hid every reward line: each rock was skipped as
        no_reward. Once the tab reads (Combat Log, or another one clicked away) this does nothing."""
        if self.click is None:
            return
        try:
            image = capture()
            tab = active_tab(image, self._scale(image)) if image is not None else None
            if tab is None:
                return
            click, self.click = self.click, None
            if tab != "combat_log":
                click(*combat_log_tab_point(image, self.status["hud_scale"]))
                self.status["switched"] = True
            self._write({"at": round(time.time(), 1), "note": "late_switch", "tab": tab})
            self.previous = None
        except Exception as exc:
            self.status["switch_failed"] = f"{type(exc).__name__}: {exc}"[:80]

    def summary(self, frame=None):
        """The run's rewards, after a last look: a kill just before the stop has its line by now."""
        if frame is not None:
            try:
                image = frame()
                if image is not None:
                    self.see(image)
            except Exception as exc:
                self._write({"at": round(time.time(), 1), "note": "no_last_look", "error": type(exc).__name__})
        return {"totals": {str(item): amount for item, amount in self.totals.items()}, "lines": self.lines, **self.status}
