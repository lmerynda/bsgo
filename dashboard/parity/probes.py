"""Run the stationary scan, throttle and approach probes on scripted scenes, for tests/probes_parity.rs.

Each scene is a small ship model: its HUD fields come from the frame index and the throttle
keys the fake dispatcher delivered (PageUp: full, PageDown: idle, a wheel notch: reduced), so
the frames do not depend on timing. The golden keeps each scenario and what the Python probe
returned: state, reason, the delivered inputs in order and the result's evidence counts.

Run from the repo root with the dashboard's Python environment:
    python dashboard/parity/probes.py
"""
import json
import sys
import time

from recorder import REPO

sys.path.insert(0, str(REPO / "tools" / "offline-bot" / "tests"))
from support import FakeDispatcher, PixelSample, scratch_directory  # noqa: E402

from bsgo_offline.approach_probe import run_approach_probe  # noqa: E402
from bsgo_offline.recognition import RecognitionResult  # noqa: E402
from bsgo_offline.scan_probe import run_scan_probe  # noqa: E402
from bsgo_offline.state import FieldValue  # noqa: E402
from bsgo_offline.throttle_probe import run_throttle_probe  # noqa: E402

OUT = REPO / "dashboard" / "tests" / "goldens" / "probes.json"
FRAME = (2560, 1440)


class Scene:
    """Fields per frame; `events` change the scene from a frame index on."""
    def __init__(self, spec, cancel):
        self.distance = spec["distance"]
        self.hull, self.hull_max = spec.get("hull", 5005), 5005
        self.identity = "asteroid:hp:3900"
        self.speeds = {"idle": 0, "full": 40, "notch": 5, **spec.get("speeds", {})}
        self.steps = {"idle": 0, "full": 25, "notch": 5, **spec.get("steps", {})}
        self.throttle = spec.get("throttle", "idle")
        self.events = {row["frame"]: row["set"] for row in spec.get("events", ())}
        self.frame, self.cancel, self.delivered = 0, cancel, []

    def on_delivery(self, record, outcome):
        if outcome != "injected":
            return
        self.delivered.append([record.kind, record.key or record.wheel_steps])
        if record.kind == "key_down" and record.key == "PageUp":
            self.throttle = "full"
        elif record.kind == "key_down" and record.key == "PageDown":
            self.throttle = "idle"
        elif record.kind == "mouse_wheel":
            self.throttle = "notch" if record.wheel_steps > 0 else "idle"

    def values(self):
        self.frame += 1
        for key, value in self.events.get(self.frame, {}).items():
            if key == "cancel":
                self.cancel.touch()
            else:
                setattr(self, key, value)
        self.distance -= self.steps[self.throttle]
        return {"speed": self.speeds[self.throttle], "distance": self.distance, "asteroid_selected": True,
                "target_identity": self.identity, "target_portrait": (3,) * 144, "target_max_hp": 3900,
                "hull_current": self.hull, "hull_max": self.hull_max}


class Source:
    def __init__(self, scene, interval):
        self.scene, self.interval, self.sequence = scene, interval, 0

    def next_sample(self, stop):
        if stop.wait(self.interval):
            return None
        self.sequence += 1
        return PixelSample(self.sequence, time.monotonic(), self.scene.values())

    def close(self):
        pass


def recognize(sample):
    return RecognitionResult(FRAME, {name: FieldValue(value, sample.acquired_at)
                                     for name, value in sample.values.items()})


