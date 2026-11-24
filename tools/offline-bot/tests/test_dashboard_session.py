"""The dashboard's game session as it runs live: a stalled window capture must not end it,
nor stop the routine running in it. The game side (captures, the routine's body) is faked."""
from threading import Event, Thread
import time
import unittest

from bsgo_offline import event_log
from bsgo_offline.manual_assist_session import run_manual_assist_session
from bsgo_offline.recognition import RecognitionResult
from bsgo_offline.replay import FrameSample
from bsgo_offline.state import FieldValue
from support import scratch_directory

DRAINED = {key: True for key in ("input_idle", "dispatcher", "recognition", "source")}


class Capture:
    """Window capture: a frame every 50 ms, except that the next `failures` captures raise the
    way the live capture did ("timed out waiting for a fresh game frame")."""
    def __init__(self, failures):
        self.builds, self.failures, self.sequence = 0, failures, 0

    def factory(self):
        self.builds += 1
        capture = self
        class Source:
            def next_sample(self, stop_event):
                if stop_event.wait(.05):
                    return None
                if capture.failures > 0:
                    capture.failures -= 1
                    raise RuntimeError("NativeCaptureError: Window capture timed out waiting for a fresh game frame")
                capture.sequence += 1
                return FrameSample("frame.png", capture.sequence, 1, "test", time.monotonic(), "test", "42:17")
            def close(self):
                pass
        return Source()


def recognizer(sample):
    return RecognitionResult((4, 3), {"hull_current": FieldValue(5005, sample.acquired_at),
                                      "hull_max": FieldValue(5005, sample.acquired_at)})


class Farm:
    """A farm run that goes on until its stop request."""
    supports_spectris_farm = True

    def __init__(self):
        self.started, self.stopped_by = Event(), None

    def __call__(self, name, *, cancel_file, on_delivery, **_):
        on_delivery(None, "injected")
        self.started.set()
        while not cancel_file.exists():
            time.sleep(.01)
        self.stopped_by = cancel_file.read_text(encoding="utf-8")
        return {"state": "recorded", "reason": "stopped", "shutdown": DRAINED}


class SessionTests(unittest.TestCase):
    def session(self, directory, capture, farm, *, grace, until):
        cancel = directory / "session-stop.request"
        controllers = []
        def ready(controller, server):
            controllers.append(controller)
        ended = Event()
        def stop_later():
            until(controllers, ended)
            if not ended.is_set():
                cancel.write_text("explicit dashboard shutdown", encoding="utf-8")
        stopper = Thread(target=stop_later, daemon=True)
        stopper.start()
        try:
            return run_manual_assist_session(directory / "session", source_factory=capture.factory,
                recognizer_factory=lambda: recognizer, runner=farm, configuration={}, pause_file=None,
                cancel_file=cancel, actions_paused=False, on_ready=ready, synthetic=True,
                shutdown_timeout=5., capture_grace=grace)
        finally:
            ended.set()
            stopper.join(10)

    def test_a_stalled_capture_is_rebuilt_and_the_running_farm_goes_on(self):
        # Live 2026-11-24 02:49: one 4 s capture stall ended the session, its closing stopped the
        # Bonamist farm, and every start then read controller_closed.
        with scratch_directory() as directory:
            event_log.start(directory / "events.jsonl")
            self.addCleanup(event_log.stop)
            capture, farm = Capture(failures=0), Farm()
            seen = {}
            def until(controllers, ended):
                while not controllers:
                    time.sleep(.01)
                controller = controllers[0]
                controller.start_action("spectris_farm", {"targets": ["Drones"]})
                farm.started.wait(3)
                capture.failures = 3   # about 3 s of nothing, as live
                sequence = capture.sequence
                deadline = time.monotonic() + 8
                while capture.sequence < sequence + 3 and time.monotonic() < deadline:
                    time.sleep(.02)
                seen.update(owner=controller.actions_snapshot()["ownership"]["owner"],
                            control=controller.action_control_snapshot()["pause_reason"])
            report = self.session(directory, capture, farm, grace=30., until=until)
            self.assertEqual(seen, {"owner": "spectris_farm", "control": None})
            self.assertEqual(report["result"]["reason"], "session_cancel_requested")
            self.assertEqual(farm.stopped_by, "auto stop: dashboard closing: session ended: session_cancel_requested")
            kinds = [row["kind"] for row in event_log.read(directory / "events.jsonl")]
            self.assertLess(kinds.index("capture_stalled"), kinds.index("capture_recovered"))
            self.assertLess(kinds.index("capture_recovered"), kinds.index("session_cancel_requested"))
            self.assertLess(kinds.index("session_cancel_requested"), kinds.index("controller_closed"))

    def test_a_capture_that_never_comes_back_still_ends_the_session(self):
        with scratch_directory() as directory:
            capture, farm = Capture(failures=10 ** 6), Farm()
            report = self.session(directory, capture, farm, grace=.5, until=lambda controllers, ended: ended.wait(10))
            self.assertIn("Window capture timed out", report["result"]["reason"])
            self.assertGreater(capture.builds, 1)


if __name__ == "__main__":
    unittest.main()
