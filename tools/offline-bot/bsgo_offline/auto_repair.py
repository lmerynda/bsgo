"""Auto-repair: one hull-repair rule for every farm, behind one on/off setting.

With the hull `at` or more below full, the hull repair is clicked: the ability with a
use count, third in the row under the weapon slots. It heals over time (live in
Gemino, about 1900 hull in 40 s), so it goes early. At most once per `wait` seconds;
a hull that has not risen 3 s later is noted as `repair_no_effect`.

The setting (`RepairSetting`, kept in `auto-repair.json` beside the runs) is read on
every check, so the panel or CLI switch takes effect in a running farm. The dashboard
turns it on at every start.
"""
import json
from pathlib import Path
from threading import Lock

SETTING_FILE = "auto-repair.json"
# Native HUD px from the client's bottom-right corner to the repair icon: 4K full
# screen, HUD 1.2975, it sat at (3408, 2016).
REPAIR_OFFSET = (333, 111)


class RepairSetting:
    """Auto-repair on or off (default on), one state for the panel, the CLI and the farms."""

    def __init__(self, path):
        self.path, self.lock = Path(path), Lock()

    def get(self):
        try:
            saved = json.loads(self.path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return True
        return not (isinstance(saved, dict) and saved.get("enabled") is False)

    def set(self, enabled):
        """Store `enabled` (a bool); False when invalid."""
        if type(enabled) is not bool:
            return False
        with self.lock:
            self.path.parent.mkdir(parents=True, exist_ok=True)
            self.path.write_text(json.dumps({"enabled": enabled}), encoding="utf-8")
        return True


class AutoRepair:
    def __init__(self, *, enabled=lambda: True, at=1000, wait=60.):
        self.enabled, self.at, self.wait = enabled, at, wait
        self.last = None  # (time, hull at the click), hull None once judged
        self.count = 0

    def check(self, *, hull, maximum, scale, size, now, click, decide):
        """Click the repair when due; `size()` is the client size, `click(x, y)` delivers it and
        `decide(kind, **detail)` journals."""
        if self.last and self.last[1] is not None and now - self.last[0] >= 3:
            # It heals at once, if slowly: a hull that did not rise means the click did nothing.
            if type(hull) in (int, float) and hull <= self.last[1]:
                decide("repair_no_effect", hull=hull)
            self.last = (self.last[0], None)
        if type(hull) not in (int, float) or type(maximum) not in (int, float) or maximum - hull < self.at:
            return False
        if self.last and now - self.last[0] < self.wait or not scale or not self.enabled():
            return False
        width, height = size()
        click(round(width - REPAIR_OFFSET[0] * scale), round(height - REPAIR_OFFSET[1] * scale))
        self.last, self.count = (now, hull), self.count + 1
        decide("repair_used", hull=hull, maximum=maximum)
        return True
