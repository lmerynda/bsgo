"""The combat log on real captures: which tab shows, the reward lines, what counts as new."""
import json
from pathlib import Path
import unittest
import unittest.mock

from PIL import Image

from bsgo_offline.combat_log import RewardLog, active_tab, combat_log_tab_point, rammed, read_rewards
from support import ChatScreen, scratch_directory

DATA = Path(__file__).parents[1] / "bsgo_offline" / "data" / "combat-log"


def frame(sample, size=(3840, 2160), top=1480):
    canvas = Image.new("RGB", size)
    with Image.open(DATA / sample) as image:
        canvas.paste(image.convert("RGB"), (105, top))
    return canvas


class CombatLogTests(unittest.TestCase):
    def test_reads_amount_and_item_of_each_real_line(self):
        for sample, item, amount in (("yield-tylium-7873.png", "Tylium", 7873), ("yield-titanium-13142.png", "Titanium", 13142),
                                     ("line-water-2834.png", "Water", 2834), ("line-titanium-8826.png", "Titanium", 8826),
                                     ("line-cubits-144.png", "Cubits", 144), ("line-cubits-118.png", "Cubits", 118)):
            lines = read_rewards(frame(sample))
            self.assertEqual([(line["item"], line["amount"]) for line in lines], [(item, amount)], sample)

    def test_a_water_line_reads_as_water_wherever_it_sits_in_the_2560_log(self):
        # Live 2026-12-06 at 2560 x 1440 (HUD 1.0): Water lines read with no name at some heights,
        # the resampled word just past the match. Water-2560.png is cut from the 2075 line; 1599 is held out.
        for sample, amount in (("line-water-2075-2560.png", 2075), ("line-water-1599-2560.png", 1599)):
            with Image.open(DATA / sample) as opened:
                line = opened.convert("RGB")
            for height in range(40):
                canvas = Image.new("RGB", (2560, 1440))
                canvas.paste(line, (81, 976 + height))  # 60 px into the log box (81, 916) at HUD 1.0
                got = [(read["item"], read["amount"]) for read in read_rewards(canvas, 1.)]
                self.assertEqual(got, [("Water", amount)], f"{sample} at {height}")

    def test_damage_lines_and_an_empty_log_are_no_reward(self):
        self.assertEqual(read_rewards(frame("damage-digits.png")), [])
        self.assertEqual(read_rewards(Image.new("RGB", (3840, 2160))), [])

    def test_an_unknown_glyph_in_the_amount_is_not_guessed(self):
        image = frame("yield-tylium-7873.png")
        # Blot the second digit of the amount (live layout: line top 355, digits from x 140).
        image.paste((255, 255, 255), (105 + 60, 1480 + 362, 105 + 74, 1480 + 382))
        self.assertEqual(read_rewards(image), [])

    def test_the_tab_showing_is_read_off_the_real_row(self):
        self.assertEqual(active_tab(ChatScreen("wing").frame()), "wing")
        self.assertEqual(active_tab(ChatScreen("combat-log").frame()), "combat_log")
        self.assertIsNone(active_tab(Image.new("RGB", (3840, 2160))), "no chat: nothing to click")

    def test_a_tab_unread_at_the_start_is_switched_once_it_reads(self):
        frames = [Image.new("RGB", (3840, 2160)), ChatScreen("wing").frame(), ChatScreen("wing").frame()]
        clicks = []
        with scratch_directory() as folder:
            log = RewardLog(folder)
            log.switch(lambda: frames[0], lambda x, y: clicks.append((x, y)))
            self.assertEqual(clicks, [], "no tab read: nothing to click yet")
            log.ensure(lambda: frames[0])
            self.assertEqual(clicks, [], "still unread")
            log.ensure(lambda: frames[1])
            self.assertEqual(clicks, [combat_log_tab_point(frames[1], log.status["hud_scale"])])
            log.ensure(lambda: frames[2])
            self.assertEqual(len(clicks), 1, "switched once: a tab the player picks later stays")


def ram_frame():
    """The live 2560 x 1440 log (HUD factor 0.866) ending "Asteroid deals 2462 damage to you"."""
    canvas = Image.new("RGB", (2560, 1440))
    with Image.open(DATA / "ram-asteroid-2462-2560.png") as image:
        canvas.paste(image.convert("RGB"), (70, 986))
    return canvas


