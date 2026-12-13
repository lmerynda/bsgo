"""Record combat_log reader calls (test_combat_log's case that resizes captures with LANCZOS, and
every fixture frame at least 1280 wide, with and without its measured HUD factor) for
tests/combat_log_parity.rs. A call made while a test replaced the known item words with none
is marked "no_words". The other test_combat_log cases, RewardLog's among them, are ported to Rust
directly (tests/combat_log.rs).

Run from the repo root with the dashboard's Python environment:
    python dashboard/parity/combat_log.py
"""
import io
import unittest

from recorder import REPO, Recorder, plain

from bsgo_offline import combat_log
from bsgo_offline.hud_scale import detect_scale

OUT = REPO / "dashboard" / "tests" / "goldens" / "combat_log.json"
recorder = Recorder()
for name in ("read_rewards", "active_tab", "combat_log_tab_point", "rammed"):
    original = getattr(combat_log, name)

    def make(original, name):
        def call(image, scale=None):
            recorder.depth += 1
            try:
                result = original(image, scale)
            finally:
                recorder.depth -= 1
            if recorder.depth == 0:
                recorder.calls.append({"kind": "combat_log", "method": name, "instance": -1, "image": recorder.image(image),
                                       "args": [scale], "kwargs": {}, "result": plain(result),
                                       "no_words": name == "read_rewards" and not combat_log._known_words()})
            return result
        return call
    setattr(combat_log, name, make(original, name))

import sys  # noqa: E402

sys.path.insert(0, str(REPO / "tools" / "offline-bot" / "tests"))
name = "test_combat_log.OtherSizesTests.test_a_hud_at_another_factor_is_read_at_that_factor"
result = unittest.TextTestRunner(stream=io.StringIO()).run(unittest.TestLoader().loadTestsFromName(name))
print(f"{name}: run {result.testsRun}, failures {len(result.failures)}, errors {len(result.errors)}")

from PIL import Image  # noqa: E402

for size, rows in sorted(recorder.frames.items()):
    if size[0] < 1280:
        continue
    for name, _ in rows:
        with Image.open(REPO / name) as opened:
            image = opened.convert("RGB")
        scale, _ = detect_scale(image)
        for factor in {None, scale}:
            combat_log.active_tab(image, factor)
            combat_log.read_rewards(image, factor)
            combat_log.rammed(image, factor)
            combat_log.combat_log_tab_point(image, factor)
recorder.write(OUT)
