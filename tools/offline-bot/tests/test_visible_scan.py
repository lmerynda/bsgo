"""Bounded visible scan decisions, cancellation and view guards with fake input."""
from dataclasses import replace
from pathlib import Path
import time
import unittest

import numpy as np
from PIL import Image

from bsgo_offline.manual_assist import ManualAssistController
from bsgo_offline.recognition import RecognitionResult
from bsgo_offline.state import FieldValue
from bsgo_offline.visible_scan_probe import run_visible_scan_pass
from bsgo_offline.visible_scan_vision import visible_rock_candidates, view_fingerprint, same_view
from support import snapshot, request, drained
from support import FakeDispatcher, PixelSample, PROFILE
from support import scratch_directory


class SceneSource:
    def __init__(self):
        self.sequence=0
        self.clicked=False
        self.scanned=False
        self.closed=False
        self.nonasteroid=False
        self.distance=800
        self.view_changed=False

    def next_sample(self, stop):
        if stop.wait(.04): return None
        self.sequence+=1
        values={'speed':0,'hull_current':5000,'hull_max':5000,
                'asteroid_selected':self.clicked and not self.nonasteroid,
                'target_identity':'asteroid:hp:3900','target_max_hp':3900,
                'target_portrait':tuple([2]*144),'distance':self.distance,
                'ship_telemetry':{'energy_current':getattr(self,'energy',827)}}
        if self.sequence in getattr(self,'unread',()):
            del values['hull_current']  # a frame the HUD reader could not read
        sample=PixelSample(self.sequence,time.monotonic(),values)
        sample.geometry=None
        sample.window_id='42:17'
        sample.view_changed=self.view_changed
        sample.clicked=self.clicked
        sample.scanned=self.scanned
        if self.scanned:
            self.scan_frames=getattr(self,'scan_frames',0)+1
        sample.marker_hidden=self.scanned and getattr(self,'hide_scan_marker',False) and self.scan_frames<=2
        return sample

    def close(self): self.closed=True


def recognize(sample):
    return RecognitionResult((2560,1440), {name:FieldValue(value,sample.acquired_at)
        for name,value in sample.values.items()})


class SceneReader:
    def __init__(self, recognizer, on_image=None):
        self.recognizer=recognizer
        self.scenes={}

    def __call__(self,sample):
        self.scenes[sample.acquisition_sequence]={
            'candidates':[{'x':500,'y':500,'area':100}],
            'fingerprint':bytes([255 if sample.view_changed else
                                 min(255,sample.acquisition_sequence*getattr(self,'drift',0))])*14400,
            'marker':tuple(v+getattr(self,'marker_drift',0)*sample.acquisition_sequence
                           for v in (475,475,525,525)) if sample.clicked and not sample.marker_hidden else None,
            'scan_state':'scanned' if sample.scanned else 'unknown',
            'resource':'Water' if sample.scanned else None}
        return self.recognizer(sample)

    def scene_for(self,snapshot): return self.scenes.get(snapshot.acquisition_sequence)


