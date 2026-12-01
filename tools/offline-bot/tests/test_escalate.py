"""Failed runs go to a Claude Code session (escalate.py): what is handed over, and the guards."""
import sys
import unittest

from support import scratch_directory

from bsgo_offline.escalate import COOLDOWN, PER_DAY, REPO, Escalation

DAY = 1795700000.  # 2026-11-26, local noon-ish


def failure(routine="auto_mine", cause="ValueError: assessed_native_stopped_view_required", stop="auto"):
    return {"routine": routine, "stop": stop, "cause": cause, "run_id": "manual-assist-abc123",
            "routine_reason": "no_rocks_in_view", "error": None}


class EscalationTests(unittest.TestCase):
    def hand(self, directory, running=False, fail=False):
        self.now, self.calls = DAY, []
        def launch(command, cwd):
            if fail:
                raise RuntimeError("not signed in")
            self.calls.append((command, cwd))
            return "backgrounded · 04e518e0"
        return Escalation(directory / "claude-hand-over.json", launch=launch, running=lambda: running,
                          clock=lambda: self.now, claude="claude.exe")

    def test_a_run_wingman_ended_itself_starts_one_named_background_session(self):
        with scratch_directory() as directory:
            hand = self.hand(directory)
            out = hand.handle(failure())
            self.assertTrue(out["started"])
            (command, cwd), = self.calls
            self.assertEqual(cwd, REPO)
            self.assertEqual(command[:6], ["claude.exe", "--bg", "--name", out["name"], "--permission-mode", "auto"])
            self.assertTrue(out["name"].startswith("Wingman: auto_mine ValueError"))
            prompt = command[-1]
            for needed in ("manual-assist-abc123", "auto_mine", "never push", "log --why --run manual-assist-abc123",
                           "Never when hostiles are near"):
                self.assertIn(needed, prompt)
            self.assertEqual(hand.state()["count"], 1)

    def test_user_stops_threats_and_other_routines_are_not_handed_over(self):
        with scratch_directory() as directory:
            hand = self.hand(directory)
            cases = {"stopped_by_user": failure(stop="manual", cause="F8"),
                     "threat_or_death": failure(cause="hostile_near: yellow enemy at 1400 m"),
                     "routine_not_handed_over": failure(routine="scan_selected")}
            for why, end in cases.items():
                with self.subTest(why=why):
                    self.assertEqual(hand.handle(end), {"started": False, "why": why})
            self.assertEqual(hand.handle(failure(cause="hull_lost"))["why"], "threat_or_death")
            self.assertEqual(hand.handle(failure(
                cause="RuntimeError: hull_below_half: mining_select_not_delivered: skipped_dependency"))["why"],
                "threat_or_death")
            # Live 2026-11-30: a ship lost mid-retreat ended with this cause and the routine's own reason.
            lost = {**failure(cause="navigation_stop_not_observed"), "routine_reason": "hull_below_half"}
            self.assertEqual(hand.handle(lost)["why"], "threat_or_death")
            docked = {**failure(cause="navigation_stop_not_observed"), "routine_reason": "destroyed"}
            self.assertEqual(hand.handle(docked)["why"], "threat_or_death")
            self.assertEqual(self.calls, [])

    def test_a_routine_is_handed_over_again_only_after_the_cooldown(self):
        with scratch_directory() as directory:
            hand = self.hand(directory)
            self.assertTrue(hand.handle(failure())["started"])
            self.now += COOLDOWN - 1
            self.assertEqual(hand.handle(failure())["why"], "cooldown")
            self.assertTrue(hand.handle(failure(routine="spectris_farm"))["started"], "another routine has its own")
            self.now += 2
            self.assertTrue(hand.handle(failure())["started"])

    def test_at_most_the_daily_count_then_again_the_next_day(self):
        with scratch_directory() as directory:
            hand = self.hand(directory)
            for _ in range(PER_DAY):
                self.assertTrue(hand.handle(failure())["started"])
                self.now += COOLDOWN
            self.assertEqual(hand.handle(failure())["why"], "daily_limit")
            self.now += 24 * 3600
            self.assertTrue(hand.handle(failure())["started"])
            self.assertEqual(hand.state()["count"], 1)

    def test_off_a_session_still_working_and_a_failed_launch_start_nothing(self):
        with scratch_directory() as directory:
            hand = self.hand(directory)
            hand.set_enabled(False)
            self.assertEqual(hand.handle(failure())["why"], "off")
            hand.set_enabled(True)
            self.assertTrue(hand.handle(failure())["started"])
        with scratch_directory() as directory:
            self.assertEqual(self.hand(directory, running=True).handle(failure())["why"],
                             "previous_hand_over_still_working")
        with scratch_directory() as directory:
            hand = self.hand(directory, fail=True)
            self.assertEqual(hand.handle(failure())["why"], "launch_failed")
            self.assertEqual(hand.state()["count"], 0, "a launch that failed is not counted")


    def test_the_sessions_utf8_output_is_kept_as_written(self):
        # Live: claude.exe's "backgrounded · 95d768fb" was stored as "backgrounded Â· 95d768fb".
        out = Escalation._launch([sys.executable, "-c", "import sys; sys.stdout.buffer.write("
                                  "'backgrounded \u00b7 95d768fb za\\u017c\\u00f3\\u0142\\u0107'.encode('utf-8'))"], REPO)
        self.assertEqual(out, "backgrounded · 95d768fb zażółć")

    def test_a_hand_over_left_blocked_after_its_report_does_not_hold_the_next_one(self):
        from bsgo_offline.escalate import working
        # `claude agents --json` rows, live 2026-11-27: the hand-over reported at 16:18 the day
        # before and still showed busy/blocked over a leftover shell 30 hours later.
        left = {"pid": 68032, "id": "995b778e", "kind": "background", "status": "busy", "state": "blocked",
                "name": "Wingman: auto_mine RuntimeError: mining_select_not_delivered: skipped_dependency"}
        other = {"pid": 70120, "kind": "interactive", "status": "busy", "name": "bsgo-f0"}
        self.assertFalse(working([left, other]))
        self.assertFalse(working([{**left, "state": "done"}]))
        self.assertFalse(working([{**left, "status": "idle", "state": None}]))
        self.assertTrue(working([{**left, "state": "working"}, other]))
        self.assertTrue(working([{k: v for k, v in left.items() if k != "state"}]))
        self.assertFalse(working([]))

    def test_a_travel_or_ship_change_that_did_its_job_is_not_handed_over(self):
        for routine, cause in (("travel", "arrived"), ("ship_change", "ship_changed"), ("ship_change", "ship_already")):
            with self.subTest(cause=cause), scratch_directory() as directory:
                hand = self.hand(directory)
                self.assertEqual(hand.handle(failure(routine, cause))["why"], "finished")
                self.assertEqual(self.calls, [])
        with scratch_directory() as directory:
            self.assertTrue(self.hand(directory).handle(failure("travel", "no_route"))["started"])


if __name__ == "__main__":
    unittest.main()
