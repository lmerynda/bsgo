"""The sector's name off the top bar."""
import json
import unittest

import numpy as np
from PIL import Image

from bsgo_offline.sector import FONT, read_sector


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

    def test_no_label_reads_none(self):
        self.assertIsNone(read_sector(Image.new("RGB", (3840, 2160))))


if __name__ == "__main__":
    unittest.main()