class VisibleScanTests(unittest.TestCase):
    def run_pass(self,directory,source,*,cancel_click=False,reader=SceneReader,stop_when=None,confirm=True,
                 withhold_clicks=0,**options):
        cancel=directory/'cancel'
        dispatchers=[]
        def dispatcher(backend,journal):
            # `withhold_clicks`: so many clicks the click guard refuses (live: a stale image).
            withheld=[withhold_clicks]
            allowed=backend.delivery_allowed
            def guarded(record):
                if record.kind=='mouse_click' and withheld[0]:
                    withheld[0]-=1
                    return False
                return allowed(record)
            backend.delivery_allowed=guarded
            prior=backend.report_delivery
            def reported(record,outcome):
                prior(record,outcome)
                if outcome=='injected':
                    if record.kind=='mouse_click':
                        source.clicked=True
                        if cancel_click: cancel.touch()
                    if record.kind=='key_up':
                        # `scan_fails`: so many Z presses that the game ignores (live: low energy).
                        if getattr(source,'scan_fails',0): source.scan_fails-=1
                        else: source.scanned=True
            backend.report_delivery=reported
            instance=FakeDispatcher(backend)
            dispatchers.append(instance)
            return instance
        result=run_visible_scan_pass(directory/'run',source_factory=lambda:source,
            recognizer_factory=lambda:recognize,dispatcher_factory=dispatcher,
            profile=PROFILE,expected_window_id='42:17',frame_size=(2560,1440),
            expected_scene=options.pop('expected_scene',{'context':{'layout':PROFILE},'hull_max':5000}),
            safe_scene_assessed=True,scope='synthetic',cancel_file=cancel,
            scene_recognizer_factory=reader,stop_when=stop_when,confirm=confirm,**options)
        return result,dispatchers

    def test_select_verify_scan_once_and_record_color(self):
        with scratch_directory() as directory:
            source=SceneSource()
            result,dispatchers=self.run_pass(directory,source)
            self.assertEqual(result['state'],'recorded',result)
            self.assertEqual(result['visible_scan']['clicks_sent'],1)
            self.assertEqual(result['visible_scan']['scan_inputs_sent'],1)
            self.assertEqual(result['visible_scan']['rows'][0]['resource'],'Water')
            self.assertTrue(all(result['shutdown'].values()))
            self.assertTrue(source.closed)

    def test_a_pass_without_a_pinned_scene_scans(self):
        # Auto-mine starts with one press and pins no scene; the live pass failed on it.
        with scratch_directory() as directory:
            result,_=self.run_pass(directory,SceneSource(),expected_scene=None)
            self.assertEqual(result['state'],'recorded',result)
            self.assertEqual(result['visible_scan']['scan_inputs_sent'],1)

    def test_nonasteroid_and_out_of_range_never_scan(self):
        for change in ('nonasteroid','distance'):
            with self.subTest(change=change),scratch_directory() as directory:
                source=SceneSource()
                setattr(source,change,True if change=='nonasteroid' else 4500)
                result,_=self.run_pass(directory,source)
                self.assertEqual(result['state'],'recorded',result)
                self.assertEqual(result['visible_scan']['scan_inputs_sent'],0)
                expected='selection_unverified' if change=='nonasteroid' else 'outside_scanner_range'
                self.assertEqual(result['visible_scan']['rows'][0]['status'],expected)

    def test_an_already_scanned_wanted_rock_read_off_its_marker_ends_the_pass(self):
        # Live: Water rocks in a dark patch showed no tint, and were never mined.
        class TwoRocks(SceneReader):
            def __call__(self, sample):
                result = super().__call__(sample)
                self.scenes[sample.acquisition_sequence]['candidates'] = [{'x':500,'y':500,'area':100},
                                                                           {'x':900,'y':300,'area':100}]
                return result
        with scratch_directory() as directory:
            source = SceneSource()
            source.scanned = True  # scanned earlier: the marker shows its Water icon once selected
            result, _ = self.run_pass(directory, source, reader=TwoRocks, confirm=False,
                                      stop_when=lambda row: row['resource'] == 'Water' and row['distance'] <= 1200)
            self.assertEqual(result['reason'], 'wanted_rock_scanned')
            self.assertEqual(result['visible_scan']['rows'][0]['status'], 'already_scanned')
            self.assertEqual(result['visible_scan']['scan_inputs_sent'], 0)

    def test_proposals_near_a_click_that_selected_a_non_asteroid_are_skipped(self):
        # Live in Hatir: 20 of 32 clicks of a pass fell on one planetoid's texture.
        class Planetoid(SceneReader):
            def __call__(self, sample):
                result = super().__call__(sample)
                self.scenes[sample.acquisition_sequence]['candidates'] = [
                    {'x':500,'y':500,'area':300}, {'x':700,'y':520,'area':200}, {'x':1500,'y':500,'area':100}]
                return result
        with scratch_directory() as directory:
            source = SceneSource()
            source.nonasteroid = True
            result, _ = self.run_pass(directory, source, reader=Planetoid)
            points = [row['point'] for row in result['visible_scan']['rows']]
            self.assertEqual(points, [[500, 500], [1500, 500]], "the proposal beside the planetoid click is skipped")

    def test_ten_clicks_in_a_row_that_select_nothing_end_the_pass(self):
        # Live 2026-12-04 in Hatir: 32 clicks on tiny far rocks, 72 s, nothing selected.
        class Debris(SceneSource):
            clicked = property(lambda self: False, lambda self, value: None)
        def specks(count):
            class Specks(SceneReader):
                def __call__(self, sample):
                    result = super().__call__(sample)
                    self.scenes[sample.acquisition_sequence]['candidates'] = [
                        {'x': 300 + 150 * (i % 12), 'y': 300 + 150 * (i // 12), 'area': 50} for i in range(count)]
                    return result
            return Specks
        for count, rows, reason in ((15, 10, 'nothing_selectable'), (9, 9, 'visible_pass_complete')):
            with self.subTest(count=count), scratch_directory() as directory:
                source = Debris()
                source.distance = None
                result, _ = self.run_pass(directory, source, reader=specks(count), confirm=False, unchanged_after=.1)
                self.assertEqual(result['reason'], reason, result)
                self.assertEqual(len(result['visible_scan']['rows']), rows)
                self.assertEqual({row['status'] for row in result['visible_scan']['rows']}, {'selection_unverified'})

    def test_a_click_its_guard_withholds_is_tried_again_and_the_rock_scanned(self):
        # Live: recognition at 2 s a frame let the image go stale between pointer move and
        # press; the withheld click ended scan_field as input_not_delivered.
        with scratch_directory() as directory:
            result,_=self.run_pass(directory,SceneSource(),withhold_clicks=2)
            self.assertEqual(result['state'],'recorded',result)
            rows=result['visible_scan']['rows']
            self.assertEqual([row['status'] for row in rows],
                             ['click_withheld','click_withheld','scan_color_observed'])
            self.assertEqual({tuple(row['point']) for row in rows},{(500,500)})
            self.assertEqual(result['visible_scan']['scan_inputs_sent'],1)

    def test_clicks_withheld_every_time_end_the_pass_as_nothing_selectable(self):
        with scratch_directory() as directory:
            result,_=self.run_pass(directory,SceneSource(),withhold_clicks=99,give_up_after=3)
            self.assertEqual((result['state'],result['reason']),('recorded','nothing_selectable'),result)
            self.assertEqual([row['status'] for row in result['visible_scan']['rows']],['click_withheld']*3)
            self.assertEqual(result['visible_scan']['scan_inputs_sent'],0)

    def test_stop_after_click_suppresses_z_and_drains(self):
        with scratch_directory() as directory:
            result,_=self.run_pass(directory,SceneSource(),cancel_click=True)
            self.assertTrue(result['cancel_requested'])
            self.assertEqual(result['visible_scan']['scan_inputs_sent'],0)
            self.assertTrue(all(result['shutdown'].values()))

    def test_a_view_turned_by_the_click_gives_that_rock_up_and_the_pass_goes_on(self):
        # Live: clicks on unselectable debris steered the ship; each turn ended the pass.
        class ChangingSource(SceneSource):
            def next_sample(self,stop):
                if self.clicked: self.view_changed=True
                return super().next_sample(stop)
        with scratch_directory() as directory:
            result,_=self.run_pass(directory,ChangingSource())
            self.assertEqual(result['reason'],'visible_pass_complete',result)
            self.assertEqual(result['visible_scan']['scan_inputs_sent'],0)
            self.assertEqual(result['visible_scan']['view_settles'],1)
            self.assertEqual(result['visible_scan']['rows'][0]['status'],'view_turned_by_click')

    def test_slow_drift_after_the_selecting_click_still_scans(self):
        # Live 4K: the click turned the ship ~0.7 mean per frame, past 3 against the first frame.
        class Drifting(SceneReader):
            drift=2
        with scratch_directory() as directory:
            result,_=self.run_pass(directory,SceneSource(),reader=Drifting)
            self.assertEqual(result['state'],'recorded',result)
            self.assertEqual(result['visible_scan']['rows'][0]['status'],'scan_color_observed')

    def test_marker_followed_while_the_view_turns(self):
        # Live 4K: the turn moved the selected marker beyond 60 px of the clicked point.
        class Sliding(SceneReader):
            drift=1
            marker_drift=6
        with scratch_directory() as directory:
            result,_=self.run_pass(directory,SceneSource(),reader=Sliding)
            self.assertEqual(result['visible_scan']['rows'][0]['status'],'scan_color_observed',result)

    def test_points_learnt_earlier_are_not_clicked_and_far_rocks_get_no_z(self):
        # Live: one rock at 1844 m got a Z in each of seven passes from the same spot.
        class TwoRocks(SceneReader):
            def __call__(self, sample):
                result = super().__call__(sample)
                self.scenes[sample.acquisition_sequence]['candidates'] = [{'x':500,'y':500,'area':100},
                                                                           {'x':900,'y':300,'area':100}]
                return result
        with scratch_directory() as directory:
            result, _ = self.run_pass(directory, SceneSource(), reader=TwoRocks, confirm=False,
                                      skip=[(900, 300)], scan_within=600)
            rows = result['visible_scan']['rows']
            self.assertEqual([row['point'] for row in rows], [[500, 500]], "the learnt point is left")
            self.assertEqual((rows[0]['status'], rows[0]['distance']), ('beyond_reach', 800))
            self.assertEqual(result['visible_scan']['scan_inputs_sent'], 0)

    def test_low_energy_still_presses_z(self):
        # The user: Z is just a scan; no energy check comes first.
        with scratch_directory() as directory:
            source=SceneSource()
            source.energy=70
            result,_=self.run_pass(directory,source,confirm=False)
            self.assertEqual(result['visible_scan']['scan_inputs_sent'],1)

    def test_z_again_until_the_scan_colour_shows_on_a_watched_rock(self):
        # The user: press Z, see if the result is there, if not press Z again.
        with scratch_directory() as directory:
            source=SceneSource()
            source.scan_fails=2
            result,_=self.run_pass(directory,source,confirm=False,colour_within=1200)
            row=result['visible_scan']['rows'][0]
            self.assertEqual((row['status'],row['z']),('scan_color_observed',3))
            self.assertEqual(result['visible_scan']['scan_inputs_sent'],3)

    def test_z_is_pressed_three_times_at_most(self):
        with scratch_directory() as directory:
            source=SceneSource()
            source.scan_fails=9
            result,_=self.run_pass(directory,source,confirm=False,colour_within=1200)
            row=result['visible_scan']['rows'][0]
            self.assertEqual((row['status'],row['z']),('scan_sent_result_unverified',3))

    def test_a_few_unreadable_frames_are_skipped_and_the_rock_scanned(self):
        # Live 2026-12-13 in Hatir: one frame without a readable hull (the HUD factor misread)
        # ended three passes after 1, 2 and 5 clicks.
        with scratch_directory() as directory:
            source=SceneSource()
            source.unread=set(range(4,10))
            result,_=self.run_pass(directory,source)
            self.assertEqual(result['state'],'recorded',result)
            self.assertEqual(result['visible_scan']['scan_inputs_sent'],1)
            self.assertEqual(result['visible_scan']['rows'][0]['resource'],'Water')

    def test_a_hull_unread_for_over_2_s_still_ends_the_pass(self):
        with scratch_directory() as directory:
            source=SceneSource()
            source.unread=set(range(4,10**6))
            result,_=self.run_pass(directory,source)
            self.assertEqual((result['state'],result['reason']),
                             ('blocked','fresh_stopped_scene_with_half_hull_required'),result)
            self.assertEqual(result['visible_scan']['scan_inputs_sent'],0)

    def test_scan_animation_can_hide_marker_without_aborting_the_pass(self):
        with scratch_directory() as directory:
            source=SceneSource()
            source.hide_scan_marker=True
            result,_=self.run_pass(directory,source)
            self.assertEqual(result['state'],'recorded',result)
            self.assertEqual(result['visible_scan']['scan_inputs_sent'],1)
            self.assertEqual(result['visible_scan']['rows'][0]['resource'],'Water')

    def test_an_unscanned_selected_asteroid_is_scanned_first_even_with_no_proposals(self):
        # Live, by the Exrun outpost the proposals were ships and structures; the selected rock was skipped.
        class NoProposals(SceneReader):
            def __call__(self, sample):
                result = super().__call__(sample)
                self.scenes[sample.acquisition_sequence]['candidates'] = []
                return result
        with scratch_directory() as directory:
            source = SceneSource()
            source.clicked = True  # selected before the pass
            result, _ = self.run_pass(directory, source, reader=NoProposals)
            self.assertEqual(result['visible_scan']['scan_inputs_sent'], 1)
            self.assertEqual(result['visible_scan']['rows'][0]['resource'], 'Water')

    def test_a_wanted_rock_ends_the_pass_at_once(self):
        class TwoRocks(SceneReader):
            def __call__(self, sample):
                result = super().__call__(sample)
                self.scenes[sample.acquisition_sequence]['candidates'] = [{'x':500,'y':500,'area':100},
                                                                           {'x':900,'y':300,'area':100}]
                return result
        with scratch_directory() as directory:
            result, _ = self.run_pass(directory, SceneSource(), reader=TwoRocks,
                                      stop_when=lambda row: row['resource'] == 'Water' and row['distance'] <= 817)
            self.assertEqual(result['reason'], 'wanted_rock_scanned')
            self.assertEqual(result['visible_scan']['clicks_sent'], 1)

    def test_without_confirmation_a_rock_in_firing_range_still_shows_its_colour_and_ends_the_pass(self):
        # Live in Hatir: passes scanned 11 rocks in range, saw no colour and ran to 32 clicks.
        class TwoRocks(SceneReader):
            def __call__(self, sample):
                result = super().__call__(sample)
                self.scenes[sample.acquisition_sequence]['candidates'] = [{'x':500,'y':500,'area':100},
                                                                           {'x':900,'y':300,'area':100}]
                return result
        with scratch_directory() as directory:
            result, _ = self.run_pass(directory, SceneSource(), reader=TwoRocks, confirm=False, colour_within=1200,
                                      stop_when=lambda row: row['resource'] == 'Water' and row['distance'] <= 1200)
            self.assertEqual(result['reason'], 'wanted_rock_scanned')
            self.assertEqual(result['visible_scan']['rows'][0]['status'], 'scan_color_observed')
            self.assertEqual(result['visible_scan']['clicks_sent'], 1)

    def test_without_confirmation_one_new_reading_is_enough_and_z_does_not_wait(self):
        # Live, the waits took 3.5 s before Z and 5.7 s after it per scanned rock.
        class TwoRocks(SceneReader):
            def __call__(self, sample):
                result = super().__call__(sample)
                self.scenes[sample.acquisition_sequence]['candidates'] = [{'x':500,'y':500,'area':100},
                                                                           {'x':900,'y':300,'area':100}]
                return result
        with scratch_directory() as directory:
            started = time.monotonic()
            result, _ = self.run_pass(directory, SceneSource(), reader=TwoRocks, confirm=False)
            self.assertEqual(result['visible_scan']['scan_inputs_sent'], 1)
            self.assertEqual(result['visible_scan']['rows'][0]['status'], 'scan_sent_result_unverified')
            self.assertLess(time.monotonic() - started, 6, "no 6 s wait for the colour")

    def test_known_scanned_selection_is_recorded_without_input(self):
        with scratch_directory() as directory:
            source=SceneSource()
            source.clicked=source.scanned=True
            result,_=self.run_pass(directory,source)
            self.assertEqual(result['state'],'recorded',result)
            self.assertEqual(result['visible_scan']['clicks_sent'],0)
            self.assertEqual(result['visible_scan']['scan_inputs_sent'],0)
            self.assertEqual(result['visible_scan']['rows'][0]['status'],'already_scanned')

    def test_controller_requires_token_assessment_and_drains_visible_job(self):
        with scratch_directory() as directory:
            row=snapshot()
            def runner(name,**kwargs): return drained()
            runner.supports_visible_scan=True
            controller=ManualAssistController(directory,snapshot_provider=lambda:row,
                runner=runner,clock=lambda:row.acquired_at+.1)
            self.assertTrue(controller.actions_snapshot()['routines']['scan_nearby_unscanned']['available'])
            self.assertFalse(controller.start_action('scan_nearby_unscanned',{})['accepted'])
            body=request(controller)
            body['assessment_token']=controller.actions_snapshot()['visible_assessment_context']['token']
            self.assertTrue(controller.start_action('scan_nearby_unscanned',body)['accepted'])
            self.assertTrue(controller.close())


class VisibleVisionTests(unittest.TestCase):
    def image(self):
        image=Image.new('RGB',(2560,1440))
        rgb=np.zeros((40,40,3),np.uint8)
        rgb[:]=(110,90,70)
        rgb[::2]=(70,56,44)
        patch=Image.fromarray(rgb)
        for point in ((500,500),(1100,700),(2200,500),(500,1100),(500,50)):
            image.paste(patch,point)
        return image

    def test_clicks_spread_over_the_view_and_skip_a_far_cluster(self):
        from bsgo_offline.visible_scan_probe import next_candidate
        # Live: the largest proposals were one clump at 4.5-5.2 km.
        clump=[{'x':2000+i*40,'y':500,'area':900-i} for i in range(5)]
        spread=[{'x':400,'y':900,'area':100},{'x':1200,'y':1200,'area':90}]
        candidates=clump+spread
        first=next_candidate(candidates,[],[])
        self.assertEqual((first['x'],first['y']),(2000,500))
        second=next_candidate(candidates,[first],[])
        self.assertEqual((second['x'],second['y']),(400,900),'the farthest from what was clicked')
        # The first read beyond scanner range: its neighbours are skipped.
        after=next_candidate(candidates,[first,second],[first])
        self.assertEqual((after['x'],after['y']),(1200,1200))
        self.assertIsNone(next_candidate(clump,[clump[0]],[clump[0]]))

    def test_heading_points_at_empty_space_inside_the_densest_cluster(self):
        from bsgo_offline.visible_scan_vision import dense_heading
        image=Image.new('RGB',(2560,1440))
        rgb=np.zeros((40,40,3),np.uint8); rgb[:]=(110,90,70); rgb[::2]=(70,56,44)
        patch=Image.fromarray(rgb)
        cluster=[(1500,400),(1600,420),(1560,520),(1660,540),(1720,450)]
        for point in cluster+[(400,700)]:
            image.paste(patch,point)
        heading=dense_heading(image)
        self.assertEqual(heading['rocks'],5)
        self.assertTrue(1500<=heading['x']<=1760 and 400<=heading['y']<=580,heading)
        # On empty space: a click there steers instead of selecting a rock.
        self.assertFalse(any(x-30<=heading['x']<=x+70 and y-30<=heading['y']<=y+70 for x,y in cluster))
        self.assertIsNone(dense_heading(Image.new('RGB',(2560,1440))))

    def test_a_chosen_heading_may_be_any_cluster_of_three(self):
        # Rocks are everywhere: Auto-mine heads for a cluster picked at random, not the densest.
        from bsgo_offline.visible_scan_vision import dense_heading
        image=Image.new('RGB',(2560,1440))
        rgb=np.zeros((40,40,3),np.uint8); rgb[:]=(110,90,70); rgb[::2]=(70,56,44)
        patch=Image.fromarray(rgb)
        dense,small=[(1500,400),(1600,420),(1560,520),(1660,540),(1720,450)],[(500,450),(600,480),(560,560)]
        for point in dense+small:
            image.paste(patch,point)
        offered=[]
        def last(clusters):
            offered.append(len(clusters))
            return min(clusters,key=len)
        heading=dense_heading(image,choose=last)
        self.assertEqual(heading['rocks'],3)
        self.assertTrue(450<=heading['x']<=700 and 400<=heading['y']<=640,heading)
        self.assertGreaterEqual(offered[0],2,'both fields are offered')
        self.assertEqual(dense_heading(image)['rocks'],5,'without a choice: the densest')

    def test_a_turn_point_is_empty_space_at_the_right_edge_clear_of_rocks(self):
        from bsgo_offline.visible_scan_vision import turn_point
        image=Image.new('RGB',(3840,2160))
        point=turn_point(image)
        self.assertEqual(point,{'x':2925,'y':840},'native 1950, 560 at 4K')
        rgb=np.zeros((60,60,3),np.uint8); rgb[:]=(110,90,70); rgb[::2]=(70,56,44)
        image.paste(Image.fromarray(rgb),(2900,810))  # a rock right there
        moved=turn_point(image)
        self.assertNotEqual(moved,point)
        self.assertFalse(2900-45<=moved['x']<=2960+45 and 810-45<=moved['y']<=870+45,moved)
        hull=np.zeros((1440,2560,3),np.uint8); hull[:]=(120,120,120); hull[::3]=(60,60,60); hull[:,::4]=(170,170,170)
        self.assertIsNone(turn_point(Image.fromarray(hull)),'a textured surface filling the view: no click')
        # Open space before a bright nebula is even, not dark: still a place to turn by (live).
        nebula=np.full((1440,2560,3),(70,85,110),np.uint8)
        self.assertEqual(turn_point(Image.fromarray(nebula)),{'x':1950,'y':560})

    def test_texture_proposals_exclude_hud_own_ship_and_other_geometry(self):
        image=self.image()
        rows=visible_rock_candidates(image)
        self.assertEqual(len(rows),1,rows)
        self.assertTrue(500<=rows[0]['x']<=540)
        self.assertEqual(visible_rock_candidates(image.resize((1280,720))),[])

    def test_grey_rocks_on_space_and_in_front_of_a_planet_are_proposed(self):
        # Live 4K Vidofnir: no brown, every pass found nothing and the run roamed away.
        image=Image.new('RGB',(2560,1440),(8,9,12))
        image.paste((60,66,84),(1200,200,2560,700))  # a smooth bright planet
        rgb=np.zeros((40,40,3),np.uint8); rgb[:]=(70,72,84); rgb[::2]=(40,41,50)
        image.paste(Image.fromarray(rgb),(500,500))  # lit grey rock on dark space
        dark=np.zeros((40,40,3),np.uint8); dark[:]=(22,23,28); dark[::3]=(34,35,42)
        image.paste(Image.fromarray(dark),(1500,400))  # dark rock in front of the planet
        image.paste((40,220,60),(300,300,420,320))  # saturated quest text
        rows=visible_rock_candidates(image)
        found=sorted((row['x']//100,row['y']//100) for row in rows)
        self.assertEqual(found,[(5,5),(15,4)],rows)

    def test_a_bright_blue_white_star_is_not_a_rock(self):
        # Live Exrun: a third of the clicks that selected nothing were on such glows.
        image=Image.new('RGB',(2560,1440),(8,9,12))
        rgb=np.zeros((40,40,3),np.uint8); rgb[:]=(70,72,84); rgb[::2]=(40,41,50)
        image.paste(Image.fromarray(rgb),(500,500))  # lit grey rock
        yy,xx=np.mgrid[-10:10,-10:10]; glow=np.clip(1-np.hypot(xx,yy)/9,0,1)
        star=np.dstack([8+glow*180,9+glow*215,12+glow*243]).astype(np.uint8)  # bright core, blue-white
        image.paste(Image.fromarray(star),(1300,600))
        found=sorted((row['x']//100,row['y']//100) for row in visible_rock_candidates(image))
        self.assertEqual(found,[(5,5)])

    def test_a_shape_beside_a_ships_marker_label_is_not_a_rock(self):
        from PIL import ImageDraw
        image=Image.new('RGB',(2560,1440),(8,9,12))
        rgb=np.zeros((40,40,3),np.uint8); rgb[:]=(70,72,84); rgb[::2]=(40,41,50)
        image.paste(Image.fromarray(rgb),(500,500))  # a rock
        image.paste(Image.fromarray(rgb),(1500,500))  # a ship's hull, same texture...
        ImageDraw.Draw(image).rectangle((1495,560,1545,575),fill=(220,70,70))  # ...over its red distance label
        found=sorted((row['x']//100,row['y']//100) for row in visible_rock_candidates(image))
        self.assertEqual(found,[(5,5)])

    def test_a_small_lit_speck_on_dark_space_is_not_a_rock(self):
        # Live in Hatir: clicks on small bright debris (16 px, brightness 47) selected nothing.
        image=Image.new('RGB',(2560,1440),(8,9,12))
        rock=np.zeros((40,40,3),np.uint8); rock[:]=(70,72,84); rock[::2]=(40,41,50)
        image.paste(Image.fromarray(rock),(500,500))   # a rock, 40 px
        speck=np.zeros((16,16,3),np.uint8); speck[:]=(150,140,130); speck[::2]=(90,84,80)
        image.paste(Image.fromarray(speck),(1500,500))  # lit debris, 16 px
        found=sorted((row['x']//100,row['y']//100) for row in visible_rock_candidates(image))
        self.assertEqual(found,[(5,5)])

    def test_small_rocks_in_front_of_a_planet_but_not_its_clouds(self):
        # Live 4K Vidofnir: 10-25 px rocks before the planet; the box shows planet too.
        image=Image.new('RGB',(2560,1440),(8,9,12))
        image.paste((80,88,110),(1200,250,2000,900))  # bright planet
        image.paste((60,66,84),(1300,300,1330,318))  # a cloud patch: darker only
        rock=np.full((18,18,3),(80,88,110),np.uint8)
        rock[3:15,3:15]=(30,32,40)  # shadowed body
        rock[3:7,3:15]=(130,134,150)  # lit rim
        image.paste(Image.fromarray(rock),(1600,600))
        found=[(row['x']//100,row['y']//100) for row in visible_rock_candidates(image)]
        self.assertEqual(found,[(16,6)])

    def test_dark_rocks_before_a_streaky_nebula_but_not_its_soft_wisps(self):
        # Live 4K Spectris: dark rocks merged with bright nebula streaks; one proposal in view.
        from PIL import ImageFilter
        rng=np.random.default_rng(5)
        streaks=rng.integers(110,200,(36,64)).astype(np.uint8)
        nebula=Image.fromarray(np.stack([streaks]*3,axis=2)).resize((2560,1440),Image.BICUBIC)
        rock=Image.new('RGB',(30,30),(40,42,46))
        rock.paste((70,72,78),(4,4,14,14))  # a lit facet
        nebula.paste(rock,(1500,500))  # crisp edges
        wisp=Image.new('L',(80,80),0); wisp.paste(255,(20,20,60,60))
        wisp=wisp.filter(ImageFilter.GaussianBlur(12))
        nebula.paste(Image.new('RGB',(80,80),(60,62,66)),(800,500),wisp)  # soft dark patch
        nebula=nebula.filter(ImageFilter.GaussianBlur(1))  # rendered edges are antialiased
        found=[(row['x']//100,row['y']//100) for row in visible_rock_candidates(nebula)]
        self.assertIn((15,5),found)
        self.assertFalse(any(7<=x<=8 and 5<=y<=5 for x,y in found),found)

    def test_planetoids_and_their_crater_spots_are_not_proposed(self):
        # Live: the largest proposal was a planetoid; selecting it swung the view.
        rng=np.random.default_rng(3)
        image=Image.new('RGB',(2560,1440),(8,9,12))
        surface=rng.integers(5,120,(20,20)).astype(np.uint8)
        image.paste(Image.fromarray(np.stack([surface]*3,axis=2)).resize((240,240)),(300,250))
        image.paste((15,15,18),(480,420,500,440))  # a crater spot on its face
        from PIL import ImageFilter
        image=image.filter(ImageFilter.GaussianBlur(2))  # a rendered surface has soft shading
        rgb=np.zeros((40,40,3),np.uint8); rgb[:]=(70,72,84); rgb[::2]=(40,41,50)
        image.paste(Image.fromarray(rgb),(1700,400))  # an ordinary rock
        found=[(row['x']//100,row['y']//100) for row in visible_rock_candidates(image)]
        self.assertEqual(found,[(17,4)])

    def test_rocks_below_the_old_cut_are_proposed_but_not_the_hud(self):
        image=Image.new('RGB',(2560,1440),(8,9,12))
        rgb=np.zeros((40,40,3),np.uint8); rgb[:]=(70,72,84); rgb[::2]=(40,41,50)
        for point in ((800,1150),(1700,1000),(400,1100),(1250,1150)):  # field, field, chat, radar
            image.paste(Image.fromarray(rgb),point)
        found=sorted((row['x']//100,row['y']//100) for row in visible_rock_candidates(image))
        self.assertEqual(found,[(8,11),(17,10)])

    def test_view_guard_ignores_hud_and_rejects_scene_change(self):
        image=self.image()
        before=view_fingerprint(image)
        changed=image.copy()
        changed.paste('white',(2010,0,2560,1440))
        self.assertTrue(same_view(before,view_fingerprint(changed)))
        changed.paste('white',(0,200,2000,900))
        self.assertFalse(same_view(before,view_fingerprint(changed)))
