"""The upper-left HUD is read at its measured scale on other client sizes.

Fixtures keep only the card, button and speed regions of real frames: from a
3840 x 2160 client on 2026-10-25 (HUD factor 1.2975 of the native large HUD),
over a pink nebula with a target card, dark space, a bright planet, a fight
where every squadmate's energy was 0, solo without a squad, a selected asteroid
while mining, and two flights; from native 2560 x 1440 frames, one squad and
four speed readouts. The
squad values below were read off the frames by eye; the planet and no-energy
frames were not used to measure the font.
"""
import fixture_data  # noqa: F401  restores packed test images first
from pathlib import Path
import time
import unittest

import numpy as np
from PIL import Image

from bsgo_offline.hud_scale import (HudScaleTracker, ScaledFont, ScaledHudReader, detect_scale, ratio,
                                   read_speed, scaled)
from bsgo_offline.manual_assist import target_reading
from bsgo_offline.state import Snapshot
from bsgo_offline.native_capture import NativeFrame, WindowGeometry
from bsgo_offline.recognition import load_hud_reader
from bsgo_offline.selected_target import SelectedTargetReader
from bsgo_offline.game_state import GameStateReader
from bsgo_offline.selected_scan_vision import read_selected_marker
from bsgo_offline.squad_targets import read_squad_targets
from bsgo_offline.startup_layout import PROFILE, StartupHudRecognizer
from bsgo_offline.visible_scan_probe import VisibleSceneRecognizer, marker_matches
from bsgo_offline.visible_scan_vision import same_view, view_fingerprint, visible_rock_candidates


ROOT = Path(__file__).resolve().parent / "fixtures" / "hud_scale"
MARKERS = Path(__file__).resolve().parent / "fixtures" / "selected_scan_markers"
MEASURED = 1.2975


def image(name):
    with Image.open(ROOT / name) as opened:
        return opened.convert("RGB")


def bar_text(frame, scale, column, row, kind):
    x, y = 118 + 490 * column, 86 + 120.25 * row + (22 if kind == "energy" else 0)
    return ScaledFont().text(frame, scaled((x, y, x + 172, y + 22), scale), scale)


