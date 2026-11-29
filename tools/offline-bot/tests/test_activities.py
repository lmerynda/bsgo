"""The activity switcher's chain: stop what runs, change ship, then start or hand over to the user."""
import unittest

from bsgo_offline.activities import ActivitySwitch, switch


class Dashboard:
    """The dashboard's API as the switch drives it: what runs, starts, stops and their results."""
    def __init__(self, owner=None, sector="51 BONAMIST", ship_change="ship_changed", travel="arrived",
                 gear="gear_changed"):
        self.owner, self.sector, self.ship_change, self.travel, self.gear = owner, sector, ship_change, travel, gear
        self.calls, self.last = [], {}

    def running(self):
        return self.owner

    def stop(self, routine):
        self.calls.append(("stop", routine))
        self.owner = None
        return {"accepted": True, "reason": "stopping"}

    def wait(self, routine, seconds):
        if routine == "travel":
            return {"result": {"reason": None, "probe_evidence": {"reason": self.travel,
                    "hops": [{"to": "MUNINN"}, {"to": "HATIR"}] if self.travel == "arrived" else []}}}
        if routine == "ship_change":
            # As the panel reports it: the routine's own fields under probe_evidence.
            if self.ship_change != "ship_changed":
                reason = self.ship_change  # a failure stays a failure
            else:
                reason = "ship_changed_docked" if self.last.get("stay") else "ship_changed"
            return {"result": {"reason": reason, "sector": None,
                               "probe_evidence": {"reason": reason, "sector": self.sector}}}
        if routine == "gear_change":
            return {"result": {"reason": self.gear, "probe_evidence": {"reason": self.gear, "done": ["fill-W1"]}}}
        return {"state": "recorded"}

    def jump(self, sector):
        self.calls.append(("jump", sector))
        return {"accepted": True, "reason": "arrived", "sector": sector, "hops": [{"to": "MUNINN"}, {"to": sector}]}

    def start(self, routine, **request):
        self.calls.append(("start", routine, request))
        self.last = request
        return {"accepted": True, "reason": "arming"}


