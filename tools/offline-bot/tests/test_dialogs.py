"""Game dialogs that answer to clicks, on real captures (2560 x 1440, Hatir beacon)."""
import fixture_data  # noqa: F401  restores packed test images first
from pathlib import Path
import unittest

from PIL import Image

from bsgo_offline.dialogs import connection_lost, dialog_shown

FIXTURES = Path(__file__).parent / "fixtures" / "dialogs"


def frame(name, at=(940, 560)):
    """The real piece of the screen, in place on a frame of the live size."""
    canvas = Image.new("RGB", (2560, 1440))
    with Image.open(FIXTURES / name) as piece:
        canvas.paste(piece.convert("RGB"), at)
    return canvas


class DialogTests(unittest.TestCase):
    def test_the_squadron_invitation_is_a_dialog(self):
        # Live: "SQUADRON INVITATION ... do you accept?" No / Yes, under the scan pass's clicks.
        self.assertTrue(dialog_shown(frame("squadron-invitation-2560-at-940-560.png"), .8678))

    def test_the_same_place_a_moment_later_is_not(self):
        self.assertFalse(dialog_shown(frame("no-dialog-2560-at-940-560.png"), .8678))
        self.assertFalse(dialog_shown(None))

    def test_the_exit_prompt_is_a_dialog(self):
        # Live: "ARE YOU SURE YOU WANT TO EXIT THE GAME? YES / NO"; a click on YES quit the game twice.
        self.assertTrue(dialog_shown(frame("exit-prompt-2560-at-1080-200.png", (1080, 200)), .8678))
        self.assertFalse(dialog_shown(frame("no-exit-prompt-2560-at-1080-200.png", (1080, 200)), .8678))

    def test_the_connection_lost_screen_is_recognised(self):
        # Live 2026-11-24 03:00 (1920 x 1080): "CONNECTION LOST - The server closed the connection".
        with Image.open(FIXTURES / "connection-lost-1920.png") as screen:
            self.assertTrue(connection_lost(screen.convert("RGB")))

    def test_flight_and_black_frames_are_not_the_connection_lost_screen(self):
        self.assertFalse(connection_lost(None))
        self.assertFalse(connection_lost(Image.new("RGB", (1920, 1080))))  # black: a loading screen
        flight = Path(__file__).parent / "fixtures" / "galaxy_map" / "flight-hatir-2560.png"
        with Image.open(flight) as screen:
            self.assertFalse(connection_lost(screen.convert("RGB")))


if __name__ == "__main__":
    unittest.main()