class HudScaleTests(unittest.TestCase):
    def test_scale_is_measured_on_every_4k_background_and_on_the_native_frame(self):
        for name, expected in (("oct25-4k-pink-target-card.png", MEASURED), ("oct25-4k-dark-three-buttons.png", MEASURED),
                               ("oct25-4k-no-energy.png", MEASURED), ("oct25-4k-bright-planet.png", MEASURED),
                               ("oct12-native-squad.png", 1.)):
            with self.subTest(name=name):
                scale, evidence = detect_scale(image(name))
                self.assertAlmostEqual(scale, expected, delta=.003)
                self.assertIn("card00", evidence["anchors"])

    def test_a_hud_outside_the_supported_scales_is_named_with_its_factor(self):
        # Live 2026-11-26: the game's UI Scale at 50% drew the HUD at 0.54; the panel said nothing clearer.
        native = image("oct12-native-squad.png")
        small = native.resize((round(native.width * .54), round(native.height * .54)), Image.LANCZOS)
        scale, evidence = detect_scale(small)
        self.assertIsNone(scale)
        self.assertEqual(evidence["reason"], "hud_too_small")
        self.assertAlmostEqual(evidence["measured"], .54, delta=.01)
        self.assertAlmostEqual(detect_scale(native)[0], 1., delta=.003)

    def test_red_bars_alone_anchor_the_scale_when_energy_is_empty(self):
        scale, evidence = detect_scale(image("oct25-4k-no-energy.png"))
        self.assertAlmostEqual(scale, MEASURED, delta=.003)
        self.assertGreaterEqual(evidence["corners"], 5)

    def test_solo_the_own_card_alone_gives_a_rough_scale(self):
        scale, evidence = detect_scale(image("oct25-4k-solo.png"))
        self.assertAlmostEqual(scale, MEASURED, delta=.01)
        self.assertEqual((evidence["anchors"], evidence["reach"]), (["card00"], 121))

    def test_no_hud_means_no_scale(self):
        scale, evidence = detect_scale(Image.new("RGB", (3840, 2160)))
        self.assertIsNone(scale)
        self.assertEqual(evidence["reason"], "own_ship_card_not_found")

    def test_bar_text_reads_on_frames_the_font_was_not_measured_from(self):
        cases = {"oct25-4k-no-energy.png": {
                     (0, 0): ("5005/5005", "0/977"), (0, 1): ("3930/4719", "0/750"), (0, 2): ("825/825", "0/150"),
                     (0, 3): ("2276/2276", "0/300"), (0, 4): ("2376/2846", "0/300"), (1, 0): ("4108/4719", "0/750"),
                     (1, 1): ("748/748", "0/150"), (1, 2): ("3889/4719", "0/750"), (1, 3): ("5518/5518", "0/791")},
                 "oct25-4k-bright-planet.png": {
                     (0, 0): ("5005/5005", "977/977"), (0, 1): ("4719/4719", "750/750"), (0, 2): ("825/825", "150/150"),
                     (0, 3): ("2276/2276", "300/300"), (0, 4): ("2846/2846", "300/300"), (1, 0): ("4609/4719", "750/750"),
                     (1, 1): ("748/748", "150/150"), (1, 2): ("4719/4719", "750/750"), (1, 3): ("5122/5518", "791/791")}}
        for name, values in cases.items():
            frame = image(name)
            scale, _ = detect_scale(frame)
            for (column, row), (hp, energy) in values.items():
                with self.subTest(name=name, column=column, row=row):
                    self.assertEqual(bar_text(frame, scale, column, row, "hp"), hp)
                    self.assertEqual(bar_text(frame, scale, column, row, "energy"), energy)

    def test_ratio_accepts_points_and_percent_only(self):
        self.assertEqual(ratio("1699/2835"), (1699, 2835, "points"))
        self.assertEqual(ratio("0/977"), (0, 977, "points"))
        self.assertEqual(ratio("90%"), (90, 100, "percent"))
        for text in (None, "", "2835/1699", "07/100", "101%", "1/2/3", "90%%"):
            self.assertIsNone(ratio(text))

    def test_squad_buttons_are_found_and_clicked_in_image_pixels(self):
        cases = {"oct25-4k-dark-three-buttons.png": {2: (435, 469), 7: (1071, 469), 8: (1071, 624)},
                 "oct25-4k-pink-target-card.png": {2: (434, 468), 3: (434, 623)},
                 "oct25-4k-no-energy.png": {3: (435, 625), 8: (1071, 625)},
                 "oct25-4k-bright-planet.png": {}}
        for name, expected in cases.items():
            with self.subTest(name=name):
                frame = image(name)
                found = read_squad_targets(frame, detect_scale(frame)[0])
                self.assertEqual([b["slot"] for b in found["buttons"]], list(expected))
                for button in found["buttons"]:
                    x, y = expected[button["slot"]]
                    self.assertLessEqual(abs(button["point"][0] - x) + abs(button["point"][1] - y), 3)
                    # Pale buttons over the pink nebula score lowest, still clear of empty slots.
                    self.assertGreaterEqual(button["score"], .6)

    def test_native_frame_reads_the_same_with_or_without_a_unit_scale(self):
        frame = image("oct12-native-squad.png")
        self.assertEqual(read_squad_targets(frame, 1.), read_squad_targets(frame))
        self.assertEqual([b["slot"] for b in read_squad_targets(frame)["buttons"]], [1, 3, 6, 7, 8])

    def test_scaled_target_card_reads_percent_hp_shield_and_range(self):
        reader = SelectedTargetReader(GameStateReader(load_hud_reader(PROFILE)._large).reader)
        frame = image("oct25-4k-pink-target-card.png")
        card = reader.read(frame, detect_scale(frame)[0])
        self.assertEqual({key: card[key] for key in ("present", "kind", "current_hp", "max_hp", "hp_unit",
                                                     "shield_current", "shield_max", "distance", "reason")},
                         {"present": True, "kind": None, "current_hp": 90, "max_hp": 100, "hp_unit": "percent",
                          "shield_current": 100, "shield_max": 100, "distance": 823, "reason": None})
        self.assertAlmostEqual(card["hp_fill"], .9, delta=.03)
        # A solo factor's error (about 8 px at the card) is corrected on the card's own bar.
        for rough in (1.306, 1.29):
            off = reader.read(frame, rough)
            self.assertEqual((off["current_hp"], off["distance"]), (90, 823))
            self.assertAlmostEqual(off["card_offset"], (MEASURED - rough) * 922, delta=2)
        # Without a confirmed scale the card stays unverified, and without a card it is unknown.
        self.assertEqual(reader.read(frame)["reason"], "target_layout_unverified")
        empty = image("oct25-4k-dark-three-buttons.png")
        self.assertIsNone(reader.read(empty, MEASURED)["present"])

    def test_tracker_confirms_after_three_agreeing_frames_and_restarts_per_context(self):
        frame, blank = image("oct25-4k-dark-three-buttons.png"), Image.new("RGB", (3840, 2160))
        tracker = HudScaleTracker()
        states = [tracker.update(frame, context="a") for _ in range(3)]
        self.assertEqual([s["status"] for s in states], ["confirming", "confirming", "confirmed"])
        self.assertAlmostEqual(states[-1]["scale"], MEASURED, delta=.003)
        # A frame without a HUD keeps the confirmed factor; a new capture does not.
        self.assertEqual(tracker.update(blank, context="a")["status"], "confirmed")
        self.assertEqual(tracker.update(frame, context="b")["status"], "confirming")

    def test_tracker_publishes_the_scale_from_the_farthest_anchors(self):
        solo, squad = image("oct25-4k-solo.png"), image("oct25-4k-dark-three-buttons.png")
        tracker = HudScaleTracker()
        for _ in range(3):
            state = tracker.update(solo, context="a")
        self.assertEqual(state["reach"], 121)
        state = tracker.update(squad, context="a")
        self.assertEqual(state["reach"], 611)
        self.assertAlmostEqual(state["scale"], MEASURED, delta=.002)
        # A clearly different factor in three agreeing frames is a new HUD setting.
        native = image("oct12-native-squad.png")
        states = [tracker.update(native, context="a") for _ in range(3)]
        self.assertEqual([round(s["scale"], 2) for s in states], [round(MEASURED, 2), round(MEASURED, 2), 1.])

    def test_one_misread_frame_keeps_the_confirmed_hud_factor(self):
        # Live 2026-12-13 in Hatir (HUD 0.7028): one frame matched a squad corner in scenery and
        # measured 0.65; starting over left hull and speed unread and ended the scan pass.
        good, odd = image("dec13-2560-hud-070-card-over-planetoid.png"), image("dec13-2560-hud-070-misread-065.png")
        self.assertEqual(detect_scale(odd)[0], .65)
        tracker = HudScaleTracker()
        for _ in range(3):
            tracker.update(good, context="a")
        state = tracker.update(odd, context="a")
        self.assertEqual((state["status"], state["scale"]), ("confirmed", .7028))
        self.assertEqual(tracker.update(good, context="a")["scale"], .7028)

    def test_recognizer_publishes_scale_buttons_and_card_once_confirmed(self):
        pixels = image("oct25-4k-pink-target-card.png")
        reader = StartupHudRecognizer((3840, 2160), mining_enabled_provider=lambda: False)
        for sequence in range(1, 4):
            at = time.monotonic()
            frame = NativeFrame(sequence, 1, PROFILE, at, *pixels.size, pixels.tobytes(),
                                WindowGeometry(1, 2, "scaled fixture", pixels.size, (0, 0)))
            fields = reader(frame).fields
            if sequence < 3:
                self.assertFalse(fields["squad_targets"].valid)
        self.assertEqual(fields["hud_scale"].value["status"], "confirmed")
        self.assertEqual([b["slot"] for b in fields["squad_targets"].value["buttons"]], [2, 3])
        self.assertEqual(fields["selected_target"].value["distance"], 823)
        self.assertFalse(reader.layout.control_supported)
        for name in ("npc_fight", "scan_selected", "auto_scan_selected", "scan_nearby_unscanned"):
            self.assertTrue(reader.layout.routine_supported(name))
        self.assertFalse(reader.layout.routine_supported("approach_current_target"))


