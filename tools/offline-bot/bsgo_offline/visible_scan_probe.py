"""One bounded stationary view: propose rocks, verify selection, scan once each."""
from collections import deque
from collections.abc import Mapping
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from threading import Lock
import time

from PIL import Image

from .dialogs import dialog_shown
from .artifacts import plain
from .diagnostics import DiagnosticRun, _write_json
from .input import RecordingInputBackend
from .manual_assist import scan_scene_reading, target_reading, same_target
from .recognition import RecognitionWorker
from .selected_scan_vision import read_selected_marker
from .state import SnapshotStore
from .visible_scan_vision import visible_rock_candidates, view_fingerprint, same_view


class ViewChanged(RuntimeError):
    """The view moved between frames (camera move, or a click that steered)."""


class ClickWithheld(RuntimeError):
    """The click's own guard refused the press: nothing was clicked."""


def nearby(point, other, radius=55):
    """Within `radius` native px; larger 16:9 frames scale it by the point's `unit`."""
    radius *= point.get('unit', 1.)
    return (point['x']-other['x'])**2 + (point['y']-other['y'])**2 <= radius**2


def marker_matches(scene, candidate, follow=False):
    """`follow`: move the candidate onto the matched marker, so a view turning
    slowly after the selecting click keeps matching from frame to frame."""
    box = scene.get('marker')
    centre = box and {'x': (box[0]+box[2])/2, 'y': (box[1]+box[3])/2}
    if not (box and nearby(candidate, centre, 60)):
        return False
    if follow:
        candidate.update(x=round(centre['x']), y=round(centre['y']))
    return True


def hud_scale(result):
    field = result.fields.get('hud_scale')
    value = field.value if field is not None and field.valid else None
    return value.get('scale') if isinstance(value, Mapping) else None


def next_candidate(candidates, attempted, far, *, far_radius=250, shunned=(), shun_radius=400):
    """The proposal to click next: spread over the view, skipping far clusters.

    The first is the largest; after that, the one farthest from every point
    already clicked, so one clump does not take the whole pass. Proposals within
    `far_radius` native px of a rock read beyond scanner range are skipped: live,
    the largest proposals were all one cluster at 4.5-5.2 km. Proposals within `shun_radius`
    of a click that left a non-asteroid selected are skipped too: live in Hatir, 20 of 32
    clicks of a pass fell on the texture of one planetoid (no HP to mine), 3-5 s each.
    """
    open_ = [p for p in candidates if not any(nearby(p, a) for a in attempted)
             and not any(nearby(p, f, far_radius) for f in far)
             and not any(nearby(p, o, shun_radius) for o in shunned)]
    if not open_ or not attempted:
        return open_[0] if open_ else None
    return max(open_, key=lambda p: min((p['x']-a['x'])**2 + (p['y']-a['y'])**2 for a in attempted))


