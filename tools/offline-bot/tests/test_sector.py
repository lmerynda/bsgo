"""The sector's name off the top bar."""
import json
from pathlib import Path
import unittest

import numpy as np
from PIL import Image

import fixture_data  # noqa: F401  restores packed test images first
from bsgo_offline.sector import FONT, read_sector

FIXTURES = Path(__file__).parent / "fixtures" / "hud_scale"


def label(words, *, gap=5, space=12, height=2160):
    """A frame with `words` drawn from the learnt glyphs at the top bar's place (4K px),
    a red outpost line after a wide gap, and a white date further on."""
    glyphs = json.loads(FONT.read_text(encoding="utf-8"))["glyphs"]
    frame = np.full((height, 3840, 3), 8, dtype=np.uint8)
    x = 27
    for w, word in enumerate(words):
        if w:
            x += space - gap
        for char in word:
            rows = np.array([[c == "1" for c in row] for row in glyphs[char][0]])
            top = 26 + (16 - rows.shape[0])
            frame[top:top + rows.shape[0], x:x + rows.shape[1]][rows] = 255
            x += rows.shape[1] + gap
    frame[28:42, x + 20:x + 400] = (200, 40, 50)  # the red outpost line: no white
    frame[28:42, x + 500:x + 520] = 255           # the date, after the wide gap
    return Image.fromarray(frame)


class SectorTests(unittest.TestCase):
    def test_sector_names_read_with_their_space_and_stop_at_the_red_line(self):
        self.assertEqual(read_sector(label(["HATIR"])), "HATIR")
        self.assertEqual(read_sector(label(["276", "EXRUN"])), "276 EXRUN")

    def test_a_1080_top_bar_reads_its_8_px_letters(self):
        # Live 2026-11-24 in Bonamist: the strict near-white mask split the small letters into
        # slivers ("?? ??I I ? I?II?T"); the M has an empty column inside.
        with Image.open(FIXTURES / "nov24-1920-hud-076-hull-and-platform-card.png") as frame:
            self.assertEqual(read_sector(frame.convert("RGB")), "51 BONAMIST")

    def test_a_label_tinted_by_a_red_nebula_reads(self):
        # Live 2026-11-24 in 51 Bonamist at 2560 x 1440: the letters were (246, 223, 217) to
        # (239, 197, 183) under an orange glow, and the near-white mask found none of them.
        with Image.open(Path(__file__).parent / "fixtures" / "galaxy_map" / "flight-bonamist-top-bar-2560.png") as frame:
            self.assertEqual(read_sector(frame.convert("RGB")), "51 BONAMIST")

    def test_no_label_reads_none(self):
        self.assertIsNone(read_sector(Image.new("RGB", (3840, 2160))))


if __name__ == "__main__":
    unittest.main()