WINDOWED = .8657   # 2560 x 1440 windowed client on 2026-10-26


class WindowedHudTests(unittest.TestCase):
    """The game now draws its HUD by window height, so 2560 x 1440 is the native
    large HUD at 0.866, read with the font's windowed set. Values read by eye; the
    set was measured on other frames of the same session."""
    def native_frames(self, pixels, count=3):
        reader = StartupHudRecognizer((2560, 1440), mining_enabled_provider=lambda: False)
        for sequence in range(1, count + 1):
            frame = NativeFrame(sequence, 1, PROFILE, time.monotonic(), *pixels.size, pixels.tobytes(),
                                WindowGeometry(1, 2, "windowed fixture", pixels.size, (0, 0)))
            fields = reader(frame).fields
        return reader, fields

    def test_scale_bars_buttons_and_npc_card_read_at_the_windowed_size(self):
        frame = image("oct26-windowed-npc-card.png")
        scale = detect_scale(frame)[0]
        self.assertAlmostEqual(scale, WINDOWED, delta=.002)
        expected = {(0, 0): ("5005/5005", "821/977"), (0, 1): ("4428/6160", "678/850"),
                    (0, 2): ("2938/4719", "710/750"), (0, 3): ("4719/4719", "624/750"),
                    (0, 4): ("4719/4719", "675/750"), (1, 0): ("2090/2090", "274/350"),
                    (1, 1): ("4381/5005", "782/900"), (1, 2): ("5005/5005", "734/900")}
        for (column, row), values in expected.items():
            with self.subTest(card=(column, row)):
                self.assertEqual((bar_text(frame, scale, column, row, "hp"),
                                  bar_text(frame, scale, column, row, "energy")), values)
        self.assertEqual([b["slot"] for b in read_squad_targets(frame, scale)["buttons"]], [1, 2, 3, 4, 5, 6, 7])
        card = ScaledHudReader().read(frame, scale)["card"]
        self.assertEqual({key: card[key] for key in ("kind", "current_hp", "max_hp", "shield_current", "distance")},
                         {"kind": None, "current_hp": 1915, "max_hp": 4549, "shield_current": 1093, "distance": 1327})

    def test_platform_card_reads_at_a_hud_size_the_font_was_not_measured_at(self):
        # 2650 x 1883 window, HUD 1.136: no rasters at this size; 1, 3 and 5 failed before grid matching.
        for name, hp in (("oct29-windowed-platform-selected.png", 1250), ("oct29-windowed-platform-slot6-on.png", 903)):
            with self.subTest(frame=name):
                frame = image(name)
                scale = detect_scale(frame)[0]
                self.assertAlmostEqual(scale, 1.136, delta=.006)
                card = ScaledHudReader().read(frame, scale)["card"]
                self.assertEqual({key: card[key] for key in ("kind", "current_hp", "max_hp", "shield_current",
                                                             "shield_max", "distance")},
                                 {"kind": None, "current_hp": hp, "max_hp": 1250, "shield_current": 200,
                                  "shield_max": 200, "distance": 2617})
        self.assertIsNone(ScaledHudReader().read(image("oct29-windowed-no-target.png"), 1.136)["card"]["present"])

    def test_card_hp_reads_with_a_bright_asteroid_behind_the_card(self):
        # White rock beside the bars voided two of the three thresholds; the range below the
        # portrait sits on the rock and stays unread.
        card = ScaledHudReader().read(image("oct29-4k-card-over-asteroid.png"), 1.2972)["card"]
        self.assertEqual((card["present"], card["current_hp"], card["max_hp"]), (True, 825, 825))

    def test_the_range_under_the_bracket_stands_in_for_an_unreadable_card_range(self):
        from PIL import ImageDraw
        frame = image("oct29-4k-asteroid-947-selected.png")
        self.assertEqual(ScaledHudReader().read(frame, 1.2972)["distance"], 947)
        # White-lit rock behind the card's range (live): only the bracket's label is left.
        ImageDraw.Draw(frame).rectangle(scaled((828, 150, 930, 182), 1.2972), fill=(235, 238, 242))
        raw = ScaledHudReader().read(frame, 1.2972)
        self.assertIsNone(raw["card"]["distance"])
        self.assertEqual((raw["asteroid_selected"], raw["distance"]), (True, 947))

    def test_a_selected_asteroid_reads_with_a_sunlit_planetoid_behind_the_card(self):
        # Live 2026-12-13 in Hatir (HUD 0.7028): the planetoid lit the card's title, range and
        # the rows above its HP bar; every click selected a rock and none counted. The HP reads
        # with the scenery at the box edges dropped, the world label names the asteroid and
        # gives the range.
        frame = image("dec13-2560-hud-070-card-over-planetoid.png")
        raw = ScaledHudReader().read(frame, detect_scale(frame)[0])
        self.assertEqual((raw["asteroid_selected"], raw["target_current_hp"], raw["target_max_hp"],
                          raw["distance"], raw["hull_current"], raw["speed"]), (True, 4841, 4841, 864, 5005, 0.))

    def test_an_npc_card_is_never_taken_for_an_asteroid_by_a_world_label(self):
        # Its shield bar is filled: the label search does not run (and finds no asteroid).
        frame = image("oct29-4k-card-over-asteroid.png")
        self.assertIsNot(ScaledHudReader().read(frame, 1.2972)["asteroid_selected"], True)

    def test_card_hp_reads_before_a_bright_nebula_by_several_strategies(self):
        # Only one brightness threshold read it; the range below the portrait is lost on white rock.
        card = ScaledHudReader().read(image("oct29-4k-card-before-bright-nebula.png"), 1.2972)["card"]
        self.assertEqual((card["present"], card["current_hp"], card["max_hp"], card["distance"]), (True, 3069, 3069, None))

    def test_speed_reads_with_stars_behind_the_readout(self):
        self.assertEqual(read_speed(image("oct29-4k-speed-0-over-nebula.png"), 1.2972), 0.0)

    def test_asteroid_title_reads_at_the_windowed_size(self):
        frame = image("oct26-windowed-asteroid.png")
        raw = ScaledHudReader().read(frame, detect_scale(frame)[0])
        self.assertEqual((raw["asteroid_selected"], raw["target_current_hp"], raw["target_max_hp"], raw["distance"]),
                         (True, 4717, 4717, 2322))

    def test_a_hud_scaled_up_in_game_reads_hull_card_and_speed(self):
        # Live 2026-11-22: the HUD set larger in game (factor 1.01 on a 2560 x 1440 client) read no
        # hull, so the Spectris farm's clicks were all refused; its 1 and / draw wider than before,
        # the slash drops out of the brightness masks and the speed digits are thin outlines.
        frame = image("nov22-2560-hud-101-drone-card.png")
        scale = detect_scale(frame)[0]
        self.assertAlmostEqual(scale, 1.0099, delta=.002)
        read = ScaledHudReader().read(frame, scale)
        card = read["card"]
        self.assertEqual((read["hull_current"], read["hull_max"], read["speed"]), (7147, 7147, 0.))
        self.assertEqual((card["current_hp"], card["max_hp"], card["shield_current"], card["shield_max"],
                          card["distance"]), (825, 825, 150, 150, 2377))

    def test_a_damaged_hull_at_a_hud_of_1_01_reads_its_3_and_6(self):
        # Live 2026-11-22: 6835/7147 read nothing; the 1.01 set had no 3 or 6. Its factor measured
        # 1.0099 or 1.0165 frame to frame (only the hull region is kept: no card to measure it by).
        frame = image("nov22-2560-hud-101-hull-6835.png")
        for scale in (1.0099, 1.0165):
            read = ScaledHudReader().read(frame, scale)
            self.assertEqual((read["hull_current"], read["hull_max"]), (6835, 7147), scale)

    def test_a_hud_of_0_76_reads_the_hull_and_a_platform_card_past_their_thin_slash(self):
        # Live 2026-11-24, a 1920 x 1080 window in Bonamist: the slash broke into dots a row apart,
        # taken for stars, and hull and card read nothing. Bonamist's platform: 4250 HP, 500 shield.
        frame = image("nov24-1920-hud-076-hull-and-platform-card.png")
        for scale in (0.7571, 0.7603):
            read = ScaledHudReader().read(frame, scale)
            card = read["card"]
            self.assertEqual((read["hull_current"], read["hull_max"], read["energy_current"], read["energy_max"],
                              card["current_hp"], card["max_hp"], card["shield_current"], card["shield_max"]),
                             (7147, 7147, 750, 750, 4250, 4250, 500, 500), scale)

    def test_native_size_switches_to_the_scaled_readers_for_a_smaller_hud(self):
        reader, fields = self.native_frames(image("oct26-windowed-npc-card.png"))
        self.assertEqual(fields["hud_scale"].value["status"], "confirmed")
        self.assertEqual(len(fields["squad_targets"].value["buttons"]), 7)
        self.assertEqual(fields["selected_target"].value["current_hp"], 1915)
        self.assertEqual(fields["ship_telemetry"].value["hull_current"], 5005)
        # The fixed-box check stands down rather than reporting a mismatch.
        self.assertFalse(fields["hud_layout"].valid)
        self.assertEqual(fields["hud_layout"].reason, "measured_hud_scale")
        self.assertTrue(reader.layout.control_supported)

    def test_a_hud_one_percent_over_native_uses_the_scaled_readers(self):
        # Live 2026-11-22: a HUD at 1.0099 counted as native under a 2% band, and the fixed
        # boxes, 3 px off there, read no hull; the Spectris farm then refused every click.
        reader, fields = self.native_frames(image("nov22-2560-hud-101-drone-card.png"))
        self.assertEqual((fields["hud_scale"].value["status"], fields["hud_scale"].value["scale"]),
                         ("confirmed", 1.0099))
        self.assertEqual(fields["ship_telemetry"].value["hull_current"], 7147)

    def test_native_size_keeps_the_profile_boxes_for_the_native_hud(self):
        _, fields = self.native_frames(image("oct12-native-squad.png"))
        self.assertEqual(fields["hud_scale"].value["status"], "native")
        self.assertEqual([b["slot"] for b in fields["squad_targets"].value["buttons"]], [1, 3, 6, 7, 8])