class VisibleSceneRecognizer:
    """Keep pixel proposals paired with their acquisition, outside JSON fields.

    Live 4K, one frame took 1.45 s read in series (rock proposals .71 s, HUD .48 s,
    selected marker .37 s), and every click waited on it. Now the HUD readers and
    the marker run side by side (the marker at the last frame's HUD scale, kept only
    when this frame confirms a selected asteroid at that scale), and the rock
    proposals have a lane of their own, always on the newest frame: a scene takes
    the latest finished ones (a frame old, where they used to be 1.45 s old). Only
    when the view has moved past them does the frame wait for proposals of its own
    view. They are not reused longer: within one view the selecting clicks turn
    the ship slowly, and live a frame's proposals stopped matching within 20 frames."""
    def __init__(self, recognizer, on_image=None):
        self.recognizer, self.on_image = recognizer, on_image
        self.lock = Lock()
        self.scenes = deque(maxlen=8)
        self.pool = ThreadPoolExecutor(2, thread_name_prefix='scene')
        self.lane = ThreadPoolExecutor(1, thread_name_prefix='proposals')
        self.scale = None
        self.proposals = self.pending = None  # (fingerprint, candidates); its future

    @staticmethod
    def propose(image, fingerprint):
        unit = image.width / 2560
        return fingerprint, [{**row, 'unit': unit} for row in visible_rock_candidates(image)]

    def __call__(self, sample):
        if callable(getattr(sample, 'to_image', None)):
            image = sample.to_image().convert('RGB')
        else:
            with Image.open(sample.path) as opened:
                image = opened.convert('RGB')
        if self.on_image is not None:
            self.on_image(image, sample.acquired_at)
        hud = self.pool.submit(self.recognizer, sample)
        guess = self.scale
        early = (self.pool.submit(read_selected_marker, image, selected_asteroid_verified=True, hud_scale=guess)
                 if guess else None)
        fingerprint = view_fingerprint(image)
        if self.pending is not None and self.pending.done():
            self.proposals, self.pending = self.pending.result(), None
        if self.pending is None:
            self.pending = self.lane.submit(self.propose, image, fingerprint)
        if not (self.proposals and same_view(self.proposals[0], fingerprint)):
            self.proposals, self.pending = self.pending.result(), None
            if not same_view(self.proposals[0], fingerprint):  # those were an older frame's
                self.proposals = self.propose(image, fingerprint)
        result = hud.result()
        speculative = early.result() if early else None
        selected = result.fields.get('asteroid_selected')
        verified = bool(selected and selected.valid and selected.observed_at == sample.acquired_at
                        and selected.value is True)
        self.scale = hud_scale(result)
        if verified and speculative and guess == self.scale:
            box, classification, _ = speculative
        else:
            box, classification, _ = read_selected_marker(image, selected_asteroid_verified=verified,
                                                          hud_scale=self.scale)
        scene = {'candidates': [dict(row) for row in self.proposals[1]],
                 'dialog': dialog_shown(image, self.scale),
                 'fingerprint': fingerprint,
                 'marker': box, 'scan_state': classification.scan_state if classification else 'unknown',
                 'resource': classification.resource if classification else None}
        with self.lock:
            self.scenes.append((sample.acquisition_sequence, sample.acquired_at, scene))
        return result

    def scene_for(self, snapshot):
        with self.lock:
            return next((scene for sequence, at, scene in reversed(self.scenes)
                         if sequence == snapshot.acquisition_sequence and at == snapshot.acquired_at), None)