SCENARIOS = [
    {"name": "scan_recorded", "probe": "scan", "scene": {"distance": 1000}, "options": {}},
    {"name": "scan_target_changes", "probe": "scan", "scene": {"distance": 1000,
     "events": [{"frame": 2, "set": {"identity": "asteroid:hp:4100"}}]}, "options": {}},
    {"name": "scan_moving_ship", "probe": "scan", "scene": {"distance": 1000, "throttle": "notch"}, "options": {}},
    {"name": "scan_cancel_before_input", "probe": "scan", "scene": {"distance": 1000}, "options": {},
     "cancel_before": True},
    {"name": "scan_cancel_after_z", "probe": "scan", "scene": {"distance": 1000,
     "events": [{"frame": 4, "set": {"cancel": True}}]}, "options": {}},
    {"name": "throttle_calibration", "probe": "throttle", "scene": {"distance": 1000}, "options": {}},
    {"name": "throttle_transit_to_800", "probe": "throttle", "scene": {"distance": 1000}, "options": {"brake_at": 800.0}},
    {"name": "throttle_full_speed", "probe": "throttle", "scene": {"distance": 1000, "speeds": {"notch": 40}},
     "options": {}},
    {"name": "throttle_no_motion", "probe": "throttle", "scene": {"distance": 1000, "speeds": {"notch": 0},
     "steps": {"notch": 0}}, "options": {}},
    {"name": "throttle_hull_loss", "probe": "throttle", "scene": {"distance": 1000,
     "events": [{"frame": 5, "set": {"hull": 4000}}]}, "options": {}},
    {"name": "approach_single_regime", "probe": "approach", "scene": {"distance": 1400}, "options": {}},
    {"name": "approach_too_close", "probe": "approach", "scene": {"distance": 1100}, "options": {}},
    {"name": "approach_hull_loss", "probe": "approach", "scene": {"distance": 1400,
     "events": [{"frame": 6, "set": {"hull": 4000}}]}, "options": {}},
    {"name": "approach_target_changes", "probe": "approach", "scene": {"distance": 1400,
     "events": [{"frame": 6, "set": {"identity": "asteroid:hp:4100"}}]}, "options": {}},
    {"name": "approach_no_acceleration", "probe": "approach", "scene": {"distance": 1400, "speeds": {"full": 0},
     "steps": {"full": 0}}, "options": {}},
    {"name": "approach_thrust_limit", "probe": "approach", "scene": {"distance": 1400, "steps": {"full": 2.5}},
     "options": {"max_thrust_seconds": 0.6}},
    {"name": "approach_cancel_while_moving", "probe": "approach", "scene": {"distance": 1400,
     "events": [{"frame": 5, "set": {"cancel": True}}]}, "options": {}},
    {"name": "approach_two_regime", "probe": "approach", "scene": {"distance": 1600},
     "options": {"two_regime": True}},
]

INTERVAL = .1


def run(scenario, directory):
    cancel = directory / "cancel"
    scene = Scene(scenario["scene"], cancel)
    if scenario.get("cancel_before"):
        cancel.touch()

    def dispatcher(backend, journal):
        prior = backend.report_delivery

        def reported(record, outcome):
            prior(record, outcome)
            scene.on_delivery(record, outcome)
        backend.report_delivery = reported
        return FakeDispatcher(backend)
    common = dict(source_factory=lambda: Source(scene, INTERVAL), recognizer_factory=lambda: recognize,
                  dispatcher_factory=dispatcher, configuration={"scenario": scenario["name"]}, profile="largehud-20261003",
                  expected_window_id="42:17", frame_size=FRAME, scope="synthetic", cancel_file=cancel)
    options = scenario["options"]
    if scenario["probe"] == "scan":
        result = run_scan_probe(directory / "run", safe_scene_assessed=True, **common)
    elif scenario["probe"] == "throttle":
        result = run_throttle_probe(directory / "run", wheel_point=(1280, 720), wheel_steps=1,
            clear_corridor_assessed=True, aligned_heading_assessed=True, safe_stopped_scene_assessed=True,
            flight_point_assessed=True, sample_interval=5., baseline_seconds=3., stop_seconds=5.,
            travel_budget=50., brake_at=options.get("brake_at"), **common)
    elif options.get("two_regime"):
        result = run_approach_probe(directory / "run", clear_corridor_assessed=True, aligned_heading_assessed=True,
            safe_stopped_scene_assessed=True, brake_at=800, reduced_transition_at=1300, sample_interval=5,
            decision_interval=5., baseline_seconds=3., stop_seconds=5., wheel_point=(1280, 720),
            flight_point_assessed=True, **common)
    else:
        result = run_approach_probe(directory / "run", clear_corridor_assessed=True, aligned_heading_assessed=True,
            safe_stopped_scene_assessed=True, brake_at=900., baseline_seconds=3., stop_seconds=5.,
            sample_interval=INTERVAL, decision_interval=INTERVAL,
            max_thrust_seconds=options.get("max_thrust_seconds"), **common)
    return outcome(result, scene)


def outcome(result, scene):
    """What both ports must agree on; timings and journal ids are left out."""
    counted = ("baseline", "scan_requests", "acceleration_requests", "brake_requests", "transition_requests",
               "wheel_requests", "deliveries", "scan_deliveries")
    return {"state": result["state"], "reason": result["reason"], "delivered": scene.delivered,
            "complete_diagnostics": result["complete_diagnostics"], "shutdown": result["shutdown"],
            "cancel_requested": result.get("cancel_requested"), "final_stop_observed": result.get("final_stop_observed"),
            "counts": {name: len(result[name]) for name in counted if name in result},
            "keys": sorted(result)}


def main():
    rows = []
    for scenario in SCENARIOS:
        with scratch_directory() as directory:
            rows.append({**scenario, "python": run(scenario, directory)})
        print(scenario["name"], rows[-1]["python"]["state"], rows[-1]["python"]["reason"], flush=True)
    OUT.write_text(json.dumps({"interval": INTERVAL, "scenarios": rows}, indent=1) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
