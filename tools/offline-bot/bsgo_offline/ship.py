"""The ship layer every Wingman program runs on: input with delivery checks, and readings.

One `Ship` per run. Programs (program.py) decide; the ship only does and reads:

- input: `press`, `click`, `hover`. Each waits for the game to be in front, is checked
  by the run's delivery gate, and returns when the dispatcher confirms the
  injection (or raises). Keys in `cleanup_keys` pass the gate even after a stop
  or a hull loss, so a program can always switch off what it switched on.
- readings: `latest` / `fresh` snapshots, `field`, the target `card`, the HUD
  `scale`, own `hull_ok` and `energy`, and `capture` for a fresh image.

The gate for everything else: not canceled, and a fresh image with at least
`hull_floor` of the hull (half unless the program sets its own), or the program's own
`guard` when it gives one.
"""
from collections.abc import Mapping
from pathlib import Path
import time

from . import event_log
from .manual_assist import HULL_FLOOR

HUD_LOST_SECONDS = 60.


class HudWatch:
    """Whether the game is still there: a run's own-ship hull must read within `seconds` of the
    run's first look and of its last reading (live 2026-11-24: the server dropped the connection, the game showed
    "CONNECTION LOST", and a farm waited 15 minutes on a screen with no HUD). Fog and
    explosions hide it for seconds, not a minute.

    `check(snapshot, frame)` is None while all is well, else why the run should end:
    "game_disconnected" when the frame shows the connection-lost screen, else "hud_lost"."""
    def __init__(self, seconds=None, clock=time.monotonic):
        self.seconds, self.clock = HUD_LOST_SECONDS if seconds is None else seconds, clock
        self.seen = None

    def check(self, snapshot, frame=None):
        now = self.clock()
        hull = snapshot.fields.get("hull_current") if snapshot is not None and snapshot.healthy else None
        if (hull is not None and hull.valid and hull.value is not None and hull.observed_at == snapshot.acquired_at
                and 0 <= now - snapshot.acquired_at < 2):
            self.seen = now
            return None
        if self.seen is None:
            # Unread from the first look on: the clock starts here. A run started on the CONNECTION
            # LOST screen waited for good, and so did one whose HUD went before its first look
            # (a farm's start took 0.56 s in tests, longer than the HUD lasted).
            self.seen = now
        if now - self.seen < self.seconds:
            return None
        from .dialogs import connection_lost
        try:
            image = frame() if frame is not None else None
        except Exception:
            image = None  # a capture refused (the game not in front) says nothing either way
        reason = "game_disconnected" if connection_lost(image) else "hud_lost"
        return f"{reason}: own-ship hull unread for {round(now - self.seen)} s"