def run_visible_scan_pass(output, *, source_factory, recognizer_factory, dispatcher_factory,
                          profile, expected_window_id, frame_size, expected_scene,
                          configuration=None, scope='native', safe_scene_assessed=False,
                          cancel_file=None, scene_recognizer_factory=VisibleSceneRecognizer, stop_when=None,
                          unchanged_after=1.2, confirm=False, colour_within=None, z_again=2.5, z_presses=3,
                          skip=(), scan_within=None, give_up_after=10, on_image=None):
    """`confirm`: wait for two matching readings before Z and for the scan colour after it.
    Off (the default) one reading of a newly selected asteroid is enough and the pass moves
    on right after Z; the colours are read off the rocks later (Auto-mine picks by colour).
    Live, per scanned rock the waits took 3.5 s before Z and 5.7 s after it.

    `colour_within`: without `confirm`, still wait for the scan colour of a rock this near
    (metres), so `stop_when` can end the pass on a wanted rock in firing range. Live in Hatir,
    passes scanned 11 rocks in range, never saw a colour and ran to their 32-click limit.

    A watched rock (`confirm`, or within `colour_within`) whose colour has not shown
    `z_again` seconds after Z gets Z again, up to `z_presses` in all: no energy check
    comes first.

    `skip`: points (screen x, y) not to click: earlier passes from this spot learnt them.
    `scan_within`: rocks farther than this get no Z (status beyond_reach): a ship that stays
    put cannot mine them. Live, one rock at 1844 m got a Z in each of seven passes.

    `give_up_after`: this many clicks in a row that select nothing end the pass (reason
    nothing_selectable). Live 2026-12-04 in Hatir, a view full of tiny far rocks took 32 clicks
    and 72 s and selected none; over 472 passes no rock was found after more than 8 misses in a row.

    `on_image(image, acquired_at)`: handed every frame the pass reads (Auto-mine: the combat log's reward lines;
    live 2026-12-05 a pass scanned rock after rock, each printing two quest lines, and pushed the
    Tylium and Titanium rewards out of the log unseen).

    `stop_when(row)`: end the pass at the first scanned row it accepts (Auto-mine: a wanted
    rock in firing range is mined at once; live, a Water rock scanned at 600 m waited while the
    pass went on scanning)."""
    width, height = frame_size
    if (safe_scene_assessed is not True or width < 2560 or width * 9 != height * 16
            or scope not in ('native','synthetic')):
        raise ValueError('assessed_native_stopped_view_required')
    cancel_path = Path(cancel_file) if cancel_file else None
    diagnostic = DiagnosticRun(output, mode=scope+'_visible_scan_pass',
        configuration={**(configuration or {}), 'maximum_candidates':32, 'scanner_range':4000,
                       'safe_scene_assessed':True, 'navigation_enabled':False}, max_frames=1)
    # One frame per pass: live, passes kept their first 640 (53 GB of PNGs in three days).
    store = SnapshotStore()
    source = worker = backend = dispatcher = None
    rows, attempted, far, shunned = [], [], [], []  # shunned: clicks that left a non-asteroid selected
    attempted.extend({'x': x, 'y': y} for x, y in skip)
    healthy_at = [time.monotonic()]  # when the last readable frame came (unreadable())
    progress = {'rows':rows, 'clicks_sent':0, 'scan_inputs_sent':0, 'view_settles':0, 'scope':'current_stopped_view'}
    result = {'state':'blocked', 'reason':'not_started', 'visible_scan':progress, 'mining_ready':False}
    shutdown = {}
    context = fingerprint = candidate = pin = None
    sequence = misses = 0
    request_at = None
    error = None

    def canceled():
        return bool(cancel_path and cancel_path.exists())

    def current(snapshot):
        if canceled():
            raise RuntimeError('cancel_requested')
        reading = scan_scene_reading(snapshot, time.monotonic(), allow_selected=True)
        scene = recognizer.scene_for(snapshot) if snapshot else None
        if (not reading or not scene or snapshot.window_id != expected_window_id
                or snapshot.frame_size != tuple(frame_size)
                or context is not None and snapshot.context != context
                or (expected_scene['context']['layout'] if expected_scene else profile) != snapshot.layout):
            raise RuntimeError('fresh_stopped_scene_with_half_hull_required')
        if fingerprint is not None and not same_view(fingerprint, scene['fingerprint']):
            raise ViewChanged('view_changed_restart_scan')
        return scene

    def settle():
        """After a click turned the view: wait for still frames, then re-read the rocks."""
        nonlocal fingerprint, sequence
        previous, still, deadline = None, 0, time.monotonic()+6
        while time.monotonic() < deadline:
            if canceled():
                raise RuntimeError('cancel_requested')
            snapshot = store.wait_for_sequence(sequence, .05)
            if not snapshot:
                continue
            sequence = snapshot.sequence
            if unreadable(snapshot):
                continue
            fingerprint = None  # no view guard while the view settles
            scene = current(snapshot)
            still = still + 1 if previous is not None and same_view(previous, scene['fingerprint']) else 0
            previous = scene['fingerprint']
            if still >= 2:
                fingerprint = scene['fingerprint']
                return snapshot, scene
        raise RuntimeError('view_did_not_settle')

    def not_an_asteroid(snapshot):
        """Something with a range on the card is selected, and it is not an asteroid."""
        selected_ = snapshot.fields.get('asteroid_selected')
        distance = snapshot.fields.get('distance')
        return bool(selected_ and selected_.valid and selected_.value is False
                    and distance and distance.valid and type(distance.value) in (int, float))

    def unreadable(snapshot):
        """A frame that could not be captured or read is skipped, up to 2 s of them in a row.
        Live, one occluded capture (a window over the game's corner) ended a 37 s pass; live
        2026-12-13 in Hatir one frame without a readable hull or speed (the HUD factor misread)
        ended three passes after 1, 2 and 5 clicks."""
        if snapshot.healthy and scan_scene_reading(snapshot, time.monotonic(), allow_selected=True):
            healthy_at[0] = time.monotonic()
            return False
        return time.monotonic() - healthy_at[0] < 2

    def next_image(deadline):
        nonlocal sequence, fingerprint
        while time.monotonic() < deadline:
            if canceled():
                raise RuntimeError('cancel_requested')
            snapshot = store.wait_for_sequence(sequence, .05)
            if snapshot:
                sequence = snapshot.sequence
                if unreadable(snapshot):
                    continue
                scene = current(snapshot)
                # Compare frame to frame: a selecting click turns the ship slowly
                # (live 4K: ~0.7 mean per frame, past 3 against the first frame
                # within 5 s), while a camera move still jumps in one frame.
                if fingerprint is not None:
                    fingerprint = scene['fingerprint']
                return snapshot, scene
            if worker.end_reason:
                raise RuntimeError('recognition_ended:'+worker.end_reason)
        raise RuntimeError('fresh_image_timeout')

    def guard(record):
        try:
            if record.kind == 'key_up':
                return record.key == 'Z'
            if request_at is None or not 0 <= time.monotonic()-request_at < 1:
                return False
            snapshot = store.latest()
            scene = current(snapshot)
            if record.kind == 'mouse_click':
                return record.x == candidate['x'] and record.y == candidate['y'] and (any(
                    nearby(candidate, proposal, 25) for proposal in scene['candidates'])
                    or candidate.get('selected') is True and marker_matches(scene, candidate))
            reading, reason = target_reading(snapshot, time.monotonic(), for_scan=True)
            if not confirm:
                return (record.kind == 'key_down' and record.key == 'Z' and reason is None
                        and same_target(pin, reading) and reading['distance'] <= 4000)
            return (record.kind == 'key_down' and record.key == 'Z' and reason is None
                    and same_target(pin, reading) and abs(pin['distance']-reading['distance']) <= 5
                    and reading['distance'] <= 4000 and marker_matches(scene, candidate))
        except Exception:
            return False

    def publish(phase):
        diagnostic.update_execution(phase=phase, visible_scan=plain(progress),
            progress=f"{len(rows)} candidates checked; {progress['scan_inputs_sent']} scan inputs sent",
            processing='checking visible rock selections and resource colors',
            waiting_for='fresh stopped images and matching selected asteroid marker',
            expected_next_step='finish this view or stop; move the camera before starting another pass')

    def delivered(requests, deadline):
        while time.monotonic() < deadline:
            if canceled():
                raise RuntimeError('cancel_requested')
            indexed = {d.request_sequence:d for d in dispatcher.deliveries()}
            linked = [indexed.get(r.sequence) for r in requests]
            if all(linked):
                if len(linked) == 1 and linked[0].kind == 'mouse_click' and linked[0].outcome == 'skipped_dependency':
                    raise ClickWithheld()
                if any(d.outcome != 'injected' for d in linked):
                    raise RuntimeError('input_not_delivered')
                return max(d.at for d in linked)
            time.sleep(.025)
        raise RuntimeError('input_delivery_timeout')

    try:
        source = source_factory()
        recognizer = scene_recognizer_factory(recognizer_factory(), on_image=on_image)
        backend = RecordingInputBackend(session_id='visible-'+diagnostic.journal.run_id,
            layout_id=profile, width=frame_size[0], height=frame_size[1], journal=diagnostic.journal)
        backend.set_delivery_contract(guard)
        worker = RecognitionWorker(source, recognizer, store, diagnostics=diagnostic)
        diagnostic.attach(worker=worker, store=store, coordinator=None, backend=backend)
        publish('baseline')
        worker.start()
        snapshot, scene = next_image(time.monotonic()+4)
        context, fingerprint = snapshot.context, scene['fingerprint']
        snapshot, scene = next_image(time.monotonic()+4)
        dispatcher = dispatcher_factory(backend, diagnostic.journal)
        diagnostic.attach_dispatcher(dispatcher)
        dispatcher.start()
        overall = time.monotonic()+240
        box = scene.get('marker')
        # An asteroid already selected and not yet scanned goes first, at its marker. Live, by
        # the Exrun outpost the rock proposals were ships and structures, and the one rock the
        # player had selected, readable on the card, was never scanned.
        selected = ({'x': round((box[0]+box[2])/2), 'y': round((box[1]+box[3])/2), 'selected': True}
                    if box and scene['scan_state'] != 'scanned' else None)
        while len(attempted) < 32 and time.monotonic() < overall:
            candidate, selected = (selected, None) if selected else (next_candidate(scene['candidates'], attempted, far, shunned=shunned), None)
            if candidate is None:
                break
            attempted.append(dict(candidate))
            row = {'point':[candidate['x'],candidate['y']], 'status':'selecting', 'resource':None}
            rows.append(row)
            if marker_matches(scene,candidate) and scene['scan_state']=='scanned':
                row.update(status='already_scanned',resource=scene['resource'])
                publish('selecting')
                snapshot, scene = next_image(time.monotonic()+3)
                continue
            if scene.get('dialog'):
                # A game dialog (live: a squadron invitation) answers to clicks: never click into it.
                rows.pop()
                result.update(state='recorded', reason='dialog_open')
                break
            publish('selecting')
            before, _ = target_reading(snapshot,time.monotonic(),for_scan=True)
            request_at = time.monotonic()
            click = backend.click_mouse(candidate['x'],candidate['y'],reason='visible_rock_candidate')
            try:
                clicked_at = delivered([click],time.monotonic()+2)
            except ClickWithheld:
                # The click's guard saw the rock gone or the image stale and withheld the press
                # (live: recognition at 2 s a frame under CPU load). Read a fresh image and try
                # the rock again; repeated withholds count as misses so the pass still ends.
                row['status'] = 'click_withheld'
                attempted.pop()
                misses += 1
                if misses >= give_up_after:
                    result.update(state='recorded',reason='nothing_selectable')
                    break
                publish('selecting')
                snapshot, scene = next_image(time.monotonic()+3)
                continue
            progress['clicks_sent'] += 1
            deadline, first, pin = time.monotonic()+4, None, None
            try:
                while time.monotonic() < deadline:
                    snapshot, scene = next_image(deadline+2)
                    reading, reason = target_reading(snapshot,time.monotonic(),for_scan=True)
                    if (not candidate.get('selected') and snapshot.acquired_at > clicked_at + unchanged_after and (
                            reading is None and before is None
                            or reading and before and same_target(before, reading)
                            and abs(before['distance'] - reading['distance']) <= 5)):
                        # The click selected nothing new (a star, a ship part, debris): next.
                        # Live, four in five clicks did this and each waited the full 4 s.
                        progress['nothing_selected'] = progress.get('nothing_selected', 0) + 1
                        break
                    if not confirm and snapshot.acquired_at > clicked_at and not reason and (
                            before is None or candidate.get('selected') or not same_target(before, reading)):
                        pin = reading  # a newly selected asteroid: enough
                        break
                    if snapshot.acquired_at <= clicked_at or reason or not marker_matches(scene,candidate,follow=True):
                        first = None
                        continue
                    if first and same_target(first,reading) and abs(first['distance']-reading['distance']) <= 5:
                        pin = reading
                        break
                    first = reading
            except ViewChanged:
                # Live: a click on unselectable debris steers the ship and turned the
                # view, which ended the pass. Give that rock up, let the view settle
                # and go on with the rocks the settled view shows.
                if progress['view_settles'] >= 8:
                    raise
                progress['view_settles'] += 1
                row['status'] = 'view_turned_by_click'
                publish('settling')
                snapshot, scene = settle()
                continue
            misses = misses + 1 if pin is None else 0
            if pin is None:
                row['status']='selection_unverified'
                if not_an_asteroid(snapshot):
                    shunned.append(dict(candidate))
                if misses >= give_up_after:
                    result.update(state='recorded',reason='nothing_selectable')
                    break
            elif pin['distance'] > 4000:
                row.update(status='outside_scanner_range',distance=pin['distance'])
                far.append(dict(candidate))
            elif scan_within is not None and pin['distance'] > scan_within and scene['scan_state']!='scanned':
                row.update(status='beyond_reach',distance=pin['distance'])
            elif scene['scan_state']=='scanned':
                row.update(status='already_scanned',resource=scene['resource'],distance=pin['distance'])
                # Read off the selected rock's marker icon, whatever the light on the rock: live, Water
                # rocks in a dark patch showed no tint to find, and were never mined.
                if stop_when and stop_when(row):
                    result.update(state='recorded',reason='wanted_rock_scanned')
                    break
            else:
                row.update(status='scanning',distance=pin['distance'])
                publish('scanning')
                def press_z():
                    # Z whatever the energy reads (the user: press it, see if the result
                    # is there, else press it again); scanned_at is the latest press.
                    nonlocal request_at
                    request_at = time.monotonic()
                    requests = backend.press_key('Z',reason='verified_visible_asteroid')
                    progress['scan_inputs_sent'] += 1
                    row['z'] = row.get('z', 0) + 1
                    return delivered(requests,time.monotonic()+2)
                scanned_at = press_z()
                row['status']='scan_sent_result_unverified'
                watched = confirm or colour_within is not None and pin['distance'] <= colour_within
                deadline = time.monotonic()+(z_again*z_presses+1 if watched else 0)
                again_at = time.monotonic()+z_again
                while time.monotonic() < deadline:
                    if time.monotonic() >= again_at and row['z'] < z_presses:
                        scanned_at, again_at = press_z(), time.monotonic()+z_again
                    snapshot, scene = next_image(deadline+2)
                    reading, reason = target_reading(snapshot,time.monotonic(),for_scan=True)
                    if reason or not marker_matches(scene,candidate,follow=True):
                        # Scan animations can temporarily occlude the label.
                        # No further input is requested while it is unreadable.
                        continue
                    if not same_target(pin,reading):
                        raise RuntimeError('selected_scan_target_changed')
                    if snapshot.acquired_at > scanned_at and scene['scan_state']=='scanned':
                        row.update(status='scan_color_observed',resource=scene['resource'])
                        break
                if stop_when and row['status']=='scan_color_observed' and stop_when(row):
                    result.update(state='recorded',reason='wanted_rock_scanned')
                    break
            publish('selecting')
            snapshot, scene = next_image(time.monotonic()+3)
        if result['reason']=='not_started':
            result.update(state='recorded',reason='pass_time_limit_reached' if time.monotonic()>=overall else
                          'candidate_limit_reached' if len(attempted)>=32 else 'visible_pass_complete')
    except Exception as exc:
        error = str(exc)
        result.update(state='blocked',reason=error,cancel_requested=canceled())
    finally:
        publish('cleanup')
        if dispatcher:
            try:
                shutdown['dispatcher']=dispatcher.stop(2)
                result['deliveries']=plain(dispatcher.deliveries())
                if dispatcher.error:
                    error=error or str(dispatcher.error)
            except Exception as exc:
                shutdown['dispatcher']=False
                error=error or str(exc)
        else:
            shutdown['dispatcher']=True
        if worker:
            worker.stop()
        shutdown['recognition']=worker.join(2) if worker else True
        shutdown['source']=shutdown['recognition']
        if source and shutdown['recognition']:
            try:
                source.close()
            except Exception as exc:
                shutdown['source']=False
                error=error or str(exc)
        if backend:
            backend.cancel(reason='visible_scan_finished')
            backend.flush_journal()
        shutdown['input_idle']=not backend or (not backend.pending_requests and not backend.held_keys)
    report=diagnostic.close(shutdown=shutdown,result=result,error=error)
    if not all(shutdown.values()) or not report['complete_diagnostics']:
        result.update(state='blocked',reason='cleanup_or_diagnostics_incomplete')
    report['result']=plain(result)
    _write_json(diagnostic.directory/'report.json',report)
    _write_json(diagnostic.directory/'visible-scan.json',plain(result))
    return {**result,'shutdown':shutdown,'complete_diagnostics':report['complete_diagnostics']}
