import unittest

from bsgo_offline.ship import Ship
from test_trace import scratch_directory


class Backend:
    def set_delivery_contract(self, contract):
        self.contract = contract


def frames(*results):
    """A frame() that raises or returns each result in turn."""
    calls = iter(results)
    def frame():
        result = next(calls)
        if isinstance(result, Exception):
            raise result
        return result
    return frame


class ShipCaptureTest(unittest.TestCase):
    def ship(self, directory, frame):
        waits = []
        ship = Ship(Backend(), observe=lambda: None, frame=frame, cancel_file=directory / "cancel",
                    focused=lambda: True, on_wait=waits.append)
        return ship, waits

    def test_a_window_covering_the_game_for_a_while_is_waited_out(self):
        # Live: a topmost "Copilot Quick View" covered the game without taking focus and the
        # one immediate retry failed too, ending a Gemino farm.
        occluded = RuntimeError("Target client rectangle is occluded at a sampled point (1920, 1080)")
        with scratch_directory() as directory:
            ship, waits = self.ship(directory, frames(occluded, occluded, occluded, "image"))
            self.assertEqual(ship.capture(), "image")
        self.assertEqual(waits, ["waiting_for_clear_game_window"] * 3)

    def test_a_capture_that_keeps_failing_raises_its_cause(self):
        occluded = RuntimeError("occluded")
        with scratch_directory() as directory:
            ship, _ = self.ship(directory, frames(*[occluded] * 10))
            with self.assertRaisesRegex(RuntimeError, "occluded"):
                ship.capture(retry_for=.8)

    def test_a_stop_ends_the_wait(self):
        with scratch_directory() as directory:
            ship, waits = self.ship(directory, frames(RuntimeError("occluded"), "image"))
            (directory / "cancel").write_text("stop")
            with self.assertRaisesRegex(RuntimeError, "occluded"):
                ship.capture()
        self.assertEqual(waits, [])


if __name__ == "__main__":
    unittest.main()
