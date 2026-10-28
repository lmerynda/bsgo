"""A rescaled in-game HUD is reported as such, not as a missing target.

Fixtures keep only the own-ship panel of real frames: two from 2026-10-15,
after the HUD was shrunk in the game, and one from 2026-10-13 at the
calibrated scale.
"""
import fixture_data  # noqa: F401  restores packed test images first
from pathlib import Path
import time
import unittest

from PIL import Image

from bsgo_offline.game_observation import GameObservationFeed
from bsgo_offline.hud_layout import HudLayoutMonitor, frame_verdict
from bsgo_offline.native_capture import NativeFrame, WindowGeometry
from bsgo_offline.startup_layout import StartupHudRecognizer, PROFILE
from bsgo_offline.state import Snapshot


ROOT = Path(__file__).resolve().parent / "fixtures" / "hud_layout"
RESCALED = ("oct15-rescaled-hud-41.png", "oct15-rescaled-hud-45.png")
CALIBRATED = "oct13-calibrated-hud.png"


def image(name):
    with Image.open(ROOT / name) as opened:
        return opened.convert("RGB")


def frame(name, sequence, at, *, geometry=None):
    pixels = image(name)
    return NativeFrame(sequence, 1, PROFILE, at, *pixels.size, pixels.tobytes(),
        geometry or WindowGeometry(1, 2, "hud layout fixture", pixels.size, (0, 0)))


class HudLayoutTests(unittest.TestCase):
    def setUp(self):
        self.reader = StartupHudRecognizer((2560, 1440), mining_enabled_provider=lambda: False)
        self.hull_box = self.reader.hud_layout.hull_box

    def run_frames(self, names):
        start, results = time.monotonic(), []
        for sequence, name in enumerate(names, 1):
            results.append(self.reader(frame(name, sequence, start + sequence*.25)))
        return results

    def test_rescaled_frames_mismatch_and_calibrated_frame_matches(self):
        for name in RESCALED:
            telemetry = self.reader.game_state.reader.read(image(name))
            verdict, evidence = frame_verdict(image(name), self.hull_box, telemetry)
            self.assertEqual(verdict, "mismatch", (name, evidence))
            self.assertFalse(evidence["ship_ratio_readable"])
            self.assertLess(evidence["hull_bar_top"], evidence["expected_hull_bar_top"] - 5)
        # A readable own-ship ratio settles it; otherwise the hull bar places the layout.
        self.assertEqual(frame_verdict(image(RESCALED[0]), self.hull_box,
                                       {"hull_current": 5210})[0], "match")
        verdict, evidence = frame_verdict(image(CALIBRATED), self.hull_box, {})
        self.assertEqual(verdict, "match", evidence)
        self.assertEqual(evidence["hull_bar_top"], evidence["expected_hull_bar_top"])

    def test_a_shrunk_hud_is_measured_and_read_at_its_scale_instead_of_flagged(self):
        # These frames were shrunk to 0.868, the fitted 2560 x 1440 window's scale:
        # once three frames agree, the HUD is read at that scale and the native
        # layout check stands aside (it still flags a HUD no scale is measured for).
        results = self.run_frames([RESCALED[0], RESCALED[1], RESCALED[0]])
        layouts = [result.fields["hud_layout"] for result in results]
        self.assertEqual([layout.value["status"] for layout in layouts[:2]], ["confirming", "confirming"])
        self.assertFalse(layouts[2].valid)
        self.assertEqual(layouts[2].reason, "measured_hud_scale")
        scale = results[2].fields["hud_scale"].value
        self.assertEqual((scale["status"], scale["scale"]), ("confirmed", .8678))
        self.assertTrue(all(result.healthy for result in results), "capture itself stays healthy")
        last = results[-1]
        at = last.fields["hud_layout"].observed_at
        feed = GameObservationFeed(clock=lambda: at + .3)
        feed.store.publish(Snapshot(3, 1, 3, at, at, PROFILE, last.frame_size,
                                    last.fields, last.healthy, last.reason))
        self.assertNotEqual(feed.game_state_snapshot()["hud_layout"]["status"], "mismatch")

    def test_calibrated_frames_never_mismatch_and_restoring_clears_it(self):
        layouts = [result.fields["hud_layout"].value for result in self.run_frames([CALIBRATED]*4)]
        self.assertEqual({layout["status"] for layout in layouts}, {"match"})
        self.assertTrue(all(layout["reason"] is None for layout in layouts))
        self.reader = StartupHudRecognizer((2560, 1440), mining_enabled_provider=lambda: False)
        results = self.run_frames([*RESCALED, RESCALED[0], CALIBRATED])
        self.assertEqual(results[2].fields["hud_layout"].reason, "measured_hud_scale")
        # Restoring the HUD returns to the native boxes and their layout check.
        self.assertEqual(results[3].fields["hud_layout"].value["status"], "match")

    def test_empty_or_interrupted_frames_do_not_flag(self):
        monitor = HudLayoutMonitor(self.hull_box)
        black = Image.new("RGB", (2560, 1440))
        rescaled = image(RESCALED[0])
        self.assertEqual(monitor.update(black, {}, context="a", sequence=1)["status"], "unverified")
        monitor.update(rescaled, {}, context="a", sequence=2)
        monitor.update(rescaled, {}, context="a", sequence=3)
        # A frame without the panel (docked, a menu) restarts the confirmation.
        self.assertEqual(monitor.update(black, {}, context="a", sequence=4)["status"], "unverified")
        monitor.update(rescaled, {}, context="a", sequence=5)
        self.assertEqual(monitor.update(rescaled, {}, context="a", sequence=6)["status"], "confirming")
        # The same frame read twice does not count twice.
        self.assertEqual(monitor.update(rescaled, {}, context="a", sequence=6)["status"], "confirming")
        # A new capture context starts over.
        self.assertEqual(monitor.update(rescaled, {}, context="b", sequence=7)["consecutive_mismatch_frames"], 1)

    def test_other_client_sizes_are_not_checked(self):
        reader = StartupHudRecognizer((3096, 1704), mining_enabled_provider=lambda: False)
        pixels = Image.new("RGB", (3096, 1704))
        sample = NativeFrame(1, 1, PROFILE, time.monotonic(), *pixels.size, pixels.tobytes(),
            WindowGeometry(1, 2, "hud layout fixture", pixels.size, (0, 0)))
        field = reader(sample).fields["hud_layout"]
        self.assertFalse(field.valid)
        self.assertEqual(field.reason, "native_client_size_required")


if __name__ == "__main__":
    unittest.main()
