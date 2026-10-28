"""The F11 scan aid while the player flies: one Z per selected asteroid."""
from dataclasses import replace
import time
import unittest

from bsgo_offline.flying_scan import run_flying_scan
from bsgo_offline.manual_assist import target_reading
from bsgo_offline.state import FieldValue
from test_manual_assist import snapshot
from test_npc_fight import KeyDispatcher
from test_trace import scratch_directory


def flying(*, scanned_after=None, **values):
    """A moving ship's view; the marker reads scanned once `scanned_after` has passed."""
    shot = snapshot(speed=180, hull=4000, sequence=int(time.monotonic() * 1000), **values)
    if scanned_after is not None and time.monotonic() > scanned_after:
        fields = dict(shot.fields)
        fields["selected_marker_scan_state"] = FieldValue("scanned", shot.acquired_at)
        fields["selected_scan_resource"] = FieldValue("Titanium", shot.acquired_at)
        shot = replace(shot, fields=fields)
    return shot


class FlyingScanTests(unittest.TestCase):
    def run_scan(self, directory, observe, **kwargs):
        pin, reason = target_reading(flying(), time.monotonic(), require_stopped=False,
                                     require_full_hull=False, for_scan=True)
        self.assertIsNone(reason)
        dispatchers = []
        def dispatcher(backend, journal):
            dispatchers.append(KeyDispatcher(backend))
            return dispatchers[-1]
        result = run_flying_scan(directory / "run", dispatcher_factory=dispatcher, configuration={},
            profile="test", frame_size=(2560, 1440), cancel_file=directory / "cancel", scope="synthetic",
            observe=observe, expected_target=pin, **kwargs)
        return result, dispatchers[0].keys

    def test_moving_ship_scans_its_selection_once_and_reads_the_colour(self):
        with scratch_directory() as directory:
            started = time.monotonic()
            result, keys = self.run_scan(directory, lambda: flying(scanned_after=started + .3, distance=2500))
            self.assertEqual(keys, ["Z"])
            self.assertEqual((result["reason"], result["resource"]), ("scan_color_observed", "Titanium"))
            self.assertTrue(all(result["shutdown"].values()))

    def test_another_asteroid_or_out_of_range_gets_no_z(self):
        for change in ({"identity": "asteroid:hp:4100"}, {"distance": 4300}):
            with self.subTest(change=change), scratch_directory() as directory:
                result, keys = self.run_scan(directory, lambda: flying(**change))
                self.assertEqual(keys, [])
                self.assertEqual(result["scan_inputs_sent"], 0)
                self.assertEqual(result["state"], "blocked")

    def test_no_colour_within_the_window_is_recorded_unverified(self):
        with scratch_directory() as directory:
            result, keys = self.run_scan(directory, flying, result_seconds=.5)
            self.assertEqual(keys, ["Z"])
            self.assertEqual(result["reason"], "scan_sent_result_unverified")


if __name__ == "__main__":
    unittest.main()