class ScaledMiningTests(unittest.TestCase):
    """The fields the scan routines read, at 4K, from the same startup calibration."""
    def test_seven_segment_speed_reads_at_both_scales(self):
        for name, scale, expected in (("oct25-4k-speed-15-6.png", MEASURED, 15.6),
                                      ("oct25-4k-speed-49-3.png", MEASURED, 49.3),
                                      ("oct25-4k-asteroid-selected.png", MEASURED, 0.),
                                      ("oct12-native-speed-30-6.png", 1., 30.6),
                                      ("oct12-native-speed-24-9.png", 1., 24.9),
                                      # An orange label lies behind the first digit's left half only.
                                      ("oct12-native-speed-0-6-overlay.png", 1., .6),
                                      # A label half covers the digits: unknown, never another number.
                                      ("oct12-native-speed-13-1.png", 1., None)):
            with self.subTest(name=name):
                self.assertEqual(read_speed(image(name), scale), expected)

    def test_asteroid_card_title_hp_and_range_at_4k(self):
        raw = ScaledHudReader().read(image("oct25-4k-asteroid-selected.png"), MEASURED)
        self.assertEqual({key: raw[key] for key in ("distance", "speed", "asteroid_selected", "target_max_hp",
                                                   "target_current_hp", "target_identity", "hull_current",
                                                   "hull_max", "energy_current", "energy_max")},
                         {"distance": 181, "speed": 0., "asteroid_selected": True, "target_max_hp": 5446,
                          "target_current_hp": 5446, "target_identity": "asteroid:hp:5446",
                          "hull_current": 5005, "hull_max": 5005, "energy_current": 977, "energy_max": 977})
        self.assertEqual(len(raw["target_portrait"]), 144)

    def test_another_card_is_not_an_asteroid_and_has_no_target_fields(self):
        raw = ScaledHudReader().read(image("oct25-4k-pink-target-card.png"), MEASURED)
        self.assertEqual(raw["card"]["distance"], 823, "the card itself still reads")
        self.assertFalse(raw["asteroid_selected"])
        self.assertTrue(all(raw[key] is None for key in ("target_max_hp", "target_current_hp",
                                                         "target_identity", "target_portrait")))

    def test_calibrated_recognizer_makes_a_selected_asteroid_ready_to_scan(self):
        pixels = image("oct25-4k-asteroid-selected.png")
        geometry = WindowGeometry(1, 2, "scaled fixture", pixels.size, (0, 0))
        calibration = HudScaleTracker()
        reader = StartupHudRecognizer((3840, 2160), hud_scale=calibration)
        def frame(recognizer, sequence, epoch=1):
            at = time.monotonic()
            result = recognizer(NativeFrame(sequence, epoch, PROFILE, at, *pixels.size, pixels.tobytes(), geometry))
            return result, Snapshot(sequence, epoch, sequence, at, at, PROFILE, pixels.size,
                                    result.fields, result.healthy, result.reason)
        for sequence in range(1, 4):
            result, snapshot = frame(reader, sequence)
        evidence = result.fields["ocr_evidence"].value["startup_calibration"]
        self.assertEqual((evidence["status"], evidence["method"]), ("registered", "measured_hud_scale"))
        pin, invalid = target_reading(snapshot, snapshot.acquired_at, for_scan=True)
        self.assertIsNone(invalid)
        self.assertEqual((pin["distance"], pin["target_identity"]), (181, "asteroid:hp:5446"))
        self.assertEqual(result.fields["ship_telemetry"].value["energy_current"], 977)
        # A routine's own recognizer, on its own capture session, starts calibrated.
        routine = StartupHudRecognizer((3840, 2160), hud_scale=calibration)
        result, _ = frame(routine, 1, epoch=2)
        self.assertEqual(result.fields["distance"].value, 181)


