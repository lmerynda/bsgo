"""Existing guarded probes composed as Manual building blocks, not a mission."""
import json
import time
from pathlib import Path

from .approach_probe import run_approach_probe
from .artifacts import plain
from .diagnostics import DiagnosticRun
from .input import RecordingInputBackend
from .manual_assist import same_target, target_reading
from .recognition import RecognitionResult, RecognitionWorker
from .scan_probe import run_scan_probe
from .state import FieldValue, SnapshotStore
from .throttle_probe import run_throttle_probe


class DeliveryGatedBackend:
    """Keep the probe's delivery contract; additionally enforce the session stop."""
    def __init__(self, backend, may_deliver, on_delivery):
        self.backend, self.may_deliver, self.on_delivery = backend, may_deliver, on_delivery

    def __getattr__(self, name):
        return getattr(self.backend, name)

    def delivery_allowed(self, record):
        # Reserved stop/release cleanup must remain possible after cancellation.
        cleanup = dict(record.metadata).get("cleanup") is True
        return (cleanup or self.may_deliver()) and self.backend.delivery_allowed(record)

    def report_delivery(self, record, outcome):
        self.backend.report_delivery(record, outcome)
        self.on_delivery(record, outcome)


class PinnedRecognizer:
    """Reject changed target/hull before an existing probe can authorize input.

    A restarted capture has its own epoch. Window/layout/geometry remain pinned
    externally; identity, portrait, HP and optional stopped range are checked on
    every new image, without pretending the HP signature is a world identity.
    """
    def __init__(self, recognizer, target, *, baseline_distance=None, for_scan=False):
        self.recognizer, self.target = recognizer, target
        self.baseline_distance = baseline_distance
        self.images = 0
        self.for_scan = for_scan

    def __call__(self, sample):
        result = self.recognizer(sample)
        fields = dict(result.fields)
        reason = None
        geometry = getattr(sample, "geometry", None)
        window = f"{geometry.pid}:{geometry.hwnd}" if geometry else getattr(sample, "window_id", None)
        expected = self.target["context"]
        if self.for_scan:
            from .state import Snapshot
            from .stationary_scan import stationary_scan_values
            scanner_snapshot = Snapshot(sample.acquisition_sequence, sample.session_epoch,
                sample.acquisition_sequence, sample.acquired_at, time.monotonic(), sample.layout,
                result.frame_size, fields, result.healthy, result.reason, window_id=window)
            scanner = stationary_scan_values(scanner_snapshot, time.monotonic())
            if scanner:
                for name in ('hull_current','hull_max','target_identity','target_max_hp'):
                    if name in scanner and (not fields.get(name) or not fields[name].valid):
                        fields[name] = FieldValue(scanner[name], sample.acquired_at)
        if (window != expected["window_id"] or sample.layout != expected["layout"]
                or tuple(result.frame_size) != tuple(expected["frame_size"])):
            return RecognitionResult(result.frame_size,
                {name: FieldValue(None, sample.acquired_at, False, "pinned_capture_geometry_changed")
                 for name in fields}, False, "pinned_capture_geometry_changed")
        for name in ("target_identity", "target_portrait", "target_max_hp", "hull_current", "hull_max"):
            field = fields.get(name)
            if not field or not field.valid or field.observed_at != sample.acquired_at:
                reason = "pinned_target_field_unknown:" + name
                break
        if not reason:
            if (fields["target_identity"].value != self.target["target_identity"]
                    or fields["target_max_hp"].value != self.target["target_max_hp"]
                    or fields["hull_max"].value != self.target["hull_max"]
                    or fields["hull_current"].value != fields["hull_max"].value
                    or len(fields["target_portrait"].value) != 144
                    or sum(abs(a-b) for a,b in zip(fields["target_portrait"].value,
                                self.target["target_portrait"])) / 144 > .75):
                reason = "pinned_target_or_full_hull_changed"
        if not reason and self.images < 2 and self.baseline_distance is not None:
            distance = fields.get("distance")
            if (not distance or not distance.valid or distance.observed_at != sample.acquired_at
                    or abs(distance.value - self.baseline_distance) > 5):
                reason = "new_leg_stopped_range_not_continuous"
        self.images += 1
        if reason:
            return RecognitionResult(result.frame_size,
                {name: field if name == "speed" else FieldValue(None, sample.acquired_at, False, reason)
                 for name, field in fields.items()}, result.healthy, reason)
        return result