class Ship:
    def __init__(self, backend, *, observe, frame, cancel_file, focused=None, focus_wait=300.,
                 delivery_timeout=1.5, on_wait=None, guard=None, hull_wait=30., hull_floor=HULL_FLOOR):
        self.backend, self.observe, self.frame = backend, observe, frame
        self.hull_wait, self.hull_floor = hull_wait, hull_floor
        self.cancel_path = Path(cancel_file).resolve()
        self.focused, self.focus_wait, self.delivery_timeout = focused, focus_wait, delivery_timeout
        self.on_wait = on_wait or (lambda reason: None)
        self.guard = guard
        self.dispatcher = None
        self.cleanup_keys = set()
        self.hud = HudWatch()
        backend.set_delivery_contract(self._allowed)

    # Readings.
    def canceled(self):
        try:
            return self.cancel_path.exists()
        except OSError:
            return True

    def game_lost(self):
        """Why the game is gone (HudWatch: "game_disconnected: ...", "hud_lost: ..."), or None."""
        try:
            snapshot = self.observe()
        except Exception:
            snapshot = None
        return self.hud.check(snapshot, self.frame)

    def latest(self):
        try:
            snapshot = self.observe()
        except Exception:
            return None
        return snapshot if snapshot is not None and snapshot.healthy else None

    def fresh(self, after, timeout=2.):
        """The first healthy snapshot captured after `after` (monotonic), or None."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            snapshot = self.latest()
            if snapshot is not None and snapshot.acquired_at > after:
                return snapshot
            time.sleep(.05)
        return None

    @staticmethod
    def field(snapshot, name):
        """A field read in this very image, or None."""
        value = snapshot.fields.get(name) if snapshot is not None else None
        return value.value if value and value.valid and value.observed_at == snapshot.acquired_at else None

    def card(self, snapshot):
        """The selected-target card ({present, current_hp, max_hp, shield_*, distance, ...}) or {}."""
        value = self.field(snapshot, "selected_target")
        return dict(value) if isinstance(value, Mapping) else {}

    def scale(self, snapshot):
        value = self.field(snapshot, "hud_scale")
        return value.get("scale") if isinstance(value, Mapping) else None

    def hull_ok(self, snapshot):
        """A live hull of at least `hull_floor` of the maximum."""
        hull, maximum = self.field(snapshot, "hull_current"), self.field(snapshot, "hull_max")
        return (type(hull) in (int, float) and type(maximum) in (int, float)
                and 0 < hull <= maximum and hull >= self.hull_floor * maximum)

    def hull_lost(self, snapshot):
        return self.field(snapshot, "hull_current") is not None and not self.hull_ok(snapshot)

    def energy(self, snapshot):
        telemetry = self.field(snapshot, "ship_telemetry")
        if not hasattr(telemetry, "get"):
            return None
        current, maximum = telemetry.get("energy_current"), telemetry.get("energy_max")
        return current / maximum if type(current) in (int, float) and type(maximum) in (int, float) and maximum else None

    def capture(self, retry_for=30.):
        """A fresh image. A failed capture is tried again every 0.5 s for `retry_for` s:
        focus may have left, or a topmost window covers the game without taking focus
        (live: "Copilot Quick View" ended a Gemino farm)."""
        until = time.monotonic() + retry_for
        failed = None
        while True:
            self.wait_focus()
            try:
                frame = self.frame()
            except Exception as exc:
                if failed is None:
                    failed = time.monotonic()
                    event_log.emit("ship", "capture_failed", error=f"{type(exc).__name__}: {exc}",
                                   retry_for=retry_for, canceled=self.canceled())
                if time.monotonic() >= until or self.canceled():
                    event_log.emit("ship", "capture_given_up", error=f"{type(exc).__name__}: {exc}",
                                   seconds=round(time.monotonic() - failed, 1), canceled=self.canceled())
                    raise
                self.on_wait("waiting_for_clear_game_window")
                time.sleep(.5)
                continue
            if failed is not None:
                event_log.emit("ship", "capture_recovered", seconds=round(time.monotonic() - failed, 1))
            return frame

    # Input.
    def _allowed(self, record):
        if record.key in self.cleanup_keys:
            return True
        if self.canceled():
            return False
        return self.guard(record) if self.guard else self.hull_ok(self.latest())

    def wait_focus(self, cleanup=False):
        """Captures and inputs need the game in front: wait for it rather than fail.

        Cleanup keys wait through a stop too and never raise: the dispatcher
        refuses, fatally, any key while another window is in front.
        """
        if self.focused is None or self.focused():
            return
        lost = time.monotonic()
        event_log.emit("ship", "focus_lost", cleanup=cleanup)
        until = lost + self.focus_wait
        while time.monotonic() < until and (cleanup or not self.canceled()):
            self.on_wait("waiting_for_game_focus")
            time.sleep(.5)
            if self.focused():
                event_log.emit("ship", "focus_regained", seconds=round(time.monotonic() - lost, 1))
                time.sleep(.5)  # let the window settle in front before capturing
                return
        event_log.emit("ship", "focus_wait_ended", seconds=round(time.monotonic() - lost, 1),
                       canceled=self.canceled(), cleanup=cleanup)
        if not self.canceled() and not cleanup:
            raise RuntimeError("game_window_not_in_front")

    def _delivered(self, first, last, label):
        deadline = time.monotonic() + self.delivery_timeout
        while time.monotonic() < deadline:
            done = {row.request_sequence: row for row in self.dispatcher.deliveries()}
            if self.dispatcher.error:
                raise RuntimeError(self.dispatcher.error)
            if first.sequence in done and last.sequence in done:
                if done[first.sequence].outcome != "injected":
                    raise RuntimeError(f"{label}_not_delivered: {done[first.sequence].outcome}")
                return done[last.sequence].at
            time.sleep(.01)
        raise RuntimeError(label + "_delivery_timeout")

    def _retried(self, send):
        """Live: one click was refused by the gate (no fresh half-hull image at that
        instant) and ended a run that had mined five rocks. Try again on a fresh
        image, twice; a stop or a real hull loss still ends it."""
        for attempt in range(3):
            try:
                return send()
            except RuntimeError as exc:
                if "skipped_dependency" not in str(exc) or self.canceled():
                    raise
                # An unread hull is waited for first (live 2026-11-22: a run started right after
                # the game restarted read no hull until the new window's HUD factor was confirmed).
                snapshot = self.hull_read(time.monotonic())
                if snapshot is not None and self.hull_lost(snapshot):
                    event_log.emit("ship", "hull_guard", hull=self.field(snapshot, "hull_current"),
                                   maximum=self.field(snapshot, "hull_max"), floor=self.hull_floor)
                    # Named, so the ending reads as the hull (a threat), not as a code fault.
                    raise RuntimeError(f"hull_below_half: {exc}") from exc
                if attempt == 2:
                    raise

    def hull_read(self, after):
        """The first fresh snapshot after `after` whose hull reads, waiting up to `hull_wait` s;
        else the last fresh one, or None."""
        deadline = time.monotonic() + self.hull_wait
        snapshot = None
        while not self.canceled():
            latest = self.fresh(after)
            if latest is not None:
                snapshot, after = latest, latest.acquired_at
                if self.field(latest, "hull_current") is not None:
                    return latest
            if time.monotonic() >= deadline:
                break
            self.on_wait("waiting_for_hull_reading")
        return snapshot

    def press(self, key, reason=None):
        """Press and release `key`; the delivery time. Cleanup keys are never retried or refused."""
        cleanup = key in self.cleanup_keys
        def send():
            self.wait_focus(cleanup=cleanup)
            down, up = self.backend.press_key(key, reason=reason or "key_" + key.lower())
            return self._delivered(down, up, key)
        return send() if cleanup else self._retried(send)

    def hover(self, x, y, reason="hover"):
        """Rest the mouse on (x, y), as for a tooltip."""
        def send():
            self.wait_focus()
            record = self.backend.move_mouse(x, y, reason=reason)
            return self._delivered(record, record, reason)
        return self._retried(send)

    def drag(self, x, y, to_x, to_y, reason, button="left"):
        """Press at (x, y), move to (to_x, to_y), release (an item into a slot)."""
        def send():
            self.wait_focus()
            record = self.backend.drag_mouse(x, y, to_x, to_y, button=button, reason=reason)
            return self._delivered(record, record, reason)
        return self._retried(send)

    def click(self, x, y, reason, button="left"):
        def send():
            self.wait_focus()
            record = self.backend.click_mouse(x, y, button=button, reason=reason)
            return self._delivered(record, record, reason)
        return self._retried(send)