class ActivityTests(unittest.TestCase):
    def test_a_farm_moves_its_weapons_from_the_other_farm_ship_before_its_own_change(self):
        dashboard = Dashboard(sector="227 GEMINO")
        out = switch(dashboard, "gemino_farm")
        starts = [(call[1], call[2].get("ship"), call[2].get("stay"), call[2].get("ops")) for call in dashboard.calls]
        self.assertEqual([(routine, ship) for routine, ship, _, _ in starts],
                         [("ship_change", "Nidhogg"), ("gear_change", "Nidhogg"), ("ship_change", "Jormung"),
                          ("gear_change", "Jormung"), ("ship_change", None)])
        self.assertEqual(dashboard.calls[-1][2], {"ship": None, "undock": True}, "only undocks the commanded ship")
        self.assertEqual(starts[0][2], True, "commanded and kept docked")
        self.assertEqual(starts[1][3], [{"clear": {"slots": ["W1", "W2", "W3", "W4", "W5", "W6", "W7", "W8"], "carry": "add"}}])
        self.assertTrue(all(op["fill"]["carried"] for op in starts[3][3][1:-1]), "only what the clear took out")
        self.assertEqual(starts[3][3][0], {"clear": {"slots": ["W1", "W2", "W3", "W4", "W5", "W6", "W7", "W8"]}},
                         "its own weapons to the hold first, not carried")
        self.assertEqual([op["fill"]["type"] for op in starts[3][3][1:-1]], ["Missile launchers", "Cannons"])
        self.assertEqual(starts[3][3][-1], {"forget": {}}, "the carried set is forgotten only once filled")
        self.assertEqual((out["accepted"], out["reason"]), (True, "fly_to_the_spot"))

    def test_a_failed_command_starts_no_gear_step(self):
        dashboard = Dashboard(sector="227 GEMINO", ship_change="ship_not_in_hangar")
        out = switch(dashboard, "gemino_farm")
        self.assertEqual((out["accepted"], out["reason"]), (False, "ship_not_in_hangar"))
        self.assertEqual([call[1] for call in dashboard.calls], ["ship_change"])

    def test_a_gear_step_that_fails_ends_the_switch_before_undocking(self):
        dashboard = Dashboard(sector="227 GEMINO", gear="install_dialog_not_shown")
        out = switch(dashboard, "gemino_farm")
        self.assertEqual((out["accepted"], out["reason"]), (False, "install_dialog_not_shown"))
        self.assertEqual([call[1] for call in dashboard.calls], ["ship_change", "gear_change"])

    def test_mining_moves_no_gear(self):
        dashboard = Dashboard(sector="HATIR")
        switch(dashboard, "hatir_mining")
        self.assertNotIn("gear_change", [call[1] for call in dashboard.calls])

    def test_a_platform_farm_stops_the_running_routine_changes_ship_and_asks_for_the_spot(self):
        dashboard = Dashboard(owner="auto_mine")
        out = switch(dashboard, "bonamist_farm")
        self.assertEqual(dashboard.calls, [("stop", "auto_mine"), ("start", "ship_change", {"ship": "Jormung"})])
        self.assertEqual((out["accepted"], out["reason"]), (True, "fly_to_the_spot"))
        self.assertIn("F9", out["next"])

    def test_hatir_mining_in_hatir_starts_auto_mine_after_the_hel(self):
        dashboard = Dashboard(sector="HATIR")
        out = switch(dashboard, "hatir_mining")
        self.assertEqual(dashboard.calls, [("start", "ship_change", {"ship": "Hel"}), ("start", "auto_mine", {})])
        self.assertTrue(out["accepted"])

    def test_another_sector_changes_ship_here_first_then_jumps_there_and_starts(self):
        # The user: where there is an outpost, change ship first; then the jumps.
        dashboard = Dashboard(sector="51 BONAMIST")
        out = switch(dashboard, "hatir_mining")
        self.assertEqual(dashboard.calls, [("start", "ship_change", {"ship": "Hel"}),
                                           ("start", "travel", {"sector": "HATIR"}), ("start", "auto_mine", {})])
        self.assertTrue(out["accepted"])
        self.assertIn({"travelled": "arrived", "hops": ["MUNINN", "HATIR"]}, out["steps"])

    def test_exrun_mining_jumps_there_in_the_hel_and_mines(self):
        dashboard = Dashboard(sector="HATIR")
        out = switch(dashboard, "exrun_mining")
        self.assertEqual(dashboard.calls, [("start", "ship_change", {"ship": "Hel"}),
                                           ("start", "travel", {"sector": "276 EXRUN"}), ("start", "auto_mine", {})])
        self.assertTrue(out["accepted"])

    def test_a_failed_jump_ends_the_switch_before_any_routine_starts(self):
        dashboard = Dashboard(sector="51 BONAMIST", travel="no_route")
        out = switch(dashboard, "hatir_mining")
        self.assertEqual((out["accepted"], out["reason"]), (False, "no_route"))
        self.assertNotIn(("start", "auto_mine", {}), dashboard.calls)

    def test_a_failed_ship_change_ends_the_switch_with_its_cause(self):
        dashboard = Dashboard(ship_change="dock_not_offered")
        out = switch(dashboard, "bonamist_farm")
        self.assertEqual((out["accepted"], out["reason"]), (False, "dock_not_offered"))

    def test_the_dashboard_runs_one_switch_at_a_time_and_refuses_unknown_activities(self):
        import threading
        gate = threading.Event()
        class Slow(Dashboard):
            def wait(self, routine, seconds):
                gate.wait(5)
                return super().wait(routine, seconds)
        switcher = ActivitySwitch(lambda: Slow())
        self.assertEqual(switcher.begin("nowhere")["reason"], "unknown_activity")
        self.assertTrue(switcher.begin("bonamist_farm")["accepted"])
        self.assertEqual(switcher.begin("hatir_mining")["reason"], "switch_in_progress")
        gate.set()
        for _ in range(100):
            if not switcher.snapshot()["running"]:
                break
            threading.Event().wait(.05)
        state = switcher.snapshot()
        self.assertEqual(state["outcome"]["reason"], "fly_to_the_spot")
        self.assertEqual(state["activities"]["hatir_mining"], "Hatir asteroid farm")
        self.assertIn("51 BONAMIST", state["sectors"])

    def test_the_panels_jump_runs_the_hops_alone(self):
        import threading
        dashboard = Dashboard()
        switcher = ActivitySwitch(lambda: dashboard)
        self.assertEqual(switcher.begin(sector="NOWHERE")["reason"], "unknown_sector")
        self.assertEqual(switcher.begin(sector="HATIR")["reason"], "jumping")
        for _ in range(100):
            if not switcher.snapshot()["running"]:
                break
            threading.Event().wait(.05)
        self.assertEqual(dashboard.calls, [("jump", "HATIR")], "no ship change, no routine")
        self.assertEqual(switcher.snapshot()["outcome"]["steps"], [{"travelled": "arrived", "hops": ["MUNINN", "HATIR"]}])


if __name__ == "__main__":
    unittest.main()
