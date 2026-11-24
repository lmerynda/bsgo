"""Exercise the Wingman side panel's inline script in Node with a fake DOM and fake fetch."""
from pathlib import Path
import shutil
import subprocess
import unittest


HERE = Path(__file__).resolve().parent
DOCK_HTML = HERE.parents[0] / "bsgo_offline" / "dock.html"
CHECKS = HERE / "dock_ui_checks.js"


@unittest.skipUnless(shutil.which("node"), "Node unavailable")
class DockUiTests(unittest.TestCase):
    def run_scenario(self, name):
        result = subprocess.run(["node", str(CHECKS), str(DOCK_HTML), name],
                                capture_output=True, text=True, timeout=20)
        self.assertEqual(result.returncode, 0, result.stderr or result.stdout)
        self.assertIn(f"ok {name}", result.stdout)

    def test_stop_movement_sends_one_brake_request_while_paused(self):
        self.run_scenario("stop_movement_sends_one_brake_request_while_paused")

    # Status line and state action
    def test_auto_repair_switch_shows_and_sets_the_one_setting(self):
        self.run_scenario("auto_repair_switch_shows_and_sets_the_one_setting")

    def test_mining_needs_a_resource_and_sends_the_chosen_ones(self):
        self.run_scenario("mining_needs_a_resource_and_sends_the_chosen_ones")

    def test_not_connected_offers_find_game_window(self):
        self.run_scenario("status_not_connected")

    def test_connecting_shows_progress_without_action(self):
        self.run_scenario("status_connecting")

    def test_unsupported_layout_is_watching_only_without_enable(self):
        self.run_scenario("status_unsupported_layout")

    def test_other_sizes_calibrate_then_run_scaled_routines(self):
        self.run_scenario("other_sizes_calibrate_then_run_scaled_routines")

    def test_first_start_press_enables_a_session_pause_but_not_a_pause_switch(self):
        self.run_scenario("status_paused_and_enable")

    def test_ready_and_active_routine_labels_and_stop(self):
        self.run_scenario("status_ready_and_active")

    def test_routine_failure_and_focus_wait_are_reported(self):
        self.run_scenario("routine_failure_is_reported_not_silent")

    def test_npc_mode_toggle_hides_mining_and_ignores_mining_keys(self):
        self.run_scenario("npc_mode_toggle_hides_mining_and_ignores_mining_keys")

    def test_npc_stats_show_this_run_last_run_and_today(self):
        self.run_scenario("npc_stats_show_this_run_last_run_and_today")

    def test_spectris_mode_is_its_own_activity(self):
        self.run_scenario("spectris_mode_is_its_own_activity")

    def test_gemino_mode_farms_blue_npcs_of_any_hp(self):
        self.run_scenario("gemino_mode_farms_blue_npcs_of_any_hp")

    def test_bonamist_mode_farms_its_platform_and_drones_under_2000_hp(self):
        self.run_scenario("bonamist_mode_farms_its_platform_and_drones_under_2000_hp")

    def test_spectris_farm_starts_without_a_token_and_its_graph_follows_the_loop(self):
        self.run_scenario("spectris_farm_starts_without_a_token_and_its_graph_follows_the_loop")

    def test_decision_graph_follows_the_mining_loop(self):
        self.run_scenario("decision_graph_follows_the_mining_loop")

    def test_unreachable_app_is_reported(self):
        self.run_scenario("status_app_down")

    # Start gating
    def test_scan_start_needs_a_fresh_still_view_and_assist_mode(self):
        self.run_scenario("start_refused_until_checked")

    def test_one_press_start_posts_current_token_and_assessment(self):
        self.run_scenario("start_scan_posts_exact_body")

    def test_approach_needs_three_checks_and_wheel_point(self):
        self.run_scenario("start_approach_requires_all_checks_and_point")

    def test_check_clears_on_scene_change_and_expiry(self):
        self.run_scenario("check_clears_on_scene_change_and_expiry")

    # Hotkeys and pause
    def test_hotkeys_never_replay_and_route_like_buttons(self):
        self.run_scenario("hotkeys_never_replay_and_route")

    def test_pause_button_posts_pause(self):
        self.run_scenario("pause_button")

    # Readings
    def test_unknown_readings_show_dash_not_zero(self):
        self.run_scenario("readings_unknown_show_dash")

    def test_hud_scale_change_is_named_instead_of_no_target(self):
        self.run_scenario("hud_scale_changed_is_named_not_no_target")


if __name__ == "__main__":
    unittest.main()
