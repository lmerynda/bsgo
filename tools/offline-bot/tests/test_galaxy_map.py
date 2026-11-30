"""The galaxy map on real captures: open (4K, scaled down) or flight (2560, Hatir)."""
from pathlib import Path
import unittest

from PIL import Image

import fixture_data  # noqa: F401  restores packed test images first

from bsgo_offline.galaxy_map import beacon_point, card_shown, jump_rows, map_area, map_shown, sector_point

FIXTURES = Path(__file__).parent / "fixtures" / "galaxy_map"


class GalaxyMapTests(unittest.TestCase):
    def test_the_open_map_shows_and_flight_does_not(self):
        with Image.open(FIXTURES / "map-open-4k.png") as image:
            self.assertTrue(map_shown(image))
        with Image.open(FIXTURES / "flight-hatir-2560.png") as image:
            self.assertFalse(map_shown(image))
        self.assertFalse(map_shown(None))

    def test_sectors_sit_on_the_map_panel_wherever_it_is_drawn(self):
        # Live 2026-11-24 the panel sat 51 px higher than on 2026-11-17: points follow its red area.
        live = Image.open(FIXTURES / "map-bonamist-2560.png").convert("RGB")
        self.assertEqual(map_area(live), (485, 128, 2019, 1235))
        self.assertEqual(sector_point(live, "51 BONAMIST"), (1526, 783))
        self.assertEqual(sector_point(live, " hatir"), (1152, 348))
        lower = Image.new("RGB", live.size)
        lower.paste(live.crop((0, 0, 2560, 1390)), (0, 50))
        x, y = sector_point(lower, "51 BONAMIST")
        self.assertTrue(abs(x - 1526) <= 2 and y == 833, (x, y))  # the circle's radius is ~40 px
        self.assertIsNone(sector_point(live, "XQZWV"), "no sector near it: nothing clicked")
        self.assertIsNone(sector_point(live, "H???? ??"), "too little read to tell")
        self.assertEqual(sector_point(live, "??7 SEMINO"), sector_point(live, "227 GEMINO"),
                         "live 2026-11-29: a wrong letter (G as S) still finds the sector")
        self.assertIsNone(sector_point(live, None))
        self.assertEqual(sector_point(live, "H??R"), (1152, 348), "a top-bar read with unlearnt letters")
        self.assertIsNone(sector_point(Image.new("RGB", (2560, 1440)), "HATIR"), "no map")

    def test_the_own_sectors_card_and_its_beacon_row(self):
        # Live 2026-11-17 at 2560 x 1440: a click on Hatir opened "HATIR ... Jump to: Beacon 0 Tylium";
        # the card fixtures were cut 70 x 67 px left of and above that click.
        scale = 1440 / 1665
        live = Image.open(FIXTURES / "map-bonamist-2560.png").convert("RGB")
        point = sector_point(live, "HATIR")
        for name, shown in (("hatir-card-2560-at-1100-330.png", True), ("hatir-no-card-2560-at-1100-330.png", False)):
            frame = live.copy()
            with Image.open(FIXTURES / name) as piece:
                frame.paste(piece.convert("RGB"), (point[0] - 70, point[1] - 67))
            self.assertEqual(card_shown(frame, point, scale), shown, name)
            # The Beacon row's button, between "BEACON" and "0 TYLIUM": 125-137 px below the click.
            row = beacon_point(frame, point, scale)
            if shown:
                self.assertTrue(120 <= row[0] - point[0] <= 230 and 125 <= row[1] - point[1] <= 137, row)
            else:
                self.assertIsNone(row, "no card, no row: nothing clicked")

    def test_sectors_are_named_by_any_unique_part_and_measured_in_light_years(self):
        from bsgo_offline.galaxy_map import distance_ly, hops_toward, sector_named
        self.assertEqual(sector_named("bonamist"), "51 BONAMIST")
        self.assertEqual(sector_named(" Hatir "), "HATIR")
        self.assertIsNone(sector_named("TAU"), "Tau Altaar, Tau Carinai, Tau Nehmet: ambiguous")
        self.assertIsNone(sector_named(""))
        self.assertIsNone(sector_named("NOWHERE"))
        # The cards live: Bonamist -> Hatir 15.6 LY, -> Muninn 7.9, -> Nastrond 3.2.
        self.assertAlmostEqual(distance_ly("51 BONAMIST", "HATIR"), 15.6, delta=.3)
        self.assertAlmostEqual(distance_ly("51 BONAMIST", "MUNINN"), 7.9, delta=.3)
        self.assertAlmostEqual(distance_ly("51 BONAMIST", "NASTROND"), 3.2, delta=.3)
        hops = hops_toward("51 BONAMIST", "HATIR")
        self.assertIn("MUNINN", hops, "the hop taken live")
        self.assertTrue(all(distance_ly(name, "HATIR") < 15.6 for name in hops), "every hop gets nearer")
        self.assertEqual(hops, sorted(hops, key=lambda name: distance_ly(name, "HATIR")), "most progress first")
        far = hops_toward("HATIR", "47 TARTALON")  # 23 LY: past the ~10 LY a Jormung reaches
        self.assertGreater(distance_ly("HATIR", "47 TARTALON"), 22)
        self.assertIn("21 TICHE", far, "every sector on the way, not only those a guessed range allows")
        self.assertEqual(hops_toward("47 TARTALON", "47 TARTALON"), [])

    def test_a_jump_arrives_only_once_the_top_bar_reads_like_the_destination(self):
        from bsgo_offline.galaxy_map import reads_as
        # Live: still in Tenland, FTL counting down, its name misread; this ended a jump 3 s in.
        self.assertFalse(reads_as("B2 TEN?ANO", "276 EXRUN", "82 TENLAND"))
        self.assertTrue(reads_as("276 EXRUN", "276 EXRUN", "82 TENLAND"))
        self.assertTrue(reads_as("27? EX?UN", "276 EXRUN", "82 TENLAND"))
        self.assertTrue(reads_as("H?IR", "HATIR", "MUNINN"))
        self.assertFalse(reads_as("51 BONAMIST", "MUNINN", "51 BONAMIST"))
        self.assertFalse(reads_as(None, "HATIR", "MUNINN"), "no top bar (the jump tunnel)")

    def test_a_top_bar_read_names_its_sector_with_unlearnt_or_touching_letters(self):
        from bsgo_offline.galaxy_map import same_sector
        self.assertTrue(same_sector("HATIR", "HATIR"))
        self.assertTrue(same_sector("H?IR", "HATIR"), "live at 1440: A and T made one glyph")
        self.assertTrue(same_sector("m?ninn ", "MUNINN"))
        self.assertFalse(same_sector("H?IR", "51 BONAMIST"))
        self.assertFalse(same_sector("?", "HATIR"), "one glyph is not a five-letter name")
        self.assertFalse(same_sector("", "HATIR"))
        self.assertFalse(same_sector(None, "HATIR"))

    def test_a_card_low_on_the_panel_still_shows_its_rows_and_an_out_of_range_card_none(self):
        # Live from 74 Imsida: Otaan's card sat over the panel's dark frame, body 141 and buttons 98
        # grey (Bonamist's 187 / 130); a fixed grey band found no row and the trip ended no_route.
        from bsgo_offline.galaxy_map import jump_rows
        scale, click = 1440 / 1665, (1602, 1089)
        with Image.open(FIXTURES / "otaan-card-low-on-the-panel.png") as frame:
            rows = jump_rows(frame.convert("RGB"), click, scale)
        self.assertTrue(rows and 1258 <= rows[-1][1] <= 1274, rows)  # the Beacon row
        with Image.open(FIXTURES / "otaan-card-out-of-range.png") as frame:
            self.assertEqual(jump_rows(frame.convert("RGB"), click, scale), [], "out of range: no rows to click")

    def test_an_outpost_sectors_card_has_its_beacon_row_lower(self):
        # Live 2026-11-24 in 51 Bonamist: its card's Beacon row sat 152 px under the click, not 131;
        # a click at the fixed offset hit "JUMP TO" and nothing jumped.
        frame = Image.new("RGB", (2560, 1440))
        with Image.open(FIXTURES / "bonamist-card-2560-at-1400-650.png") as piece:
            frame.paste(piece.convert("RGB"), (1400, 650))
        x, y = beacon_point(frame, (1526, 784), 1440 / 1665)
        self.assertTrue(1600 <= x <= 1820 and 926 <= y <= 944, (x, y))

    def test_a_card_shows_by_its_border_over_the_map_or_past_its_edge(self):
        # Live 2026-11-30 from 47 Tartalon (2560 x 1440): Spectris's and 101 Crucis's cards hung past
        # the map panel over black (body green 136-139, the old test wanted 150) and Hatir's, out of
        # range, lay over the map's red. Each frame holds the card, or the same spot before the click.
        scale = 1440 / 1665
        cards = {"spectris": ((1917, 861), 2), "21-tiche": ((1775, 746), 1), "hatir": ((1152, 348), 0),
                 "101-crucis": ((1947, 965), 1)}
        for slug, (click, rows) in cards.items():
            with Image.open(FIXTURES / f"edge-card-{slug}-2560.png") as frame:
                card = frame.convert("RGB")
            with Image.open(FIXTURES / f"edge-no-card-{slug}-2560.png") as frame:
                bare = frame.convert("RGB")
            self.assertTrue(card_shown(card, click, scale), slug)
            self.assertFalse(card_shown(bare, click, scale), slug + ": no card yet")
            self.assertEqual(len(jump_rows(card, click, scale)), rows, slug)
        self.assertFalse(card_shown(card, None, scale))
        self.assertFalse(card_shown(card, (2558, 1438), scale), "a click at the corner: nothing to read")


if __name__ == "__main__":
    unittest.main()