class RamTests(unittest.TestCase):
    def test_a_red_asteroid_line_last_in_the_log_is_a_ram(self):
        self.assertTrue(rammed(ram_frame(), .866))

    def test_an_old_ram_line_under_a_newer_line_or_no_log_is_not(self):
        # A white line printed under it ("... has joined your wing", from the same log): the log
        # scrolls up a row and the ram line is no longer the newest.
        with Image.open(DATA / "ram-asteroid-2462-2560.png") as log:
            log = log.convert("RGB")
        row, white = 24, log.crop((0, 281, log.width, 305))
        scrolled = Image.new("RGB", log.size)
        scrolled.paste(log.crop((0, row, log.width, log.height)), (0, 0))
        scrolled.paste(white, (0, log.height - row - 12))
        image = Image.new("RGB", (2560, 1440))
        image.paste(scrolled, (70, 986))
        self.assertFalse(rammed(image, .866))
        self.assertFalse(rammed(Image.new("RGB", (2560, 1440)), .866))

    def test_the_other_red_words_are_no_asteroid(self):
        # Only the first word names the source: blot "Asteroid" and the line reads as damage from another.
        image = ram_frame()
        image.paste((0, 0, 0), (70, 1288, 160, 1322))
        self.assertFalse(rammed(image, .866))


class OtherSizesTests(unittest.TestCase):
    """The HUD factor decides where the chat is, whatever the window."""

    def test_a_hud_at_another_factor_is_read_at_that_factor(self):
        # The real 4K chat, as the game draws it at 2/3 and on a window of another shape.
        chat = ChatScreen("wing", paid=lambda: ()).frame()
        line = frame("line-water-2834.png", top=1700)
        for size, scale in (((3200, 1800), 1.081), ((2650, 1883), 1.1357), ((2560, 1440), .865), ((1920, 1080), .6487)):
            k = scale / 1.2975
            canvas = Image.new("RGB", size)
            for source, box in ((chat, (0, 2020, 900, 2080)), (line, (105, 1690, 800, 1740))):
                piece = source.crop(box)
                piece = piece.resize((round(piece.width * k), round(piece.height * k)), Image.LANCZOS)
                canvas.paste(piece, (round(box[0] * k), size[1] - round((2160 - box[1]) * k)))
            self.assertEqual(active_tab(canvas, scale), "wing", size)
            self.assertEqual([(r["item"], r["amount"]) for r in read_rewards(canvas, scale)], [("Water", 2834)], size)
            x, y = combat_log_tab_point(canvas, scale)
            self.assertAlmostEqual(y, size[1] - round(109.5 * k), delta=2)
            self.assertAlmostEqual(x, round(787.5 * k), delta=2)


    def test_a_real_log_at_a_hud_of_1_01_reads_both_reward_lines_at_either_measured_factor(self):
        # Live 2026-11-22: the HUD measured 1.0099 or 1.0165 frame to frame; the run recorded
        # 102 of "None" and missed the Titanium line ("247" read "24?", its T bar too faint).
        canvas = Image.new("RGB", (2560, 1440))
        with Image.open(DATA / "log-2560-hud101-cubits-102-titanium-247.png") as log:
            canvas.paste(log.convert("RGB"), (82, 911))
        for scale in (1.0099, 1.0165):
            self.assertEqual([(r["item"], r["amount"]) for r in read_rewards(canvas, scale)],
                             [("Cubits", 102), ("Titanium", 247)], scale)

    def test_the_tab_row_of_a_real_2560_frame_reads_at_its_measured_factor(self):
        # Cut from a real 2560 x 1440 capture: tab row only, the chat text above it left out.
        canvas = Image.new("RGB", (2560, 1440))
        with Image.open(DATA / "tabs-system-2560.png") as row:
            canvas.paste(row.convert("RGB"), (0, 1440 - row.height))
        self.assertEqual(active_tab(canvas, .8657), "system")
        self.assertEqual(combat_log_tab_point(canvas, .8657), (525, 1367))


