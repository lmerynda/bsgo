"""Weapon slots and hostile markers on real Spectris frames.

Fixtures keep the card, weapon-slot and part of the world regions of frames from
a 2650 x 1883 client (HUD 1.1357) on 2026-10-29: a Light Interdiction Platform
selected (in the right rockets' arc), the same with slot 6 toggled on, no
target, and drones' distance labels around the ship. Values read off by eye.
"""
import fixture_data  # noqa: F401  restores packed test images first
from pathlib import Path
import unittest

from PIL import Image

from bsgo_offline.spectris_vision import colour_markers, hostile_markers
from bsgo_offline.weapon_slots import side_states, slot_states

ROOT = Path(__file__).resolve().parent / "fixtures" / "hud_scale"
SCALE = 1.1357


def image(name):
    with Image.open(ROOT / name) as opened:
        return opened.convert("RGB")


def lit(states, key):
    return sorted(slot for slot, state in states.items() if state[key])


class SlotTests(unittest.TestCase):
    def test_a_target_on_the_right_lights_slots_6_to_8(self):
        states = slot_states(image("oct29-windowed-platform-selected.png"), SCALE)
        self.assertEqual((lit(states, "in_arc"), lit(states, "active")), ([6, 7, 8], []))
        self.assertEqual(side_states(states), {"left": {"active": False, "in_arc": False},
                                               "right": {"active": False, "in_arc": True}})

    def test_a_toggled_slot_shows_its_white_outline(self):
        states = slot_states(image("oct29-windowed-platform-slot6-on.png"), SCALE)
        self.assertEqual((lit(states, "in_arc"), lit(states, "active")), ([6, 7, 8], [6]))
        self.assertTrue(side_states(states)["right"]["active"])

    def test_without_a_target_no_slot_is_lit(self):
        states = slot_states(image("oct29-windowed-no-target.png"), SCALE)
        self.assertEqual((lit(states, "in_arc"), lit(states, "active")), ([], []))


