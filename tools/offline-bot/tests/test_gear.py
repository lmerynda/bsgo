"""The Item Shop's gear screen on live frames (Gemino outpost, 2026-11-29, 2560 x 1440).

Each frame keeps only the regions the gear checks read: the tab bar, a dialog's title line and
its two buttons. Taken while a Level 1 'Blitzer' cannon went from the hold into a slot and back.
"""
import fixture_data  # noqa: F401  restores packed test images first
from pathlib import Path
import unittest

from PIL import Image

from bsgo_offline import gear, station

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "gear"


def frame(name):
    with Image.open(FIXTURES / f"{name}.png") as opened:
        return opened.convert("RGB")


class GearScreenTests(unittest.TestCase):
    def test_the_item_shop_is_told_from_the_other_station_screens(self):
        for name in ("hold-weapons", "install-dialog", "uninstall-dialog"):
            self.assertTrue(gear.shop_open(frame(name)), name)
        for name in ("station-lobby", "ship-customization", "event-shop"):
            self.assertFalse(gear.shop_open(frame(name)), name)
        self.assertFalse(gear.shop_open(Image.new("RGB", (2560, 1440))), "black frame")

    def test_each_confirm_dialog_is_named_and_no_other_screen_reads_as_one(self):
        self.assertEqual(gear.dialog(frame("install-dialog")), "install")
        self.assertEqual(gear.dialog(frame("uninstall-dialog")), "uninstall")
        for name in ("hold-weapons", "station-lobby", "ship-customization", "event-shop"):
            self.assertIsNone(gear.dialog(frame(name)), name)
        self.assertIsNone(gear.dialog(None))

    def test_the_confirm_click_lands_on_the_dialogs_left_button(self):
        # The INSTALL / UNINSTALL button is a framed box; its middle is brighter than the dark
        # gap between the two buttons.
        for name in ("install-dialog", "uninstall-dialog"):
            image = frame(name)
            x, y = station.point(image, gear.CONFIRM, "CENTRE")
            self.assertEqual((x, y), (1185, 968))
            gap = station.point(image, (0, gear.CONFIRM[1]), "CENTRE")
            self.assertNotEqual(image.getpixel((x, y)), image.getpixel(gap), name)

    def test_places_follow_the_hud_factor_not_the_screen_size(self):
        live = Image.new("RGB", (2560, 1440))
        self.assertEqual(gear.row_point(live, 0), (519, 350))
        self.assertEqual(gear.slot_point(live, "Jormung", "W2"), (1343, 601))
        small = Image.new("RGB", (1920, 1080))  # the same HUD drawn 0.75 as large
        x, y = gear.slot_point(small, "Jormung", "W2")
        self.assertTrue(abs(x - (960 + (1343 - 1280) * .75)) <= 1 and abs(y - (540 + (601 - 720) * .75)) <= 1, (x, y))
        with self.assertRaises(KeyError):
            gear.slot_point(live, "Surtur", "W1")  # no diagram measured for it

    def test_filled_slots_are_told_from_empty_ones(self):
        # The Jormung as found: weapons in W3, W7 and W8; with the Blitzer installed, W2 too.
        filled = lambda name: [slot for slot in gear.SLOTS["Jormung"] if gear.slot_filled(frame(name), "Jormung", slot)]
        self.assertEqual(filled("hold-weapons"), ["W3", "W7", "W8"])
        self.assertEqual(filled("blitzer-in-W2"), ["W2", "W3", "W7", "W8"])
        self.assertEqual(filled("station-lobby"), [], "no shop: nothing reads as filled")

    def test_hold_rows_are_there_only_while_the_filtered_list_has_items(self):
        rows = lambda name: [gear.row_present(frame(name), row) for row in range(4)]
        self.assertEqual(rows("hold-weapons"), [True, True, False, False], "the Blitzer and a point defence")
        self.assertEqual(rows("mining-list-empty"), [False] * 4, "no mining lasers in the hold")

    def test_the_weapon_types_sit_down_the_submenu_in_its_order(self):
        live = Image.new("RGB", (2560, 1440))
        points = [station.point(live, gear.TYPES[kind], "CENTRE") for kind in gear.TYPES]
        self.assertEqual(points[0], (647, 632))
        self.assertEqual(points[-1], (647, 853), "Mining, the last line")
        self.assertEqual([y for _, y in points], sorted(y for _, y in points))

    def test_ops_are_checked_before_anything_is_clicked(self):
        ok = [{"fill": {"type": "Mining", "slots": ["W1", "W2"]}}, {"clear": {"slots": ["W3"]}},
              {"install": {"row": 0, "slot": "W2"}}, {"uninstall": {"slot": "W2"}}]
        self.assertEqual(gear.parse_ops("Jormung", ok), ok)
        for ship, ops in (("Surtur", ok), ("Jormung", []), ("Jormung", [{"sell": {"row": 0}}]),
                          ("Jormung", [{"fill": {"type": "Lasers", "slots": ["W1"]}}]),
                          ("Jormung", [{"clear": {"slots": ["W9"]}}]), ("Jormung", [{"install": {"row": 5, "slot": "W1"}}]),
                          ("Jormung", [{"install": {"row": -1, "slot": "W1"}}]), ("Jormung", ok * 5)):
            with self.assertRaises(ValueError, msg=(ship, ops)):
                gear.parse_ops(ship, ops)

    def test_the_item_shop_is_never_taken_for_the_hangar(self):
        # Live 2026-11-29: the ship change read this frame as the hangar and clicked the thumbnails'
        # places on the shop (one an UPGRADE button; nothing was spent).
        image = frame("shop-taken-for-hangar")
        self.assertTrue(gear.shop_open(image))
        self.assertFalse(station.hangar_open(image))

    def test_a_carried_item_is_found_again_in_the_hold_and_a_spare_of_its_type_is_not(self):
        # The Nidhogg fitted (W1-W3 Level 10 'Hounder' launchers, W4-W8 Level 10 'Crippler' guns);
        # the hold's Cannons: the spare Level 1 'Blitzer' (row 0) above the Crippler from W4 (row 1).
        fitted, cannons, launchers = frame("nidhogg-fitted"), frame("cannons-blitzer-crippler"), frame("launchers-hounder")
        crippler, hounder = gear.slot_icon(fitted, "Nidhogg", "W4"), gear.slot_icon(fitted, "Nidhogg", "W1")
        self.assertGreaterEqual(gear.icon_score(cannons, 1, crippler), gear.ICON_MATCH)
        self.assertLess(gear.icon_score(cannons, 0, crippler), gear.ICON_MATCH, "the spare Blitzer")
        self.assertGreaterEqual(gear.icon_score(launchers, 0, hounder), gear.ICON_MATCH)
        for row in (0, 1):
            self.assertLess(gear.icon_score(cannons, row, hounder), gear.ICON_MATCH, "a launcher is no cannon")
        self.assertEqual([slot for slot in gear.SLOTS["Nidhogg"] if gear.slot_filled(fitted, "Nidhogg", slot)],
                         list(gear.SLOTS["Nidhogg"]))

    def test_a_fill_of_carried_items_takes_the_best_matching_row(self):
        import tempfile
        from pathlib import Path
        fitted, cannons = frame("nidhogg-fitted"), frame("cannons-blitzer-crippler")
        with tempfile.TemporaryDirectory() as folder:
            gear.slot_icon(fitted, "Nidhogg", "W4").save(Path(folder) / "00-Nidhogg-W4.png")
            row, used = gear._carried_row(cannons, folder)
            self.assertEqual((row, used.name), (1, "00-Nidhogg-W4.png"))
            used.unlink()
            self.assertIsNone(gear._carried_row(cannons, folder), "nothing carried: nothing taken")

    def test_the_shop_and_the_hangar_are_told_apart_whatever_the_hold_count_or_a_tooltip(self):
        # Live 2026-11-29: with HOLD (181/200) on one line the old whole-tab-bar crop failed, the
        # shop passed for shut, and the ship change clicked thumbnails' places on it (an UPGRADE
        # button opened; cancelled, nothing spent). A hold row's tooltip also covered the tabs.
        for name in ("shop-hold-one-line", "shop-under-tooltip"):
            self.assertTrue(gear.shop_open(frame(name)), name)
            self.assertFalse(station.hangar_open(frame(name)), name)
        for name in ("station-hangar", "station-hangar-other-ship"):
            self.assertTrue(station.hangar_open(frame(name)), name)
            self.assertFalse(gear.shop_open(frame(name)), name)
        self.assertFalse(station.hangar_open(frame("upgrade-window")))
        self.assertFalse(gear.shop_open(frame("upgrade-window")))
        self.assertIsNone(gear.dialog(frame("upgrade-window")), "an upgrade window is no install dialog")

    def test_nothing_that_sells_or_spends_has_a_place(self):
        names = [name.lower() for name in vars(gear) if name.isupper()]
        for word in ("sell", "junk", "requisition", "upgrade", "uninstall_all"):
            self.assertFalse([name for name in names if word in name], word)


if __name__ == "__main__":
    unittest.main()
