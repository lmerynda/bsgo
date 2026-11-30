"""The panels' Today (/api/today) read from run folders as Wingman writes them."""
from datetime import datetime
import json
from pathlib import Path
import unittest

from bsgo_offline.day_stats import day_of, day_start, today
from bsgo_offline.npc_stats import RunRecorder
from support import scratch_directory


def at(text):
    return datetime.strptime(text, "%Y-%m-%d %H:%M:%S").timestamp()


def write(path, rows):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8")


def mined(when, resource, amount):
    return {"at": at(when), "decision": "mined", "resource": resource, "amount": amount}


class TodayTests(unittest.TestCase):
    def setUp(self):
        self._scratch = scratch_directory()
        self.root = Path(self._scratch.__enter__())
        self.addCleanup(self._scratch.__exit__, None, None, None)
        self.runs, self.npc = self.root / "runs", self.root / "npc-stats"

    def test_the_day_turns_at_eight_in_the_morning_not_at_midnight(self):
        self.assertEqual(day_of(at("2026-11-30 00:30:00")), "2026-11-29")
        self.assertEqual(day_of(at("2026-11-30 07:59:59")), "2026-11-29")
        self.assertEqual(day_of(at("2026-11-30 08:00:00")), "2026-11-30")
        self.assertEqual(day_start(at("2026-11-30 01:00:00")), at("2026-11-29 08:00:00"))

    def test_an_empty_day_is_all_zero(self):
        day = today(self.runs, self.npc, now=at("2026-11-30 01:00:00"))
        self.assertEqual(day["day"], "2026-11-29")
        self.assertEqual(day["mining"], {"runs": 0, "minutes": 0, "rocks": 0, "rocks_per_hour": None,
                                         "resources": {}})
        self.assertEqual((day["npc"]["kills"], day["npc"]["runs"], day["npc"]["cubits"]), (0, 0, 0))

    def test_mining_counts_rocks_after_eight_across_runs_including_one_still_running(self):
        write(self.runs / "run-a" / "mining" / "timeline.jsonl", [
            {"at": at("2026-11-29 07:30:00"), "step": "choosing"},
            mined("2026-11-29 07:50:00", "Water", 3000),  # yesterday's
            mined("2026-11-29 23:10:00", "Water", 3268),
            mined("2026-11-29 23:40:00", "Titanium", 12000),
            {"at": at("2026-11-30 00:10:00"), "step": "ended"}])
        write(self.runs / "run-b" / "mining" / "timeline.jsonl", [
            {"at": at("2026-11-30 00:20:00"), "step": "choosing"},
            mined("2026-11-30 00:35:00", "Water", 2477)])
        with (self.runs / "run-b" / "mining" / "timeline.jsonl").open("a", encoding="utf-8") as partial:
            partial.write('{"at": 17960')  # the running run's line half written
        mining = today(self.runs, self.npc, now=at("2026-11-30 00:50:00"))["mining"]
        self.assertEqual(mining["resources"], {"Titanium": {"rocks": 1, "amount": 12000},
                                               "Water": {"rocks": 2, "amount": 5745}})
        self.assertEqual((mining["runs"], mining["rocks"], mining["minutes"]), (2, 3, 75))
        self.assertEqual(mining["rocks_per_hour"], 2.4)

    def test_cubits_are_npc_pay_from_fights_and_farms_since_eight_only(self):
        write(self.runs / "fight" / "rewards.jsonl", [
            {"at": at("2026-11-29 07:00:00"), "amount": 500, "item": "Cubits"},
            {"at": at("2026-11-29 22:00:00"), "amount": 377, "item": "Cubits"},
            {"at": at("2026-11-29 22:01:00"), "amount": 1200, "item": "Titanium"}])
        (self.runs / "fight" / "npc_fight").mkdir()
        write(self.runs / "farm" / "rewards.jsonl", [{"at": at("2026-11-30 01:00:00"), "amount": 1326, "item": "Cubits"}])
        (self.runs / "farm" / "spectris_farm").mkdir()
        write(self.runs / "mine" / "rewards.jsonl", [{"at": at("2026-11-29 23:00:00"), "amount": 90, "item": "Cubits"}])
        (self.runs / "mine" / "mining").mkdir()
        self.assertEqual(today(self.runs, self.npc, now=at("2026-11-30 02:00:00"))["npc"]["cubits"], 1703)

    def test_a_fight_crossing_eight_counts_its_kills_after_eight_in_the_new_day(self):
        clock = [at("2026-11-30 07:40:00")]
        recorder = RunRecorder(self.npc, "fight-1", clock=lambda: clock[0])
        recorder.record({"kills": 4, "engaged": 5}, force=True)
        clock[0] = at("2026-11-30 08:20:00")
        recorder.record({"kills": 10, "engaged": 12}, force=True, ended=True)
        before = today(self.runs, self.npc, now=at("2026-11-30 07:59:00"))["npc"]
        after = today(self.runs, self.npc, now=at("2026-11-30 08:30:00"))["npc"]
        self.assertEqual((before["kills"], after["kills"]), (4, 6))
        self.assertEqual((after["runs"], after["seconds"]), (1, 1200.0))


if __name__ == "__main__":
    unittest.main()