class GuardedManualRoutines:
    @property
    def supports_visible_scan(self):
        # 2560 x 1440 or a larger 16:9 client (full-screen 4K), read at its HUD scale.
        width, height = self.frame_size
        return width >= 2560 and width * 9 == height * 16

    @property
    def supports_npc_fight(self):
        # Any size: Auto-fight reads the HUD at its measured factor and does
        # nothing while the squad panel is unreadable.
        return True

    @property
    def supports_ship_change(self):
        return True

    @property
    def supports_travel(self):
        return True

    @property
    def supports_ui_probe(self):
        return True

    @property
    def supports_gear_change(self):
        return True

    @property
    def supports_auto_mine(self):
        # Its scan passes are the visible scan's.
        return self.supports_visible_scan

    @property
    def supports_spectris_farm(self):
        # Any size: slots, markers and the card are read at the measured HUD factor.
        return True

    def __init__(self, *, source_factory, recognizer_factory, dispatcher_factory,
                 profile, window_id, frame_size, configuration=None, scope="native",
                 wheel_point=None, flight_point_assessed=False, sample_seconds=5.,
                 snapshot_provider=None, clock=time.monotonic, stats_db=None):
        if scope not in ("native", "synthetic") or sample_seconds != 5:
            raise ValueError("guarded_manual_approach_requires_five_second_checks")
        self.source_factory, self.recognizer_factory = source_factory, recognizer_factory
        self.dispatcher_factory = dispatcher_factory
        self.profile, self.window_id, self.frame_size = profile, window_id, tuple(frame_size)
        self.configuration, self.scope = configuration or {}, scope
        self.wheel_point, self.flight_point_assessed = wheel_point, flight_point_assessed
        self.sample_seconds, self.snapshot_provider, self.clock = sample_seconds, snapshot_provider, clock
        self.stats_db = stats_db  # SQLite history (stats.py) each finished run is loaded into

    def __call__(self, name, **kwargs):
        result, error = None, None
        try:
            result = self._run(name, **kwargs)
            return result
        except Exception as exc:
            error = f"{type(exc).__name__}: {exc}"
            raise
        finally:
            self._record_stop(kwargs["output"], kwargs["cancel_file"], result, error)
            if self.stats_db:
                try:
                    from .stats import ingest
                    ingest(kwargs["output"], self.stats_db)
                except Exception:
                    pass  # the history is a reading only: never fails a run

    @staticmethod
    def _record_stop(output, cancel_file, result, error):
        """stop.json in the run folder: manual or auto, who stopped it and the concrete cause
        (event_log.classify), for the history's runs (stats.py)."""
        from . import event_log
        try:
            text = Path(cancel_file).read_text(encoding="utf-8").strip() or None
        except OSError:
            text = None
        reason = error or (result or {}).get("reason")
        stop, cause = event_log.classify(text, reason)
        try:
            Path(output).mkdir(parents=True, exist_ok=True)
            (Path(output) / "stop.json").write_text(json.dumps(
                {"stop": stop, "stopped_by": text, "cause": cause, "reason": reason}), encoding="utf-8")
        except OSError:
            pass  # a reading only: never fails a run

    def _run(self, name, *, output, cancel_file, expected_target, assessment,
             on_progress, on_delivery, may_deliver):
        output = Path(output)
        # The auto-repair switch sits beside the runs (as the mining resources): read on every check.
        from .auto_repair import SETTING_FILE, RepairSetting
        repair_enabled = RepairSetting(output.parent / SETTING_FILE).get
        from .ammo_restock import SETTING_FILE as RESTOCK_FILE, RestockSetting
        restock_enabled = RestockSetting(output.parent / RESTOCK_FILE).get
        legs = []
        def dispatcher(backend, journal):
            return self.dispatcher_factory(DeliveryGatedBackend(backend, may_deliver, on_delivery), journal)
        if name == "scan_flying":
            from .flying_scan import run_flying_scan
            on_progress(output)
            result = run_flying_scan(output, dispatcher_factory=dispatcher, configuration=self.configuration,
                profile=self.profile, frame_size=self.frame_size, cancel_file=cancel_file, scope=self.scope,
                observe=self.snapshot_provider, expected_target=expected_target)
            return {**result, "manual_assist": True, "routine": name}
        def scan_view(path, stop_when=None, **options):
            from .visible_scan_probe import run_visible_scan_pass
            # Frames every .2 s: the pass waits on the game, not on its own captures.
            return run_visible_scan_pass(path, stop_when=stop_when, **options,
                source_factory=lambda: self.source_factory(.2),
                recognizer_factory=self.recognizer_factory, dispatcher_factory=dispatcher,
                profile=self.profile, expected_window_id=self.window_id, frame_size=self.frame_size,
                expected_scene=expected_target, configuration=self.configuration, scope=self.scope,
                safe_scene_assessed=name == 'auto_mine' or assessment.get('safe_stopped_scene') is True,
                cancel_file=cancel_file)  # Auto-mine: no ticks; each pass still refuses a moving or half-hull view
        def frame(cover_wait=120.):
            """One fresh capture (headings, scanned rocks); a pass's own source is closed by now.
            A game window that is covered or not in front is waited out, brought back to the front,
            for up to `cover_wait` s: live (2026-11-29) Auto-fight ended four times in 25 min on a
            Windows notification toast ('New notification', 'PopupHost') over a corner, or a lost focus."""
            from threading import Event
            from .native_capture import NativeCaptureError
            until = time.monotonic() + cover_wait
            while True:
                source = self.source_factory(.5)
                try:
                    sample = source.next_sample(Event())
                    return sample.to_image() if sample is not None else None
                except NativeCaptureError as exc:
                    covered = "occluded" in str(exc) or "not foreground" in str(exc)
                    if not covered or time.monotonic() >= until or Path(cancel_file).exists():
                        raise
                    from . import event_log
                    event_log.emit("routine", "game_window_covered", reason=str(exc))
                finally:
                    source.close()
                if self.scope == "native":
                    self._game_in_front()
                time.sleep(1.)
        if name == "npc_fight":
            from .loadout import FARM_GUN_SLOTS, FARM_RANGE, FARM_ROCKET_SLOTS
            from .npc_fight import run_npc_fight
            fight = output / "npc_fight"
            on_progress(fight)
            guns = {"on": False}
            def fight_dispatcher(backend, journal):
                # Stop/pause still let the presses that turn weapons back off through.
                return self.dispatcher_factory(DeliveryGatedBackend(backend,
                    lambda: may_deliver() or guns["on"], on_delivery), journal)
            return run_npc_fight(fight, dispatcher_factory=fight_dispatcher, configuration=self.configuration,
                profile=self.profile, frame_size=self.frame_size, cancel_file=cancel_file, scope=self.scope,
                guns_state=guns, observe=self.snapshot_provider, repair_enabled=repair_enabled,
                frame=frame, gun_slots=FARM_GUN_SLOTS, rocket_slots=FARM_ROCKET_SLOTS,
                max_range=FARM_RANGE, stats_directory=getattr(self, "stats_directory", None),
                focused=self._game_in_front if self.scope == "native" else None)
        if name == "spectris_farm":
            from .loadout import (FARM_GUN_SLOTS, FARM_RANGE, FARM_ROCKET_DAMAGE, FARM_ROCKET_RELOAD,
                                  FARM_ROCKET_SLOTS)
            from .spectris_farm import run_spectris_farm
            # Drones only (Gemino's blue NPCs): each gets the salvos its HP needs, then the next one.
            salvo = {"salvos": "Platforms" not in (assessment.get("targets") or ()),
                     "salvo_damage": FARM_ROCKET_DAMAGE, "reload": FARM_ROCKET_RELOAD}
            slots = {"laser_slots": FARM_GUN_SLOTS, "rocket_slots": FARM_ROCKET_SLOTS}
            on_progress(output / "spectris_farm")
            targets = assessment.get("targets") or ()
            limit = {"drone_max_hp": assessment["max_hp"]} if assessment.get("max_hp") else {}
            if assessment.get("platform_hp"):
                limit["platform_hp"] = assessment["platform_hp"]
            if assessment.get("all_rockets"):
                limit["all_rockets"] = True
            return run_spectris_farm(output, platforms="Platforms" in targets, drones="Drones" in targets,
                prey=assessment.get("prey", "yellow"), **limit, **slots, **salvo, repair_enabled=repair_enabled,
                restock_enabled=restock_enabled,
                rocket_range=FARM_RANGE,
                dispatcher_factory=dispatcher, observe=self.snapshot_provider,
                frame=frame, configuration=self.configuration, profile=self.profile, frame_size=self.frame_size,
                cancel_file=cancel_file, scope=self.scope,
                focused=self._game_in_front if self.scope == "native" else None)
        if name == "ship_change":
            from .ship_change import run_ship_change
            on_progress(output / "ship_change")
            return run_ship_change(output, assessment["ship"], undock=assessment.get("undock", True), dispatcher_factory=dispatcher,
                observe=self.snapshot_provider, frame=frame, configuration=self.configuration,
                profile=self.profile, frame_size=self.frame_size, cancel_file=cancel_file, scope=self.scope,
                focused=self._game_in_front if self.scope == "native" else None)
        if name == "gear_change":
            from .gear import run_gear_change
            on_progress(output / "gear_change")
            return run_gear_change(output, assessment["ship"], assessment["ops"], dispatcher_factory=dispatcher,
                observe=self.snapshot_provider, frame=frame, configuration=self.configuration,
                profile=self.profile, frame_size=self.frame_size, cancel_file=cancel_file, scope=self.scope,
                focused=self._game_in_front if self.scope == "native" else None)
        if name == "ui_probe":
            from .ui_probe import run_ui_probe
            on_progress(output / "ui_probe")
            return run_ui_probe(output, assessment["steps"], dispatcher_factory=dispatcher,
                observe=self.snapshot_provider, frame=frame, configuration=self.configuration,
                profile=self.profile, frame_size=self.frame_size, cancel_file=cancel_file, scope=self.scope,
                focused=self._game_in_front if self.scope == "native" else None)
        if name == "travel":
            from .travel import run_travel
            on_progress(output / "travel")
            return run_travel(output, assessment["sector"], dispatcher_factory=dispatcher,
                observe=self.snapshot_provider, frame=frame, configuration=self.configuration,
                profile=self.profile, frame_size=self.frame_size, cancel_file=cancel_file, scope=self.scope,
                focused=self._game_in_front if self.scope == "native" else None)
        if name == "scan_field":
            from .field_scan import run_field_scan
            on_progress(output / "moves")
            moving = {"on": False}
            def move_dispatcher(backend, journal):
                # Stop/pause still let the PageDown that ends a move through.
                return self.dispatcher_factory(DeliveryGatedBackend(backend,
                    lambda: may_deliver() or moving["on"], on_delivery), journal)
            return run_field_scan(output, pass_runner=scan_view, dispatcher_factory=move_dispatcher,
                observe=self.snapshot_provider, configuration=self.configuration, profile=self.profile,
                frame_size=self.frame_size, cancel_file=cancel_file, scope=self.scope, moving_state=moving,
                frame=frame, focused=self._game_in_front if self.scope == "native" else None)
        if name == "auto_mine":
            from .loadout import MINE_FIRE_FROM, MINE_FIRE_ON, MINE_LASER_SLOTS, MINE_STOP_AT
            from .mining import run_mining
            on_progress(output / "mining")
            guns, moving = {"on": False}, {"on": False}
            def mining_dispatcher(backend, journal):
                # Stop/pause still let G off and the PageDown that ends an approach through.
                return self.dispatcher_factory(DeliveryGatedBackend(backend,
                    lambda: may_deliver() or guns["on"] or moving["on"], on_delivery), journal)
            return run_mining(output, resources=assessment.get("resources") or (), dispatcher_factory=mining_dispatcher,
                observe=self.snapshot_provider, frame=frame, pass_runner=scan_view,
                configuration=self.configuration, profile=self.profile, frame_size=self.frame_size,
                cancel_file=cancel_file, scope=self.scope, weapons_state=guns, moving_state=moving,
                fire_from=MINE_FIRE_FROM, fire_on=MINE_FIRE_ON, stop_at=MINE_STOP_AT, laser_slots=MINE_LASER_SLOTS, brake_at=1000., cruise_speed=15.,
                focused=self._game_in_front if self.scope == "native" else None)
        if name == "scan_nearby_unscanned":
            from .visible_scan_probe import run_visible_scan_pass
            on_progress(output)
            return run_visible_scan_pass(output, source_factory=lambda: self.source_factory(.5),
                recognizer_factory=self.recognizer_factory, dispatcher_factory=dispatcher,
                profile=self.profile, expected_window_id=self.window_id, frame_size=self.frame_size,
                expected_scene=expected_target, configuration=self.configuration, scope=self.scope,
                safe_scene_assessed=assessment.get('safe_stopped_scene') is True, cancel_file=cancel_file)
        def common(directory, interval, baseline_distance):
            on_progress(directory)
            return {"source_factory": lambda: self.source_factory(interval),
                "recognizer_factory": lambda: PinnedRecognizer(self.recognizer_factory(), expected_target,
                                                               baseline_distance=baseline_distance, for_scan=name=='scan_selected'),
                "dispatcher_factory": dispatcher,
                "configuration": {**self.configuration, "manual_assist": True,
                    "selected_target_pin": {key: plain(expected_target[key]) for key in
                        ("context", "sequence", "acquired_at", "target_identity", "target_max_hp")},
                    "supervisor_assessment": assessment},
                "profile": self.profile, "frame_size": self.frame_size,
                "expected_window_id": self.window_id, "scope": self.scope,
                "cancel_file": cancel_file}
        if name == "scan_selected":
            result = run_scan_probe(output.with_name(output.name + "-scan"),
                **common(output.with_name(output.name + "-scan"), .5, expected_target["distance"]),
                safe_scene_assessed=assessment.get("safe_stopped_scene") is True)
            return {**result, "manual_assist": True, "routine": name}
        if name != "approach_current_target":
            return {"state": "blocked", "reason": "nearby_target_discovery_not_available",
                    "shutdown": {key: True for key in ("input_idle", "dispatcher", "recognition", "source")}}
        if expected_target["distance"] <= 800:
            path = output.with_name(output.name + "-stopped-verification")
            on_progress(path)
            return self._verify_already_stopped(path, cancel_file, expected_target, may_deliver)
        if (self.wheel_point is None or len(self.wheel_point) != 2
                or any(type(value) is not int for value in self.wheel_point)
                or not 0 <= self.wheel_point[0] < self.frame_size[0]
                or not 0 <= self.wheel_point[1] < self.frame_size[1]
                or assessment.get("flight_point") is not True):
            return {"state": "blocked", "reason": "assessed_reduced_speed_wheel_point_required",
                    "shutdown": {key: True for key in ("input_idle", "dispatcher", "recognition", "source")}}
        stopped_distance = expected_target["distance"]
        if stopped_distance >= 1550:
            path = output.with_name(output.name + "-cruise")
            cruise = run_approach_probe(path, **common(path, 5., stopped_distance),
                clear_corridor_assessed=assessment.get("clear_corridor") is True,
                aligned_heading_assessed=assessment.get("aligned_heading") is True,
                safe_stopped_scene_assessed=assessment.get("safe_stopped_scene") is True,
                brake_at=1300., max_thrust_seconds=None, sample_interval=5., decision_interval=5.,
                baseline_seconds=12., stop_seconds=35.)
            legs.append(cruise)
            if cruise["state"] != "proved" or not cruise.get("final_stop_observed"):
                return self._result(legs, "blocked", cruise["reason"])
            stopped_distance = cruise["final_stop_distance"]
            # Do not carry target identity across a new capture merely because
            # a previous probe returned success. Its next baseline is range-
            # pinned too; cancellation blocks the next leg before any input.
            if not may_deliver() or Path(cancel_file).exists():
                return self._result(legs, "blocked", "canceled_between_approach_legs")
        if stopped_distance <= 800:
            return self._result(legs, "recorded", "already_in_range_after_cruise")
        path = output.with_name(output.name + "-slow")
        slow = run_throttle_probe(path, **common(path, 5., stopped_distance),
            wheel_point=self.wheel_point, wheel_steps=1,
            clear_corridor_assessed=assessment.get("clear_corridor") is True,
            aligned_heading_assessed=assessment.get("aligned_heading") is True,
            safe_stopped_scene_assessed=assessment.get("safe_stopped_scene") is True,
            flight_point_assessed=assessment.get("flight_point") is True,
            sample_interval=5., baseline_seconds=12., stop_seconds=35., brake_at=800.)
        legs.append(slow)
        return self._result(legs, slow["state"], slow["reason"])

    def close_map(self, settle=2.):
        """Close the galaxy map when it is up: N, else Escape, each checked on a fresh capture.
        With the map over the HUD nothing reads, so no routine can start (live: Auto-mine's
        closing N was refused and the map stayed up). Nothing is pressed when no map shows."""
        from threading import Event
        from .galaxy_map import map_shown
        def capture():
            source = self.source_factory(.5)
            try:
                sample = source.next_sample(Event())
                return sample.to_image() if sample is not None else None
            finally:
                source.close()
        if not map_shown(capture()):
            return {"accepted": True, "reason": "map_not_open"}
        width, height = self.frame_size
        for key in ("N", "Escape"):
            backend = RecordingInputBackend(session_id="manual-close-map", layout_id=self.profile,
                                            width=width, height=height, record_capacity=8)
            dispatcher = self.dispatcher_factory(backend, None)
            backend.press_key(key, reason="manual_close_map")
            try:
                delivered = [dispatcher.dispatch(record) for record in backend.drain()]
            finally:
                dispatcher.stop()
            if not all(row.outcome == "injected" for row in delivered):
                return {"accepted": False, "reason": "close_map_key_not_delivered", "key": key}
            time.sleep(settle)
            if not map_shown(capture()):
                return {"accepted": True, "reason": "map_closed", "key": key}
        return {"accepted": False, "reason": "map_still_open"}

    def stop_movement(self):
        width, height = self.frame_size
        backend = RecordingInputBackend(session_id="manual-stop-movement", layout_id=self.profile,
                                        width=width, height=height, record_capacity=8)
        dispatcher = self.dispatcher_factory(backend, None)
        backend.press_key("PageDown", reason="manual_stop_movement")
        try:
            delivered = [dispatcher.dispatch(record) for record in backend.drain()]
        finally:
            released = dispatcher.stop()
        accepted = released and len(delivered) == 2 and all(row.outcome == "injected" for row in delivered)
        return {"accepted": accepted,
                "reason": "stop_movement_sent" if accepted else "stop_movement_key_not_delivered"}

    def _game_in_front(self):
        """Whether the game window (window_id "pid:hwnd") is the foreground window; when it is
        not, bring it back (at most every 2 s) and say whether that worked. The user: "the app
        should be bringing focus on when it is lost" (live, Auto-fight ended on a lost focus)."""
        import ctypes
        try:
            user32, hwnd = ctypes.windll.user32, int(str(self.window_id).split(":")[1])
        except (AttributeError, IndexError, ValueError, OSError):
            return False
        if user32.GetForegroundWindow() == hwnd:
            return True
        now = time.monotonic()
        if now - getattr(self, "_refocused_at", 0.) < 2.:
            return False
        self._refocused_at = now
        # A synthetic Alt tap lets a background process take the foreground (as `wingman focus`).
        user32.keybd_event(0x12, 0, 0, 0)
        user32.keybd_event(0x12, 0, 2, 0)
        user32.SetForegroundWindow(hwnd)
        time.sleep(.3)
        return user32.GetForegroundWindow() == hwnd

    # Open space between the top bar and the bottom HUD, clear of the side panels: a left click
    # there selects at most a rock or ship. Fractions of the client, as the HUD is not involved.
    FORWARD_SPOTS = ((.5, .22), (.38, .28), (.62, .28), (.3, .4), (.7, .4))

    def bring_game_forward(self, stop, wait=120.):
        """Get the game in front after a Windows interruption, for up to `wait` s (`stop`, an Event,
        ends it early): the Alt + SetForegroundWindow step, else a left click on the first of
        FORWARD_SPOTS that Windows says is the game window itself (never on a popup or another
        app). The user (2026-11-29): a pop-up, usually bottom left, took the game out of the front."""
        import ctypes
        from ctypes import wintypes
        if self.scope != "native":
            return True
        try:
            user32, hwnd = ctypes.windll.user32, int(str(self.window_id).split(":")[1])
        except (AttributeError, IndexError, ValueError, OSError):
            return False
        from . import event_log
        user32.WindowFromPoint.argtypes = (wintypes.POINT,)
        user32.WindowFromPoint.restype = wintypes.HWND
        user32.GetAncestor.argtypes = (wintypes.HWND, wintypes.UINT)
        user32.GetAncestor.restype = wintypes.HWND
        until = time.monotonic() + wait
        while not stop.is_set() and time.monotonic() < until:
            if self._game_in_front():
                return True
            rect, origin = wintypes.RECT(), wintypes.POINT(0, 0)
            if user32.GetClientRect(hwnd, ctypes.byref(rect)) and user32.ClientToScreen(hwnd, ctypes.byref(origin)):
                for fx, fy in self.FORWARD_SPOTS:
                    point = wintypes.POINT(origin.x + int(rect.right * fx), origin.y + int(rect.bottom * fy))
                    if user32.GetAncestor(user32.WindowFromPoint(point), 2) != hwnd:  # GA_ROOT
                        continue
                    user32.SetCursorPos(point.x, point.y)
                    time.sleep(.1)
                    user32.mouse_event(0x2, 0, 0, 0, 0)  # left down
                    time.sleep(.05)
                    user32.mouse_event(0x4, 0, 0, 0, 0)  # left up
                    time.sleep(.5)
                    in_front = user32.GetForegroundWindow() == hwnd
                    event_log.emit("routine", "game_clicked_forward", spot=[fx, fy], in_front=in_front)
                    if in_front:
                        return True
                    break
            stop.wait(2.)
        return False

    @staticmethod
    def _result(legs, state, reason):
        shutdown_names = {key for leg in legs for key in leg.get("shutdown", {})}
        shutdown = {name: all(leg["shutdown"][name] is True for leg in legs if name in leg.get("shutdown", {}))
                    for name in shutdown_names}
        return {"state": state, "reason": reason, "legs": legs, "shutdown": shutdown,
            "complete_diagnostics": all(leg.get("complete_diagnostics") is True for leg in legs),
            "final_stop_observed": legs[-1].get("final_stop_observed", False) if legs else False,
            "final_stop_distance": legs[-1].get("final_stop_distance") if legs else None,
            "mining_ready": False,
            "native_composed_approach_acceptance": "pending"}

    def _verify_already_stopped(self, path, cancel_file, target, may_deliver):
        """Two newly acquired, consistent zero images; no input object exists."""
        diagnostic = DiagnosticRun(path, mode=self.scope + "_manual_stopped_verification",
            configuration={**self.configuration, "maximum_image_age": 2.,
                "input_disabled": True, "manual_assist": True}, max_frames=8)
        store = SnapshotStore()
        source = worker = None
        rows = []
        reason, error = "stopped_verification_timeout", None
        shutdown = {"input_idle": True, "dispatcher": True}
        try:
            source = self.source_factory(.5)
            worker = RecognitionWorker(source, PinnedRecognizer(self.recognizer_factory(), target,
                baseline_distance=target["distance"]), store, diagnostics=diagnostic)
            diagnostic.attach(worker=worker, store=store, coordinator=None, backend=None)
            diagnostic.update_execution(phase="baseline", processing="verifying two fresh stopped images",
                waiting_for="unchanged selected target, full hull and zero speed",
                expected_next_step="report already in range without requesting any input")
            worker.start()
            deadline, sequence, first = self.clock() + 3., 0, None
            while self.clock() < deadline:
                if not may_deliver() or Path(cancel_file).exists():
                    reason = "canceled_before_stopped_verification"
                    break
                snapshot = store.wait_for_sequence(sequence, .05)
                if snapshot is not None:
                    sequence = snapshot.sequence
                    reading, invalid = target_reading(snapshot, self.clock())
                    if invalid:
                        reason = invalid
                        break
                    if reading["distance"] > 800 or abs(reading["distance"] - target["distance"]) > 5:
                        reason = "stopped_range_not_continuous_or_outside_800"
                        break
                    # Capture epoch is new, but two verification images must
                    # share their own context and increasing acquisition times.
                    if first and (not same_target(first, reading)
                            or reading["acquired_at"] <= first["acquired_at"]):
                        reason = "stopped_images_not_consistent"
                        break
                    first = reading
                    rows.append({"sequence": sequence, "acquired_at": snapshot.acquired_at,
                                 "distance": reading["distance"], "speed": 0})
                    if len(rows) == 2:
                        reason = "already_in_range"
                        break
                if worker.end_reason:
                    reason = worker.error or worker.end_reason
                    break
        except Exception as exc:
            error = f"{type(exc).__name__}: {exc}"
            reason = error
        finally:
            if worker:
                worker.stop()
            shutdown["recognition"] = worker.join(2.) if worker else True
            shutdown["source"] = shutdown["recognition"]
            if source and shutdown["recognition"] and callable(getattr(source, "close", None)):
                try:
                    source.close()
                except Exception as exc:
                    shutdown["source"] = False
                    error = str(exc)
        result = {
            "state": "recorded" if reason == "already_in_range" else "blocked", "reason": reason,
            "final_stop_observed": reason == "already_in_range",
            "final_stop_distance": rows[-1]["distance"] if reason == "already_in_range" else None,
            "stopped_images": rows, "input_requests": [], "mining_ready": False}
        report = diagnostic.close(shutdown=shutdown, error=error, result=result)
        return {**result, "shutdown": report["shutdown"], "complete_diagnostics": report["complete_diagnostics"],
            "error": error, "report_path": str(Path(path) / "report.json")}
