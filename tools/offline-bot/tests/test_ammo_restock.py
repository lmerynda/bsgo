"""Rocket ammo: the plate count read off live frames, and the restock that buys a batch.

Fixtures keep the ammo panel and slot plates of six 2560 x 1440 Gemino frames
(2026-11-13/14, HUD 0.8655-0.8678): idle 3026, firing 1552 (the white outline ring
crosses the plate), 751 with no panel, the SWITCH AMMO panel collapsed, Standard
expanded at 646, and 666 after one x20 click. Values read off by eye.
"""
import fixture_data  # noqa: F401  restores packed test images first
import math
from pathlib import Path
import unittest
from unittest.mock import patch

from PIL import Image

from bsgo_offline.ammo_plates import read_ammo, rocket_ammo
from bsgo_offline.ammo_restock import BUY, CLOSE, EXPAND, AmmoRestock, buy_ready, panel_open
from bsgo_offline.weapon_slots import slot_centre

ROOT = Path(__file__).resolve().parent / "fixtures" / "ammo"
ROCKETS = (2, 3, 4, 5, 6, 7)


def frame(name):
    with Image.open(ROOT / name) as opened:
        return opened.convert("RGB")


class PlateTests(unittest.TestCase):
    def test_the_rocket_pool_reads_off_the_plates_at_nearby_hud_scales(self):
        for name, count in (("nov13-ammo-3026-idle.png", 3026), ("nov13-ammo-1552-firing.png", 1552),
                            ("nov14-ammo-751-no-panel.png", 751), ("nov14-ammo-panel-standard-646.png", 646),
                            ("nov14-ammo-panel-bought-666.png", 666)):
            image = frame(name)
            for scale in (.86, .8655, .8678, .872):
                with self.subTest(name=name, scale=scale):
                    self.assertEqual(rocket_ammo(image, scale, ROCKETS), count)

    def test_a_firing_slots_outline_ring_never_reads_as_a_digit(self):
        # Live: the ring crossing slot 2's plate read 1552 as five glyphs, then as 155.
        image = frame("nov13-ammo-1552-firing.png")
        for scale in (.86, .8655, .8678, .872):
            readings = [read_ammo(image, scale, slot) for slot in ROCKETS]
            self.assertTrue(all(r in (None, 1552) for r in readings), (scale, readings))

    def test_the_lasers_plates_read_their_own_count(self):
        self.assertEqual(read_ammo(frame("nov13-ammo-3026-idle.png"), .8678, 8), 7691)


class PanelTests(unittest.TestCase):
    def test_the_panel_and_its_buy_button_are_seen_only_when_they_show(self):
        for name, shown, buy in (("nov14-ammo-751-no-panel.png", False, False),
                                 ("nov13-ammo-1552-firing.png", False, False),
                                 ("nov14-ammo-panel-open.png", True, False),
                                 ("nov14-ammo-panel-standard-646.png", True, True),
                                 ("nov14-ammo-panel-bought-666.png", True, True)):
            image = frame(name)
            for scale in (.855, .8655, .8678, .875):
                with self.subTest(name=name, scale=scale):
                    self.assertEqual(panel_open(image, scale), shown)
                    self.assertEqual(buy_ready(image, scale), buy)