class ScaledSceneTests(unittest.TestCase):
    """Scan this view at full-screen 4K: rock proposals and the selected asteroid's world label."""
    def setUp(self):
        # read_selected_marker remembers where it last found the label; start each test afresh.
        from bsgo_offline import selected_scan_vision
        selected_scan_vision._PHASE.update(last=1., size=None, box=None, missed=0)

    def test_world_label_of_the_selected_asteroid_is_found_on_a_4k_frame(self):
        # The saved frame's label and icon (an unscanned grey rock, 181 m away).
        box, classified, reason = read_selected_marker(image("oct25-4k-asteroid-selected.png"),
                                                       selected_asteroid_verified=True, hud_scale=MEASURED)
        self.assertEqual(reason, "measured_world_label_located")
        self.assertEqual(box, (1724, 1121, 1797, 1178))
        self.assertEqual(classified.scan_state, "unknown")
        # Without a measured scale, another size is not read at all.
        self.assertEqual(read_selected_marker(image("oct25-4k-asteroid-selected.png"),
                                              selected_asteroid_verified=True)[2], "hud_scale_unverified")

    def test_scan_colours_read_at_the_hud_scale(self):
        # Native marker crops drawn at the 4K HUD scale keep their scanned / unscanned reading.
        # (Scan 37's translucent label does not survive being resampled twice; it stays unknown.)
        for number in (36, 38):
            for state in ("unscanned", "scanned"):
                with Image.open(MARKERS / f"scan{number}-{state}-marker.png") as fragment:
                    fragment = fragment.convert("RGB")
                    large = fragment.resize((round(fragment.width * MEASURED), round(fragment.height * MEASURED)),
                                            Image.LANCZOS)
                frame = Image.new("RGB", (3840, 2160))
                frame.paste(large, (1500, 700))
                box, classified, _ = read_selected_marker(frame, selected_asteroid_verified=True, hud_scale=MEASURED)
                self.assertIsNotNone(box, (number, state))
                self.assertEqual(classified.scan_state, "scanned" if state == "scanned" else "unknown",
                                 (number, state))

    def test_rock_proposals_map_back_to_4k_pixels(self):
        frame = Image.new("RGB", (2560, 1440))
        rock = np.zeros((40, 40, 3), np.uint8)
        rock[:] = (110, 90, 70)
        rock[::2] = (70, 56, 44)
        frame.paste(Image.fromarray(rock), (500, 500))
        native = visible_rock_candidates(frame)
        large = visible_rock_candidates(frame.resize((3840, 2160), Image.NEAREST))
        self.assertEqual(len(native), 1)
        self.assertEqual(len(large), 1)
        self.assertLessEqual(abs(large[0]["x"] - native[0]["x"] * 1.5), 2)
        self.assertLessEqual(abs(large[0]["y"] - native[0]["y"] * 1.5), 2)
        self.assertTrue(same_view(view_fingerprint(frame), view_fingerprint(frame.resize((3840, 2160)))))
        # Other aspect ratios and smaller windows are not proposed.
        self.assertEqual(visible_rock_candidates(frame.resize((3229, 1828))), [])

    def test_scene_recognizer_pairs_4k_label_with_a_clicked_rock(self):
        pixels = image("oct25-4k-asteroid-selected.png")
        reader = StartupHudRecognizer((3840, 2160), hud_scale=HudScaleTracker())
        scenes = VisibleSceneRecognizer(reader)
        geometry = WindowGeometry(1, 2, "scaled fixture", pixels.size, (0, 0))
        for sequence in range(1, 4):
            at = time.monotonic()
            scenes(NativeFrame(sequence, 1, PROFILE, at, *pixels.size, pixels.tobytes(), geometry))
        scene = scenes.scenes[-1][2]
        # A solo frame's factor (1.2961 here) moves the box by a pixel or two.
        self.assertTrue(all(abs(a - b) <= 3 for a, b in zip(scene["marker"], (1724, 1121, 1797, 1178))),
                        scene["marker"])
        # Nearness is measured in native px: 60 native px is 90 px on this frame.
        centre = {"x": 1760, "y": 1150, "unit": 1.5}
        self.assertTrue(marker_matches(scene, {**centre, "x": 1760 + 85}))
        self.assertFalse(marker_matches(scene, {**centre, "x": 1760 + 95}))


