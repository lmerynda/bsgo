"""The galaxy map on real captures: open (4K, scaled down) or flight (2560, Hatir)."""
from pathlib import Path
import unittest

from PIL import Image

from bsgo_offline.galaxy_map import beacon_point, card_shown, map_shown, sector_point

FIXTURES = Path(__file__).parent / "fixtures" / "galaxy_map"


class GalaxyMapTests(unittest.TestCase):
    def test_the_open_map_shows_and_flight_does_not(self):
        with Image.open(FIXTURES / "map-open-4k.png") as image:
            self.assertTrue(map_shown(image))
        with Image.open(FIXTURES / "flight-hatir-2560.png") as image:
            self.assertFalse(map_shown(image))
        self.assertFalse(map_shown(None))

    def test_hatir_sits_where_both_measured_maps_show_it(self):
        self.assertEqual(sector_point((3840, 2160), 1.2975, "HATIR"), (1755, 597))
        self.assertEqual(sector_point((2560, 1440), .8678, "Hatir "), (1170, 397))
        self.assertIsNone(sector_point((2560, 1440), .8678, "NUNINN"), "not measured: nothing clicked")
        self.assertIsNone(sector_point((2560, 1440), .8678, None))

    def test_the_own_sectors_card_and_its_beacon_row_on_the_real_map(self):
        # Live 2026-11-17 at 2560 x 1440: a click on Hatir opened "HATIR ... Jump to: Beacon 0 Tylium".
        scale = 1440 / 1665
        point = sector_point((2560, 1440), scale, "HATIR")
        for name, shown in (("hatir-card-2560-at-1100-330.png", True), ("hatir-no-card-2560-at-1100-330.png", False)):
            frame = Image.new("RGB", (2560, 1440))
            with Image.open(FIXTURES / name) as piece:
                frame.paste(piece.convert("RGB"), (1100, 330))
            self.assertEqual(card_shown(frame, point, scale), shown, name)
        # The Beacon row's dark button, between "BEACON" (1234-1318) and "0 TYLIUM" (1384-1466), y 520-536.
        x, y = beacon_point(point, scale)
        self.assertTrue(1320 <= x <= 1380 and 522 <= y <= 534, (x, y))


if __name__ == "__main__":
    unittest.main()
