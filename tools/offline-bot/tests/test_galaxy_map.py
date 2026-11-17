"""The galaxy map on real captures: open (4K, scaled down) or flight (2560, Hatir)."""
from pathlib import Path
import unittest

from PIL import Image

from bsgo_offline.galaxy_map import map_shown, sector_point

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


if __name__ == "__main__":
    unittest.main()
