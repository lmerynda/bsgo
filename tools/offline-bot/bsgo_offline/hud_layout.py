"""Notice when the in-game HUD no longer sits where the native profile measured it.

The enlarged-HUD profile reads fixed boxes. If the player rescales the HUD in
the game, every box misses its text and each reader only reports "unreadable",
which looks like "no target" downstream. This check names that cause instead.

Per frame it uses two independent anchors on the own-ship panel:
- the hull or energy ratio reads at the calibrated boxes: the layout matches;
- otherwise, the top edge of the own ship's red hull bar. The bar's fill always
  starts at its left end, so its top row is visible at any hull above a few
  percent. Native frames put it within a few rows of hull_box top + 6; a
  rescaled HUD moves it (the 2026-10-15 shrink put it 14 rows higher).
A frame with neither anchor (docked, dead, a menu) is unverified, not a
mismatch. The mismatch is reported only after several consecutive mismatching
fresh frames and clears on the first frame whose layout matches again.
"""
from collections.abc import Mapping

import numpy as np


REQUIRED_FRAMES = 3
BAR_TOP_OFFSET = 6      # measured: native red hull bar top = hull_box top + 6
BAR_TOP_TOLERANCE = 5   # native frames measured 91-98 for an expected 94
STRIP_WIDTH = 40        # bar's left end, inside hull_box
SEARCH_ROWS = 60        # rows searched above and below the expected bar top
MESSAGE = ("The game's HUD scale changed, so Wingman cannot read the ship and target "
           "panels. Set the in-game HUD scale back to the large HUD it was calibrated for.")


def hull_bar_top(image, hull_box):
    """Top row of the own ship's red hull bar near its calibrated column, or None."""
    expected = hull_box[1] + BAR_TOP_OFFSET
    top = max(0, expected - SEARCH_ROWS)
    left = hull_box[0]
    rgb = np.asarray(image.crop((left, top, left + STRIP_WIDTH, expected + SEARCH_ROWS)).convert('RGB'))
    r, g, b = (rgb[..., channel].astype(int) for channel in range(3))
    red = (r >= 90) & (r >= 2*g + 20) & (r >= 2*b + 10)
    rows = np.flatnonzero(red.mean(1) >= .6)
    if not len(rows):
        return None
    # The bar is a band of rows; a lone red row is a border or scenery.
    for run in np.split(rows, np.flatnonzero(np.diff(rows) > 1) + 1):
        if len(run) >= 3:
            return int(run[0]) + top
    return None


def frame_verdict(image, hull_box, telemetry):
    """'match', 'mismatch' or 'unverified' for one native frame, with its evidence."""
    telemetry = telemetry if isinstance(telemetry, Mapping) else {}
    expected = hull_box[1] + BAR_TOP_OFFSET
    evidence = {'expected_hull_bar_top': expected, 'hull_bar_top': None,
                'ship_ratio_readable': telemetry.get('hull_current') is not None
                    or telemetry.get('energy_current') is not None}
    if evidence['ship_ratio_readable']:
        return 'match', evidence
    found = evidence['hull_bar_top'] = hull_bar_top(image, hull_box)
    if found is None:
        return 'unverified', evidence
    return ('match' if abs(found - expected) <= BAR_TOP_TOLERANCE else 'mismatch'), evidence


class HudLayoutMonitor:
    """Count consecutive mismatching fresh frames from one capture context."""
    def __init__(self, hull_box, *, required=REQUIRED_FRAMES):
        self.hull_box = tuple(hull_box)
        self.required = required
        self.reset()

    def reset(self):
        self._context = self._sequence = None
        self._count, self._flagged = 0, False

    def update(self, image, telemetry, *, context, sequence):
        if context != self._context:
            self.reset()
            self._context = context
        verdict, evidence = frame_verdict(image, self.hull_box, telemetry)
        if sequence is None or self._sequence is None or sequence > self._sequence:
            self._sequence = sequence
            if verdict == 'match':
                self._count, self._flagged = 0, False
            elif verdict == 'mismatch':
                self._count = min(self.required, self._count + 1)
                self._flagged = self._flagged or self._count >= self.required
            elif not self._flagged:
                # A gap of unverified frames restarts the confirmation.
                self._count = 0
        return self.status(verdict, evidence)

    def status(self, verdict='unverified', evidence=None):
        status = ('mismatch' if self._flagged else 'match' if verdict == 'match' else
                  'confirming' if self._count else 'unverified')
        return {'status': status, 'reason': 'hud_layout_mismatch' if self._flagged else None,
                'message': MESSAGE if self._flagged else None, 'frame_verdict': verdict,
                'consecutive_mismatch_frames': self._count, 'required_frames': self.required,
                **(evidence or {})}