class MarkerTests(unittest.TestCase):
    def test_drone_labels_read_as_distances_with_the_icon_above(self):
        markers = hostile_markers(image("oct29-windowed-drone-markers.png"), SCALE)
        read = {m["distance"]: (m["x"], m["y"]) for m in markers}
        # (x, y): the icon's centre above each label, where the click goes.
        for distance, (x, y) in {2902: (1352, 1215), 2729: (1269, 1289), 2864: (1551, 1341),
                                 2394: (1680, 1633)}.items():
            with self.subTest(distance=distance):
                self.assertIn(distance, read)
                self.assertLess(abs(read[distance][0] - x) + abs(read[distance][1] - y), 4)

    def test_a_faint_icon_still_marks_a_drone(self):
        # Live: faint triangles ((60, 48, 15)) sat a little low, and two drones in range were never clicked.
        frame = image("oct29-windowed-drone-markers.png")
        box = (1636, 1601, 1726, 1640)  # above the 2394 drone's label (its digits start at row 1641)
        icon = frame.crop(box).point(lambda v: int(v * .89))  # brightest pixel 76 -> 68, as live
        frame.paste(icon, box[:2])
        self.assertIn(2394, [m["distance"] for m in hostile_markers(frame, SCALE)])

    def test_neither_the_selected_platform_nor_its_name_is_offered(self):
        # Its icon sits in the red bracket (it is selected already); "LIGHT INTERDICTION
        # PLATFORM" is yellow too, but letters are not a distance and have no icon above.
        markers = hostile_markers(image("oct29-windowed-platform-selected.png"), SCALE)
        self.assertNotIn(2617, [m["distance"] for m in markers])
        self.assertFalse([m for m in markers if 1370 <= m["label"][1] <= 1400], "nothing on the name's row")
        self.assertIn(2487, [m["distance"] for m in markers])

    def test_the_live_3915_label_with_a_rock_on_its_5_is_not_read_as_391(self):
        # Live 4K Hatir (threat.png): the guard stopped Auto-mine for an enemy "at 391 m".
        from bsgo_offline.spectris_vision import colour_markers
        frame = Image.open(ROOT / "oct30-4k-yellow-3915-rock-on-digit.png").convert("RGB")
        self.assertNotIn(391, [m["distance"] for m in colour_markers(frame, 1.2972, "yellow")])

    def test_a_label_spoiled_by_scenery_against_a_digit_is_dropped_not_cut_short(self):
        # Live: a rock against the last digit of "3915" left "391", a threat stop at 391 m.
        import json
        import numpy as np
        from bsgo_offline.hud_scale import ScaledFont
        from bsgo_offline.spectris_vision import _labels
        sets = json.loads((Path(__file__).resolve().parents[1] / "bsgo_offline" / "scaled-hud-font.json")
                          .read_text(encoding="utf-8"))["sets"]
        glyphs = next(s for s in sets if s["name"].startswith("marker-label"))["glyphs"]
        def label(blob):
            mask = np.zeros((30, 120), bool)
            x = 10
            for char in "3915":
                rows = np.array([[c == "1" for c in row] for row in glyphs[char][0]])
                mask[5:5 + rows.shape[0], x:x + rows.shape[1]] = rows
                x += rows.shape[1] + 3
            if blob:
                mask[6:22, x - 1:x + 14] = True  # a rock touching the 5
            return mask
        font = ScaledFont()
        self.assertEqual([found[-1] for found in _labels(label(False), 1.2972, font)], [3915])
        self.assertEqual(_labels(label(True), 1.2972, font), [], "unreadable, not 391")

    def test_a_hostile_players_blue_label_reads_with_its_distance(self):
        # Live 4K Exrun: this player then destroyed the mining ship in 40 s.
        self.assertEqual(colour_markers(image("oct29-4k-hostile-player-449.png"), 1.2972, "blue"),
                         [{"x": 2520, "y": 1284, "distance": 449, "colour": "blue"}])
        self.assertEqual(colour_markers(image("oct29-4k-card-before-bright-nebula.png"), 1.2972, "blue"), [],
                         "a blue nebula is not a label")

    def test_a_blue_label_among_the_radar_controls_is_not_a_player(self):
        # Live in Spectris: the farm stopped for a "player at 392 m" nobody could see.
        frame = image("oct29-4k-hostile-player-449.png")
        label = frame.crop((2470, 1262, 2570, 1306))
        frame.paste(label, (1640, 1740))
        self.assertEqual(colour_markers(frame, 1.2972, "blue"), [{"x": 2520, "y": 1284, "distance": 449, "colour": "blue"}])

    def test_a_label_against_a_hud_panel_is_dropped_as_maybe_cut(self):
        # Its digits may run on under the panel: a "4392" there reads "392".
        frame = image("oct29-4k-hostile-player-449.png")
        label = frame.crop((2470, 1262, 2570, 1306))
        # The crop's digits span x 25-74. The chat panel's right edge is x 1152.
        frame.paste(label, (1152 - 25 - 15, 1600))  # first digit partly under the panel
        frame.paste(label, (1152 - 25 + 3, 1700))   # whole, but right against the edge
        frame.paste(label, (1400, 1500))        # clear of every panel
        self.assertEqual(colour_markers(frame, 1.2972, "blue"), [{"x": 2520, "y": 1284, "distance": 449, "colour": "blue"},
                                                         {"x": 1450, "y": 1522, "distance": 449, "colour": "blue"}])

    def test_three_digits_among_other_labels_are_not_a_near_player(self):
        # Live: in a cluster of players at 3.7-4.3 km, "3758" read 375 and "3967" read 967.
        frame = image("oct29-4k-hostile-player-449.png")
        label = frame.crop((2470, 1262, 2570, 1306))
        text = label.convert("L").point(lambda v: 255 if v > 60 else 0)  # the digits, not their background
        frame.paste(label, (1400, 1500), text)
        frame.paste(label, (1400, 1500 + 21 + 2), text)  # another label 2 px below (digits are 21 px tall)
        self.assertEqual(colour_markers(frame, 1.2972, "blue"), [{"x": 2520, "y": 1284, "distance": 449, "colour": "blue"}],
                         "the lone 449 counts; the touching pair does not")

    def test_near_objects_in_gold_brackets_are_offered_at_their_icon(self):
        # Live 4K Spectris, 2026-11-03: two platforms at 1.7-1.8 km and a drone at 2.1 km were
        # drawn in brackets with the icon up-left of the label, and the farm saw no markers.
        markers = hostile_markers(image("nov03-4k-near-brackets.png"), 1.2975)
        read = {m["distance"]: (m["x"], m["y"]) for m in markers}
        for distance, (x, y) in {1794: (1801, 1118), 1705: (2416, 1131), 2098: (2277, 1265)}.items():
            with self.subTest(distance=distance):
                self.assertIn(distance, read)
                self.assertLess(abs(read[distance][0] - x) + abs(read[distance][1] - y), 12)

    def test_the_selected_drones_bracket_is_not_offered(self):
        # Its bracket carries the red hull bar and crosshair: it is selected already.
        diagnostics = {}
        frame = image("nov03-4k-selected-drone-bracket.png")
        self.assertEqual(hostile_markers(frame, 1.2975, diagnostics=diagnostics), [])
        self.assertGreater(diagnostics["selected_bracket"], 0)
        self.assertEqual(diagnostics["labels_read"], diagnostics["selected_bracket"] + diagnostics["icon_missing"]
                         + diagnostics["clipped_at_hud"] + diagnostics["no_click_zone"])

    def test_blue_npcs_are_markers_when_blue_is_the_prey(self):
        # Live 4K Gemino: an Elite Viper in its blue bracket at 1940 m and another at 2305 m,
        # each a faint blue triangle ((55, 59, 85)) over a purple sky; no yellow there.
        frame = image("nov04-4k-gemino-blue-npcs.png")
        read = {m["distance"]: (m["x"], m["y"]) for m in hostile_markers(frame, 1.2975, colour="blue")}
        self.assertEqual(sorted(read), [1940, 2305])
        for distance, (x, y) in {1940: (1860, 1239), 2305: (1691, 1098)}.items():
            self.assertLess(abs(read[distance][0] - x) + abs(read[distance][1] - y), 12)
        self.assertEqual(hostile_markers(frame, 1.2975), [])

    def test_gold_weapon_slots_are_not_markers(self):
        markers = hostile_markers(image("oct29-windowed-platform-slot6-on.png"), SCALE)
        self.assertFalse([m for m in markers if m["x"] > .73 * 2650 and m["y"] > .6 * 1883])


if __name__ == "__main__":
    unittest.main()
