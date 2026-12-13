"""Record StartupHudRecognizer and SelectedTargetReader calls (test_selected_target, test_hud_layout,
test_hud_scale, test_squad_targets, and every fixture frame at least 1000 wide, read in order by
one recognizer per frame size) for tests/startup_parity.rs.

Recognizers keep state (game state, calibrator, HUD layout monitor, their HUD scale tracker,
which several may share), so each construction is recorded with its arguments and every call
with its sample and the mining switch it read. read_selected_marker's _PHASE, which the scaled
target card reads, is recorded where tests set it.

Run from the repo root with the dashboard's Python environment:
    python dashboard/parity/startup.py
"""
import io
import time
import unittest

from recorder import REPO, Recorder, plain

from bsgo_offline import selected_scan_vision, startup_layout
from bsgo_offline.hud_scale import HudScaleTracker
from bsgo_offline.native_capture import NativeFrame, WindowGeometry
from bsgo_offline.selected_target import SelectedTargetReader

OUT = REPO / "dashboard" / "tests" / "goldens" / "startup.json"
recorder = Recorder()
trackers = {}


def tracker_index(tracker):
    return trackers.setdefault(id(tracker), (len(trackers), tracker))[0]


Recognizer = startup_layout.StartupHudRecognizer
init, call = Recognizer.__init__, Recognizer.__call__


def recorded_init(self, client_size, *, profile=startup_layout.PROFILE, mining_enabled_provider=lambda: True, hud_scale=None):
    init(self, client_size, profile=profile, mining_enabled_provider=mining_enabled_provider, hud_scale=hud_scale)
    recorder.calls.append({"kind": "startup", "method": "new", "instance": recorder.instance(self, "startup"), "image": None,
                           "args": [list(client_size)], "kwargs": {"tracker": tracker_index(self.hud_scale)}, "result": None})


def recorded_call(self, sample):
    provider, seen = self.mining_enabled_provider, []
    self.mining_enabled_provider = lambda: seen.append(provider()) or seen[-1]
    recorder.depth += 1
    try:
        result = call(self, sample)
    finally:
        recorder.depth -= 1
        self.mining_enabled_provider = provider
    assert isinstance(sample, NativeFrame), type(sample)
    recorder.calls.append({"kind": "startup", "method": "call", "instance": recorder.instance(self, "startup"),
                           "image": recorder.image(sample.to_image()), "args": [],
                           "kwargs": {"layout": sample.layout, "acquired_at": sample.acquired_at,
                                      "session_epoch": sample.session_epoch,
                                      "acquisition_sequence": sample.acquisition_sequence,
                                      "geometry": plain(sample.geometry), "source_id": sample.source_id,
                                      "mining_enabled": seen[0] is True},
                           "result": plain(result)})
    return result


Recognizer.__init__, Recognizer.__call__ = recorded_init, recorded_call
recorder.wrap_call(SelectedTargetReader, "read", "selected_target", method=True)


class Phase(dict):
    """_PHASE, recording updates made from outside read_selected_marker."""
    def update(self, *args, **kwargs):
        super().update(*args, **kwargs)
        if recorder.depth == 0:
            recorder.calls.append({"kind": "phase", "method": "update", "instance": -1, "image": None,
                                   "args": [], "kwargs": plain(dict(self)), "result": None})


selected_scan_vision._PHASE = Phase(selected_scan_vision._PHASE)

for pattern in ("test_selected_target.py", "test_hud_layout.py", "test_hud_scale.py", "test_squad_targets.py"):
    suite = unittest.TestLoader().discover(str(REPO / "tools" / "offline-bot" / "tests"), pattern=pattern)
    result = unittest.TextTestRunner(stream=io.StringIO()).run(suite)
    print(f"{pattern}: run {result.testsRun}, failures {len(result.failures)}, errors {len(result.errors)}")

from PIL import Image  # noqa: E402

selected_scan_vision._PHASE.update(last=1., size=None, box=None, missed=0)
for size, rows in sorted(recorder.frames.items()):
    if size[0] < 1000:
        continue
    reader = Recognizer(size, mining_enabled_provider=lambda: True, hud_scale=HudScaleTracker())
    for sequence, (name, _) in enumerate(rows, 1):
        with Image.open(REPO / name) as opened:
            image = opened.convert("RGB")
        reader(NativeFrame(sequence, 1, startup_layout.PROFILE, time.monotonic(), *image.size, image.tobytes(),
                           WindowGeometry(1, 2, "fixture", image.size, (0, 0))))
recorder.write(OUT)
