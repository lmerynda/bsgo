"""Combat log yield reader: "+ 7873 X Tylium" after a kill, nothing else."""
from pathlib import Path
import unittest

from PIL import Image

from bsgo_offline.combat_log import read_last_yield

DATA = Path(__file__).parents[1] / "bsgo_offline" / "data" / "combat-log"


def frame(sample, size=(3840, 2160)):
    canvas = Image.new("RGB", size)
    with Image.open(DATA / sample) as image:
        canvas.paste(image, (105, 1480))
    return canvas


class CombatLogTests(unittest.TestCase):
    def test_reads_the_yield_line_under_the_damage_lines(self):
        # Live 4K: blue damage lines, the white yield line, then the quest counter line.
        self.assertEqual(read_last_yield(frame("yield-tylium-7873.png"))["amount"], 7873)

    def test_the_round_icons_at_the_chat_edge_do_not_hide_the_last_lines(self):
        # Live: the two icons right of the text merged the yield line into a block.
        self.assertEqual(read_last_yield(frame("yield-titanium-13142.png"))["amount"], 13142)

    def test_damage_lines_and_an_empty_log_are_no_yield(self):
        self.assertIsNone(read_last_yield(frame("damage-digits.png")))
        self.assertIsNone(read_last_yield(Image.new("RGB", (3840, 2160))))

    def test_an_unknown_glyph_in_the_amount_is_not_guessed(self):
        image = frame("yield-tylium-7873.png")
        # Blot the second digit of the amount (live layout: line top 355, digits from x 140).
        image.paste((255, 255, 255), (105 + 60, 1480 + 362, 105 + 74, 1480 + 382))
        self.assertIsNone(read_last_yield(image))


if __name__ == "__main__":
    unittest.main()
