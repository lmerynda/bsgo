"""Squadmates' target buttons are found at their squad slots with safe click points.

Fixtures keep only the two button columns of real 2026-10-12 frames: a full
squad with five buttons, one whose first right-column button sits half under
the selected-target card, and one without a squad.
"""
import fixture_data  # noqa: F401  restores packed test images first
from pathlib import Path
import time
import unittest

from PIL import Image

from bsgo_offline.native_capture import NativeFrame, WindowGeometry
from bsgo_offline.squad_targets import COVERED_WIDTH, read_squad_targets, slots
from bsgo_offline.startup_layout import StartupHudRecognizer, PROFILE


ROOT = Path(__file__).resolve().parent / "fixtures" / "squad_targets"


def image(name):
    with Image.open(ROOT / name) as opened:
        return opened.convert("RGB")


class SquadTargetTests(unittest.TestCase):
    def test_slots_follow_squad_order_and_skip_the_own_ship(self):
        order = [(column, row) for _, column, row, _, _ in slots()]
        self.assertEqual(order, [(0, 1), (0, 2), (0, 3), (0, 4), (1, 0), (1, 1), (1, 2), (1, 3), (1, 4)])
        self.assertEqual([slot for slot, *_ in slots()], list(range(1, 10)))

    def test_full_squad_reports_each_button_with_its_center(self):
        found = read_squad_targets(image("oct12-squad-five-buttons.png"))
        self.assertIsNone(found["reason"])
        self.assertEqual(found["slots_checked"], 9)
        # KillerNabbit33, X_Furious_X, Alioth, JBJ and Chreighton have targets.
        self.assertEqual([b["slot"] for b in found["buttons"]], [1, 3, 6, 7, 8])
        self.assertEqual(found["buttons"][0]["point"], [336, 241])
        self.assertEqual(found["buttons"][2]["point"], [826, 241])
        self.assertTrue(all(b["score"] >= .8 for b in found["buttons"]))

    def test_button_under_the_target_card_is_clicked_on_its_visible_part(self):
        found = read_squad_targets(image("oct12-squad-covered-button.png"))
        self.assertEqual([b["slot"] for b in found["buttons"]], [1, 2, 3, 4, 5])
        covered = found["buttons"][-1]
        self.assertEqual((covered["column"], covered["row"]), (1, 0))
        x, y = covered["point"]
        self.assertLess(x, 802 + COVERED_WIDTH, "clicks left of the target card")
        self.assertEqual(y, 121)

    def test_no_squad_means_no_buttons(self):
        found = read_squad_targets(image("oct12-no-squad.png"))
        self.assertEqual(found["buttons"], [])
        self.assertIsNone(found["reason"])

    def test_other_client_sizes_are_unverified(self):
        found = read_squad_targets(Image.new("RGB", (1920, 1080)))
        self.assertEqual((found["buttons"], found["reason"]), ([], "squad_layout_unverified"))

    def test_recognizer_publishes_the_buttons_for_the_current_image(self):
        pixels = image("oct12-squad-five-buttons.png")
        at = time.monotonic()
        sample = NativeFrame(1, 1, PROFILE, at, *pixels.size, pixels.tobytes(),
                             WindowGeometry(1, 2, "squad fixture", pixels.size, (0, 0)))
        reader = StartupHudRecognizer((2560, 1440), mining_enabled_provider=lambda: False)
        field = reader(sample).fields["squad_targets"]
        self.assertTrue(field.valid)
        self.assertEqual(field.observed_at, at)
        self.assertEqual([b["slot"] for b in field.value["buttons"]], [1, 3, 6, 7, 8])


if __name__ == "__main__":
    unittest.main()
