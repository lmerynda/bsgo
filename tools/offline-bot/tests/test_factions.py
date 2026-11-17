"""Factions by marker colour: red allies, blue and yellow enemies."""
import fixture_data  # noqa: F401  restores packed test images first
from pathlib import Path
import unittest

import numpy as np
from PIL import Image

from bsgo_offline.factions import ENEMY_COLOURS, FACTION, enemy_markers
from bsgo_offline.spectris_vision import _blue, colour_markers

ROOT = Path(__file__).resolve().parent / "fixtures" / "hud_scale"


def player_label(colour):
    """The real blue '449' label of a hostile player (4K Exrun), drawn in `colour`."""
    with Image.open(ROOT / "oct29-4k-hostile-player-449.png") as opened:
        rgb = np.asarray(opened.convert("RGB")).copy()
    rgb[_blue(rgb.astype(int))] = colour
    return Image.fromarray(rgb)


class FactionTests(unittest.TestCase):
    def test_red_is_allied_and_blue_and_yellow_are_enemies(self):
        self.assertEqual(FACTION, {"red": "ally", "blue": "enemy", "yellow": "enemy"})
        self.assertEqual(ENEMY_COLOURS, ("blue", "yellow"))

    def test_a_blue_label_is_an_enemy(self):
        self.assertEqual([(m["colour"], m["distance"]) for m in enemy_markers(player_label((100, 134, 196)), 1.2972)],
                         [("blue", 449)])

    def test_a_yellow_label_is_an_enemy(self):
        self.assertEqual([(m["colour"], m["distance"]) for m in enemy_markers(player_label((166, 132, 40)), 1.2972)],
                         [("yellow", 449)])

    def test_a_label_cut_by_the_screen_edge_is_not_read(self):
        # Live in Hatir (2560 x 1440): an NPC's "3637" ran off the right edge, read as 363 m and
        # stopped a run. The real capture's corner, in place on a frame of that size.
        with Image.open(ROOT / "nov17-2560-npc-3637-cut-at-right-edge.png") as piece:
            frame = Image.new("RGB", (2560, 1440))
            frame.paste(piece.convert("RGB"), (2160, 700))
        self.assertEqual(enemy_markers(frame, 1440 / 1665), [])
        # The same cut pixels away from the edge read as 363: only the edge tells the number is cut.
        moved = Image.new("RGB", (2560, 1440))
        moved.paste(frame.crop((2160, 700, 2560, 960)), (1900, 700))
        self.assertEqual([m["distance"] for m in enemy_markers(moved, 1440 / 1665)], [363])

    def test_a_red_label_reads_but_is_never_an_enemy(self):
        red = player_label((220, 70, 70))
        self.assertEqual([m["distance"] for m in colour_markers(red, 1.2972, "red")], [449])
        self.assertEqual(enemy_markers(red, 1.2972), [])


if __name__ == "__main__":
    unittest.main()
