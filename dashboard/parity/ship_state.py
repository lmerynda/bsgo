"""Record ship_telemetry, stationary_scan, hud_layout, hud_calibration and game_state calls
(their Python tests plus every fixture frame) for tests/ship_state_parity.rs.

Run from the repo root with the dashboard's Python environment:
    python dashboard/parity/ship_state.py
"""
import hashlib
import io
import unittest
from collections.abc import Mapping

from recorder import REPO, Recorder

from bsgo_offline import game_state, hud_calibration, hud_layout, ship_telemetry, stationary_scan
from bsgo_offline.recognition import load_hud_reader

OUT = REPO / "dashboard" / "tests" / "goldens" / "ship_state.json"
recorder = Recorder()


def context(value):
    return None if value is None else str(value)


def canvas_digest(result):
    return None if result is None else hashlib.sha256(result.convert("RGB").tobytes()).hexdigest()[:16]


recorder.wrap(ship_telemetry.ShipTelemetryReader, "read", "ship")
recorder.wrap(ship_telemetry.ShipTelemetryReader, "read_display_bars", "ship")
recorder.wrap(stationary_scan.StationaryScanReader, "read", "stationary",
              lambda selected_asteroid=False: {"selected_asteroid": selected_asteroid})
recorder.wrap(hud_layout.HudLayoutMonitor, "update", "layout",
              lambda telemetry, *, context=None, sequence=None: {"telemetry": telemetry, "context": globals()["context"](context),
                                                                 "sequence": sequence})
recorder.wrap(game_state.GameStateReader, "read", "game_state",
              lambda *, context=None, sequence=None, observed_at=None, scales=None: {
                  "context": globals()["context"](context), "sequence": sequence, "observed_at": observed_at,
                  "scales": sorted(scales) if scales else None})

calibrator_update = hud_calibration.HudAnchorCalibrator.update


def update(self, image, *, context=None, sequence, observed_at, scales=None):
    result = calibrator_update(self, image, context=context, sequence=sequence, observed_at=observed_at, scales=scales)
    recorder.calls.append({"kind": "calibrator", "method": "update", "instance": recorder.instance(self, "calibrator"),
                           "image": recorder.image(image), "args": {"context": globals()["context"](context), "sequence": sequence,
                           "observed_at": observed_at, "scales": sorted(scales) if scales else None},
                           "result": {"canvas": canvas_digest(result), "metadata": self.metadata()}})
    return result


hud_calibration.HudAnchorCalibrator.update = update


def recorded_reset(cls, kind):
    original = cls.reset

    def reset(self, *args):
        original(self, *args)
        if recorder.depth == 0 and id(self) in recorder.instances:  # explicit resets of a used reader
            recorder.calls.append({"kind": kind, "method": "reset", "instance": recorder.instance(self, kind),
                                   "image": None, "args": {"reason": args[0] if args else None}, "result": None})
    cls.reset = reset


recorded_reset(game_state.GameStateReader, "game_state")
recorded_reset(hud_layout.HudLayoutMonitor, "layout")
verdict = hud_layout.frame_verdict


def frame_verdict(image, hull_box, telemetry):
    result = verdict(image, hull_box, telemetry)
    if recorder.depth == 0:
        recorder.calls.append({"kind": "verdict", "method": "frame_verdict", "instance": -1, "image": recorder.image(image),
                               "args": {"hull_box": list(hull_box), "telemetry": telemetry if isinstance(telemetry, Mapping) else None},
                               "result": list(result)})
    return result


hud_layout.frame_verdict = frame_verdict

for pattern in ("test_ship_telemetry.py", "test_stationary_scan.py", "test_hud_layout.py", "test_game_state.py"):
    suite = unittest.TestLoader().discover(str(REPO / "tools" / "offline-bot" / "tests"), pattern=pattern)
    result = unittest.TextTestRunner(stream=io.StringIO()).run(suite)
    print(f"{pattern}: run {result.testsRun}, failures {len(result.failures)}, errors {len(result.errors)}")

from PIL import Image  # noqa: E402

large = load_hud_reader("largehud-20261003")._large
ship = ship_telemetry.ShipTelemetryReader(large)
station = stationary_scan.StationaryScanReader(large)
hull_box = tuple(large.data["hull_box"])
for size, rows in sorted(recorder.frames.items()):
    for name, _ in rows:
        with Image.open(REPO / name) as opened:
            image = opened.convert("RGB")
        if size == (2560, 1440):
            ship.read(image)
            station.read(image, selected_asteroid=True)
            hud_layout.frame_verdict(image, hull_box, {})
        elif size[0] >= 1000:
            reader = game_state.GameStateReader(large)
            for sequence in (1, 2, 3):
                reader.read(image, context="fixture", sequence=sequence, observed_at=sequence * .5)
            calibrator = hud_calibration.HudAnchorCalibrator(large)
            calibrator.update(image, context="fixture", sequence=1, observed_at=.5)
recorder.write(OUT)