class SpeedSceneryTests(unittest.TestCase):
    def test_the_speed_reads_with_bright_rock_bits_around_the_digits(self):
        # Live: a sunlit rock behind the readout left bits above, beside and right of "0.0".
        from bsgo_offline.hud_scale import read_speed_mask, read_speed_scenery
        mask = np.zeros((48, 126), bool)
        def zero(left, top=11, h=27, w=17, t=3):
            mask[top:top + t, left + 2:left + w - 2] = True              # a top
            mask[top + h - t:top + h, left + 2:left + w - 2] = True      # d bottom
            for x in (left, left + w - t):                               # f/e left, b/c right
                mask[top + 2:top + h // 2 - 1, x:x + t] = True
                mask[top + h // 2 + 1:top + h - 2, x:x + t] = True
        zero(47)
        mask[34:38, 69:73] = True  # the dot on the baseline
        zero(77)
        mask[3:8, 41:50] = True    # rock above the first digit
        mask[20:34, 10:40] = True  # rock left of the number
        mask[15:26, 108:120] = True  # rock right of it
        self.assertIsNone(read_speed_mask(mask, 1.2972), "the plain reading gives up")
        self.assertEqual(read_speed_scenery(mask, 1.2972), 0.)


class ScannedTintTests(unittest.TestCase):
    def test_a_dark_blue_water_rock_is_found_and_dark_sky_is_not(self):
        # Live in a dark patch of Hatir: Water rocks read hue 141-148 at value 28-57.
        from bsgo_offline.visible_scan_vision import scanned_rocks
        frame = Image.new("RGB", (2560, 1440), (6, 4, 4))
        dark_blue = Image.new("HSV", (40, 34), (144, 255, 45)).convert("RGB")
        frame.paste(dark_blue, (1400, 600))
        rows = scanned_rocks(frame, ("Water",))
        self.assertEqual(len(rows), 1)
        self.assertTrue(1400 <= rows[0]["x"] < 1440 and 600 <= rows[0]["y"] < 634)
        self.assertEqual(scanned_rocks(Image.new("RGB", (2560, 1440), (6, 4, 4)), ("Water",)), [])


class BlobTests(unittest.TestCase):
    """The OpenCV blob helpers keep the Python versions' results (and order)."""
    def test_despeckle_drops_8_connected_blobs_up_to_the_limit(self):
        from bsgo_offline.hud_scale import despeckle
        mask = np.zeros((6, 9), bool)
        mask[1, 1] = mask[2, 2] = True          # two pixels touching at a corner: one blob of 2
        mask[1:5, 5:8] = True                   # a 12 pixel glyph
        kept = despeckle(mask, 2)
        self.assertFalse(kept[:, :4].any())
        self.assertEqual(int(kept.sum()), 12)
        self.assertTrue(despeckle(mask, 1)[1, 1], "a blob of 2 stays at limit 1")

    def test_components_come_in_order_of_their_first_pixel(self):
        from bsgo_offline.visible_scan_vision import _components
        mask = np.array([[0, 0, 0, 0, 1],
                         [0, 1, 0, 1, 0],
                         [1, 0, 0, 0, 1]], bool)
        # The right blob's first pixel (row 0) comes before the left one's (row 1).
        self.assertEqual(_components(mask), [[3, 0, 5, 3, 3], [0, 1, 2, 3, 2]])

    def test_clear_edges_keeps_only_blobs_off_the_border(self):
        from bsgo_offline.hud_scale import clear_edges
        mask = np.zeros((5, 8), bool)
        mask[1:4, 2] = True
        mask[2:4, 6:8] = True                   # scenery reaching in from the right edge
        self.assertEqual(np.argwhere(clear_edges(mask)).tolist(), [[1, 2], [2, 2], [3, 2]])


class MarkerSearchTests(unittest.TestCase):
    def setUp(self):
        # read_selected_marker remembers where it last found the label; start each test afresh.
        from bsgo_offline import selected_scan_vision
        selected_scan_vision._PHASE.update(last=1., size=None, box=None, missed=0)

    def test_the_label_is_found_again_after_frames_without_it(self):
        from bsgo_offline import selected_scan_vision
        frame = image("oct25-4k-asteroid-selected.png")
        empty = Image.new("RGB", frame.size)
        first = read_selected_marker(frame, selected_asteroid_verified=True, hud_scale=MEASURED)[0]
        self.assertIsNotNone(first)
        for _ in range(3):  # no label: one whole-view try a frame from here on
            self.assertIsNone(read_selected_marker(empty, selected_asteroid_verified=True, hud_scale=MEASURED)[0])
        self.assertEqual(selected_scan_vision._PHASE["missed"], 3)
        found = [read_selected_marker(frame, selected_asteroid_verified=True, hud_scale=MEASURED)[0]
                 for _ in range(3)]
        self.assertTrue(any(box and all(abs(a - b) <= 3 for a, b in zip(box, first)) for box in found))
        self.assertEqual(selected_scan_vision._PHASE["missed"], 0)


class NativeCardFallbackTests(unittest.TestCase):
    """Native 2560 x 1440 frames from Hatir, 2026-11-26/27, kept to the own card, the target card
    and the selected rock's bracket; values read by eye. Live, the native reader gave no rock HP or
    no range on each, every click on such a rock counted as nothing selected, and runs ended
    field_dry and no_rocks_in_view with wanted rocks in view."""
    def setUp(self):
        from bsgo_offline import selected_scan_vision
        selected_scan_vision._PHASE.update(last=1., size=None, box=None, missed=0)

    def read(self, name):
        pixels = image(name)
        reader = StartupHudRecognizer((2560, 1440), mining_enabled_provider=lambda: True)
        for sequence in range(1, 4):
            frame = NativeFrame(sequence, 1, PROFILE, time.monotonic(), *pixels.size, pixels.tobytes(),
                                WindowGeometry(1, 2, "native fixture", pixels.size, (0, 0)))
            fields = reader(frame).fields
        self.assertEqual(fields["hud_scale"].value["status"], "native")
        return tuple(fields[name].value for name in
                     ("asteroid_selected", "target_identity", "target_current_hp", "distance"))

    def test_a_part_mined_rock_reads_with_the_fill_edge_under_its_digits(self):
        self.assertEqual(self.read("nov27-native-part-mined-1858-of-3446.png"),
                         (True, "asteroid:hp:3446", 1858, 1236))
        self.assertEqual(self.read("nov27-native-part-mined-5189-of-5648.png"),
                         (True, "asteroid:hp:5648", 5189, 1281))

    def test_a_planetoid_behind_the_card_leaves_the_range_under_the_bracket(self):
        self.assertEqual(self.read("nov27-native-planetoid-behind-card-2659.png"),
                         (True, "asteroid:hp:5827", 5827, 2659))
        self.assertEqual(self.read("nov27-native-planetoid-behind-card-2388.png"),
                         (True, "asteroid:hp:5702", 5702, 2388))

    def test_no_range_is_made_up_where_no_label_shows(self):
        frame = image("nov27-native-planetoid-behind-card-2659.png")
        from bsgo_offline.selected_scan_vision import read_label_distance
        self.assertIsNone(read_label_distance(Image.new("RGB", frame.size), (152, 533, 208, 577), 1., ScaledFont()))


if __name__ == "__main__":
    unittest.main()