class RewardLogTests(unittest.TestCase):
    def rows(self, directory):
        return [json.loads(line) for line in (directory / "rewards.jsonl").read_text(encoding="utf-8").splitlines()]

    def test_a_line_counts_once_as_it_scrolls_up(self):
        with scratch_directory() as directory:
            log = RewardLog(directory)
            log.see(Image.new("RGB", (3840, 2160)))
            for top in (1600, 1564, 1528):
                log.see(frame("line-water-2834.png", top=top))
            self.assertEqual(log.totals, {"Water": 2834})

    def test_the_same_amount_again_lower_down_is_a_new_rock(self):
        # Live: two Water rocks can pay alike; matching by amount alone lost the second.
        with scratch_directory() as directory:
            log = RewardLog(directory)
            log.see(Image.new("RGB", (3840, 2160)))
            log.see(frame("line-water-2834.png", top=1528))
            log.see(frame("line-water-2834.png", top=1600))
            self.assertEqual(log.totals, {"Water": 2 * 2834})

    def test_a_frame_taken_before_the_newest_one_read_counts_nothing(self):
        # Live 2026-12-05: a scan pass's frames and the run's own reached the log out of order; the
        # older frame showed the line lower down, and 7711 and 8445 counted twice each.
        with scratch_directory() as directory:
            log = RewardLog(directory)
            log.see(Image.new("RGB", (3840, 2160)), 1.)
            log.see(frame("line-water-2834.png", top=1564), 3.)
            log.see(frame("line-water-2834.png", top=1600), 2.)
            log.see(frame("line-water-2834.png", top=1528), 4.)
            self.assertEqual(log.totals, {"Water": 2834})

    def test_a_line_whose_name_does_not_read_on_one_frame_is_not_a_new_rock(self):
        # Live at 2560: "+ 7721 X Water" read once as an unknown item, then as Water again, and was
        # counted three times, so the next rock took an old line's amount.
        with scratch_directory() as directory:
            log = RewardLog(directory)
            log.see(Image.new("RGB", (3840, 2160)))
            log.see(frame("line-water-2834.png", top=1600))
            with unittest.mock.patch("bsgo_offline.combat_log._known_words", return_value={}):
                log.see(frame("line-water-2834.png", top=1564))
            log.see(frame("line-water-2834.png", top=1528))
            self.assertEqual(log.lines, 1)
            self.assertEqual(log.totals, {"Water": 2834})

    def test_a_line_hidden_for_a_while_is_not_a_new_rock_when_it_shows_again(self):
        # Live in Hatir: the galaxy map of a beacon jump hid the log, and the line in view when it
        # came back counted again (one 2742 three times over two jumps).
        with scratch_directory() as directory:
            log = RewardLog(directory)
            log.see(Image.new("RGB", (3840, 2160)))
            log.see(frame("line-water-2834.png", top=1600))
            log.see(Image.new("RGB", (3840, 2160)))
            log.see(frame("line-water-2834.png", top=1600))
            self.assertEqual(log.lines, 1)
            self.assertEqual(log.totals, {"Water": 2834})

    def test_a_top_line_that_reads_differently_does_not_count_the_lines_under_it_again(self):
        # Live in Hatir: the same 3311 counted six times while mining in one place; whatever the
        # top line reads as, the lines under it are the ones seen before.
        def log(names, top=1528):
            canvas = Image.new("RGB", (3840, 2160))
            for index, name in enumerate(names):
                with Image.open(DATA / name) as line:
                    canvas.paste(line.convert("RGB"), (105, top + 36 * index))
            return canvas
        with scratch_directory() as directory:
            log_ = RewardLog(directory)
            log_.see(Image.new("RGB", (3840, 2160)))
            log_.see(log(["line-cubits-118.png", "line-titanium-8826.png", "line-water-2834.png"]))
            log_.see(log(["line-cubits-144.png", "line-titanium-8826.png", "line-water-2834.png"]))
            log_.see(log(["line-titanium-8826.png", "line-water-2834.png", "line-water-2834.png"], top=1492))
            self.assertEqual(log_.totals, {"Cubits": 118, "Titanium": 8826, "Water": 2 * 2834},
                             "the second 2834, under the first, is a new rock")

    def test_a_newest_line_missing_from_one_frame_is_not_a_new_rock_when_it_reads_again(self):
        # Live 2026-12-10: "+ 7958 X Tylium" over "+ 7607 X Tylium"; a frame where the lower line did
        # not read made both count again, twice in one run.
        def log(names, top=1528):
            canvas = Image.new("RGB", (3840, 2160))
            for index, name in enumerate(names):
                with Image.open(DATA / name) as line:
                    canvas.paste(line.convert("RGB"), (105, top + 36 * index))
            return canvas
        with scratch_directory() as directory:
            log_ = RewardLog(directory)
            log_.see(Image.new("RGB", (3840, 2160)))
            log_.see(log(["line-titanium-8826.png", "line-water-2834.png"]))
            log_.see(log(["line-titanium-8826.png"]))
            log_.see(log(["line-titanium-8826.png", "line-water-2834.png"]))
            log_.see(log(["line-titanium-8826.png", "line-water-2834.png", "line-cubits-118.png"], top=1492))
            self.assertEqual(log_.totals, {"Titanium": 8826, "Water": 2834, "Cubits": 118})

    def test_a_line_read_at_a_slightly_different_hud_factor_is_not_a_new_rock(self):
        # Live in Hatir: the factor is measured again every minute; a slightly larger one put the
        # same "+ 1526 X Water" a pixel lower, and it counted six times.
        factors = iter([(1.2972, None), (1.2972, None), (1.2990, None), (1.2950, None), (1.2990, None)])
        with scratch_directory() as directory, \
                unittest.mock.patch("bsgo_offline.combat_log.REMEASURE", 0.), \
                unittest.mock.patch("bsgo_offline.combat_log.detect_scale", side_effect=lambda image: next(factors)):
            log = RewardLog(directory)
            log.see(Image.new("RGB", (3840, 2160)))
            for _ in range(4):
                log.see(frame("line-water-2834.png", top=1600))
            self.assertEqual(log.lines, 1)

    def test_what_the_log_showed_before_the_run_is_not_counted(self):
        with scratch_directory() as directory:
            log = RewardLog(directory)
            log.see(frame("line-water-2834.png"))
            log.see(frame("line-water-2834.png"))
            self.assertEqual(log.lines, 0)

    def test_nothing_is_read_while_another_tab_shows_and_that_is_on_record(self):
        with scratch_directory() as directory:
            log = RewardLog(directory)
            chat = ChatScreen("combat-log", paid=lambda: ("line-water-2834.png",))
            log.see(chat.frame())
            chat.tab = "wing"
            log.see(chat.frame())
            self.assertEqual(log.summary()["tab_left"], 1)
            chat.tab = "combat-log"
            log.see(chat.frame())
            self.assertEqual(log.lines, 0, "the line shown again when the tab came back is an old one")

    def test_a_rock_whose_colour_misread_takes_the_line_it_paid(self):
        # Live 2026-12-05: Water rocks read as Tylium found no Tylium line, and a later rock took theirs.
        with scratch_directory() as directory:
            log = RewardLog(directory)
            log.see(Image.new("RGB", (3840, 2160)))
            log.see(frame("line-water-2834.png"))
            self.assertEqual(log.claim("Tylium")["item"], "Water")
            self.assertIsNone(log.claim("Tylium"))

    def test_a_line_no_rock_took_within_its_time_is_not_taken(self):
        with scratch_directory() as directory:
            log = RewardLog(directory)
            log.see(Image.new("RGB", (3840, 2160)))
            with unittest.mock.patch("bsgo_offline.combat_log.time.monotonic", return_value=1000.):
                log.see(frame("line-water-2834.png"))
            with unittest.mock.patch("bsgo_offline.combat_log.time.monotonic", return_value=1121.):
                self.assertIsNone(log.claim("Water"))

    def test_a_name_not_known_yet_still_counts_and_its_picture_is_kept(self):
        with scratch_directory() as directory, unittest.mock.patch("bsgo_offline.combat_log._known_words", return_value={}):
            log = RewardLog(directory)
            log.see(Image.new("RGB", (3840, 2160)))
            log.see(frame("line-water-2834.png"))
            self.assertEqual(log.totals, {None: 2834})
            self.assertEqual([row["amount"] for row in self.rows(directory) if "amount" in row], [2834])
            self.assertEqual(len(list((directory / "reward-lines").glob("*.png"))), 1)


if __name__ == "__main__":
    unittest.main()