class GamePanel:
    """The SWITCH AMMO panel as the game runs it: a right-click on a rocket slot opens it and
    a second one closes it, the button left of Standard expands it, each x20 click buys 20
    rounds for 2000 Tylium. A click on its X also lands on the quest tracker under it
    (counted). Any other click lands on space and steers the ship (counted)."""
    SIZE, SCALE = (2560, 1440), .8655

    def __init__(self, ammo, tylium=10 ** 7, opens=True):
        self.ammo, self.tylium, self.opens = ammo, tylium, opens
        self.state, self.steers, self.clicks, self.buys, self.tracker = "closed", 0, [], [], 0

    def near(self, x, y, offset, slack=12):
        px, py = self.SIZE[0] - offset[0] * self.SCALE, self.SIZE[1] - offset[1] * self.SCALE
        return math.hypot(x - px, y - py) <= slack

    def click(self, x, y, button):
        self.clicks.append((x, y, button))
        slot = slot_centre(3, self.SIZE, self.SCALE)
        if button == "right" and math.hypot(x - slot[0], y - slot[1]) <= 6:
            self.state = ("open" if self.opens else "closed") if self.state == "closed" else "closed"
        elif self.state != "closed" and button == "left" and self.near(x, y, CLOSE):
            self.state, self.tracker = "closed", self.tracker + 1
        elif self.state == "open" and button == "left" and self.near(x, y, EXPAND):
            self.state = "expanded"
        elif self.state == "expanded" and button == "left" and self.near(x, y, BUY):
            self.buys.append((x, y))
            if self.tylium >= 2000:
                self.tylium, self.ammo = self.tylium - 2000, self.ammo + 20
        else:
            self.steers += 1

    def capture(self):
        image = Image.new("RGB", self.SIZE)
        image.panel = self.state  # read by the patched vision below
        return image

    def vision(self):
        return (patch("bsgo_offline.ammo_restock.panel_open", side_effect=lambda image, scale: image.panel != "closed"),
                patch("bsgo_offline.ammo_restock.buy_ready", side_effect=lambda image, scale: image.panel == "expanded"),
                patch("bsgo_offline.ammo_restock.read_ammo", side_effect=lambda image, scale, slot: self.ammo))


class RestockTests(unittest.TestCase):
    def restock(self, game, **kwargs):
        decisions, gaps = [], []
        restock = AmmoRestock(sleep=gaps.append, **kwargs)
        a, b, c = game.vision()
        with a, b, c:
            tried = restock.check(ammo=game.ammo, scale=game.SCALE, slot=3, capture=game.capture, click=game.click,
                                  decide=lambda kind, **detail: decisions.append({"kind": kind, **detail}), now=0.)
        return tried, decisions, gaps

    def test_a_low_pool_gets_one_batch_of_2000_rounds_and_the_panel_is_closed(self):
        game = GamePanel(ammo=250)
        tried, decisions, _ = self.restock(game)
        self.assertTrue(tried)
        self.assertEqual((game.ammo, len(game.buys), 10 ** 7 - game.tylium), (2250, 100, 200000))
        self.assertEqual(game.state, "closed")
        self.assertEqual(game.steers, 0, "no click landed on space")
        self.assertEqual(game.tracker, 0, "closed by a second right-click, not through the quest tracker")
        self.assertEqual([c[2] for c in game.clicks].count("right"), 2)
        self.assertEqual(decisions[-1]["kind"], "restock_bought")
        self.assertEqual(decisions[-1]["bought"], 2000)

    def test_buy_clicks_come_six_or_seven_a_second_and_never_twice_alike(self):
        game = GamePanel(ammo=250)
        _, _, gaps = self.restock(game)
        clicks = [g for g in gaps if g not in (.8, .25)]  # the gaps after buy clicks: not the settles or the reads
        self.assertEqual(len(clicks), 100)
        self.assertTrue(1 / 7.5 < sum(clicks) / len(clicks) < 1 / 5.5, sum(clicks) / len(clicks))
        self.assertGreater(len(set(clicks)), 90)
        self.assertGreater(len(set(game.buys)), 20, "the click point moves a little each time")

    def test_running_out_of_tylium_ends_the_batch_early_and_closes_the_panel(self):
        game = GamePanel(ammo=250, tylium=30 * 2000)
        _, decisions, _ = self.restock(game)
        self.assertEqual(game.ammo, 250 + 30 * 20)
        self.assertLessEqual(len(game.buys), 50, "stops once two reads show no new rounds")
        self.assertEqual(decisions[-1]["kind"], "restock_rounds_stopped")
        self.assertEqual((game.state, game.steers), ("closed", 0))

    def test_a_panel_that_does_not_open_gets_no_further_click(self):
        game = GamePanel(ammo=250, opens=False)
        tried, decisions, _ = self.restock(game)
        self.assertTrue(tried)
        self.assertEqual([c[2] for c in game.clicks], ["right"])
        self.assertEqual(decisions[-1]["kind"], "restock_no_panel")

    def test_a_pool_above_the_threshold_or_a_switched_off_restock_clicks_nothing(self):
        for game, kwargs in ((GamePanel(ammo=300), {}), (GamePanel(ammo=50), {"enabled": lambda: False})):
            tried, _, _ = self.restock(game, **kwargs)
            self.assertFalse(tried)
            self.assertEqual(game.clicks, [])


if __name__ == "__main__":
    unittest.main()
