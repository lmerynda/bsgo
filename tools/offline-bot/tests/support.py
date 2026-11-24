"""What the tests share: a scratch directory, a game scene and its requests, fake input."""
from contextlib import contextmanager
from pathlib import Path
import shutil
from threading import Event, Lock, Thread
import time
from uuid import uuid4

from PIL import Image

from bsgo_offline.native_capture import NativeFrame, WindowGeometry
from bsgo_offline.native_input import DeliveryRecord
from bsgo_offline.recognition import RecognitionResult
from bsgo_offline.state import FieldValue, Snapshot
from bsgo_offline.trace import _io_path
import fixture_data  # noqa: F401  (restores the packed test images)


@contextmanager
def scratch_directory():
    # Inherit workspace ACL instead of TemporaryDirectory's mode0700 on Windows.
    base = Path(__file__).resolve().parent
    directory = base / ("trace-scratch-" + uuid4().hex)
    directory.mkdir()
    try:
        yield directory
    finally:
        checked = directory.resolve()
        if checked.parent != base or not checked.name.startswith("trace-scratch-"):
            raise RuntimeError("Unexpected telemetry test cleanup path")
        shutil.rmtree(_io_path(checked))


PROFILE = "largehud-20261003"


def snapshot(*, sequence=1, distance=1000, speed=0, identity="asteroid:hp:3900", at=None,
             view=1, track=1, hull=5005, hull_max=5005):
    at = time.monotonic() if at is None else at
    values = {"speed": speed, "distance": distance, "asteroid_selected": True,
        "target_identity": identity, "target_portrait": (3,) * 144, "target_max_hp": 3900,
        "hull_current": hull, "hull_max": hull_max, "view_revision": view, "selection_track_id": track}
    return Snapshot(sequence, 1, sequence, at, at, PROFILE, (4,3),
        {key: FieldValue(value, at) for key,value in values.items()}, window_id="42:17")


def request(controller, name="approach_current_target"):
    token = controller.actions_snapshot()["assessment_context"]["token"]
    return {"assessment_token": token, "supervisor_assessment": {
        "clear_corridor": True, "aligned_heading": True, "safe_stopped_scene": True,
        "flight_point": True}}


def drained(stop=True):
    return {"state": "blocked", "reason": "fixture_finished", "final_stop_observed": stop,
        "shutdown": {key: True for key in ("input_idle", "dispatcher", "recognition", "source")}}


class PixelSample:
    def __init__(self, sequence, at, values, *, epoch=1):
        self.acquisition_sequence = sequence
        self.session_epoch = epoch
        self.layout = PROFILE
        self.acquired_at = at
        self.capture_started_at = at
        self.capture_completed_at = at + .001
        self.frame_produced_at = at + .001
        self.geometry = WindowGeometry(17, 42, "fixture", (4, 3), (0, 0))
        self.width, self.height = (4, 3)
        self.rgb = bytes([sequence % 256] * 36)
        self.values = values

    def to_image(self):
        return Image.frombytes("RGB", (4, 3), self.rgb)


class FakeDispatcher:
    def __init__(self, backend, *, ignore=False, cancel_on_scan=None):
        self.backend, self.ignore = backend, ignore
        self.cancel_on_scan = cancel_on_scan
        self._stop, self._lock = Event(), Lock()
        self._thread = None
        self._deliveries = []
        self._held = set()
        self.error = None

    def start(self):
        self._thread = Thread(target=self._run, daemon=True)
        self._thread.start()

    def _run(self):
        while not self._stop.is_set():
            request = self.backend.get_action(timeout=.01)
            if request is None:
                continue
            permitted = (request.kind == "key_up" and request.key in self._held)
            permitted = permitted or self.backend.delivery_allowed(request)
            permitted = permitted and not self.ignore
            outcome = "injected" if permitted else "skipped_dependency"
            if permitted and request.kind == "key_down":
                self._held.add(request.key)
            elif permitted and request.kind == "key_up":
                self._held.discard(request.key)
                if self.cancel_on_scan:
                    self.cancel_on_scan.touch()
            record = DeliveryRecord(request.sequence, time.monotonic(), request.kind,
                outcome, 1, 1 if permitted else 0, 0)
            with self._lock:
                self._deliveries.append(record)
            self.backend.report_delivery(request, outcome)

    def deliveries(self):
        with self._lock:
            return tuple(self._deliveries)

    def stop(self, timeout):
        self._stop.set()
        self.backend.cancel(reason="fake_dispatcher_stop")
        self._thread.join(timeout)
        return not self._thread.is_alive() and not self._held


def frame():
    from test_ship_telemetry import fixture
    from bsgo_offline.startup_layout import PROFILE
    image = fixture(0)
    return NativeFrame(1, 1, PROFILE, time.monotonic(), *image.size, image.tobytes(),
        WindowGeometry(1, 2, 'numeric-only fixture', image.size, (0, 0)))


class ChatScreen:
    """A 4K game frame's chat, from real captures: the tab row as it looks, and reward lines at
    the log's place once `paid()` names them. A click on the Combat Log tab switches to it."""
    DATA = Path(__file__).parents[1] / "bsgo_offline" / "data" / "combat-log"

    def __init__(self, tab="wing", paid=lambda: ()):
        self.tab, self.paid, self.tab_clicks = tab, paid, 0

    def frame(self):
        canvas = Image.new("RGB", (3840, 2160))
        if self.tab:
            with Image.open(self.DATA / f"tabs-{self.tab}.png") as row:
                canvas.paste(row.convert("RGB"), (0, 2020))
        if self.tab != "wing":
            for index, name in enumerate(self.paid()):
                with Image.open(self.DATA / name) as line:
                    canvas.paste(line.convert("RGB"), (105, 1700 + 36 * index))
        return canvas

    def on_click(self, inner):
        """Wraps a scene's click: the tab's own point goes to the chat, the rest to the scene."""
        from bsgo_offline.combat_log import combat_log_tab_point
        def click(point):
            if tuple(point) == combat_log_tab_point(self.frame()):
                self.tab, self.tab_clicks = "combat-log", self.tab_clicks + 1
                return
            inner(point)
        return click
