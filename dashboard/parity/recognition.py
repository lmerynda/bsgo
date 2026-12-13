"""Record HudRecognizer and MiningHudRecognizer results (test_recognition, test_mining_recognition,
and every PNG fixture frame under each profile) for tests/recognition_parity.rs.

Run from the repo root with the dashboard's Python environment:
    python dashboard/parity/recognition.py
"""
import io
import unittest

from recorder import REPO, Recorder, plain

from bsgo_offline import mining_recognition, recognition
from bsgo_offline.replay import FrameSample

OUT = REPO / "dashboard" / "tests" / "goldens" / "recognition.json"
recorder = Recorder()


def sample_image(sample):
    from PIL import Image
    if callable(getattr(sample, "to_image", None)):
        return sample.to_image().convert("RGB")
    try:
        with Image.open(sample.path) as opened:
            return opened.convert("RGB")
    except OSError:
        return None


def field(value):
    return {"value": plain(value.value), "observed_at": value.observed_at, "valid": value.valid, "reason": value.reason}


def wrap(cls, kind, config):
    original = cls.__call__

    def call(self, sample):
        recorder.depth += 1
        try:
            result = original(self, sample)
        finally:
            recorder.depth -= 1
        hud = getattr(self, "hud", self)
        mocked = "Mock" in type(hud._reader.read).__name__  # a test's stub reader: nothing to reproduce
        if recorder.depth == 0 and not mocked:
            image = sample_image(sample) if sample.layout == config(self)["profile"] else None
            recorder.calls.append({"kind": kind, "method": "__call__", "instance": -1,
                                   "image": recorder.image(image) if image is not None else None,
                                   "args": {**config(self), "layout": sample.layout, "acquired_at": sample.acquired_at},
                                   "result": {"frame_size": list(result.frame_size),
                                              "fields": {k: field(v) for k, v in result.fields.items()},
                                              "healthy": result.healthy, "reason": result.reason}})
        return result
    cls.__call__ = call


def hud_config(recognizer):
    size = recognizer.source_frame_size
    return {"profile": recognizer.profile, "source_frame_size": list(size) if size else None}


wrap(recognition.HudRecognizer, "hud", hud_config)
wrap(mining_recognition.MiningHudRecognizer, "mining", lambda recognizer: hud_config(recognizer.hud))

for pattern in ("test_recognition.py", "test_mining_recognition.py"):
    suite = unittest.TestLoader().discover(str(REPO / "tools" / "offline-bot" / "tests"), pattern=pattern)
    result = unittest.TextTestRunner(stream=io.StringIO()).run(suite)
    print(f"{pattern}: run {result.testsRun}, failures {len(result.failures)}, errors {len(result.errors)}")

recognizers = {}


def run(cls, profile, size, name, index):
    key = (cls, profile, size)
    if key not in recognizers:
        recognizers[key] = cls(profile, source_frame_size=size)
    recognizers[key](FrameSample(REPO / name, index, 1, profile, float(index)))


native, four_k = recorder.fixture_names((2560, 1440)), recorder.fixture_names((3840, 2160))
for index, name in enumerate(native):
    for profile in ("original", "restart-20261001", "largehud-20261003"):
        run(recognition.HudRecognizer, profile, None, name, index)
    if index % 10 == 0:
        run(mining_recognition.MiningHudRecognizer, "original", None, name, index)
for index, name in enumerate(four_k):
    for profile in ("original", "restart-20261001"):
        run(recognition.HudRecognizer, profile, (3840, 2160), name, index)
    run(recognition.HudRecognizer, "original", None, name, index)
recognizers[(recognition.HudRecognizer, "original", None)](FrameSample(REPO / native[0], 0, 1, "restart-20261001", 0.))
recorder.write(OUT)
