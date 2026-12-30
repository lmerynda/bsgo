//! The served pages' own scripts, run in Node with a fake DOM and fake fetch:
//! tools/offline-bot/tests/test_dock_ui.py (the side panel, dock.html), test_modes_ui.py and
//! test_ship_telemetry_ui.py (observer.html), reproduced with the same check scripts in tests/ui/.

use std::path::PathBuf;
use std::process::Command;

fn assets() -> PathBuf {
    bsgo::observer_ui::asset_dir()
}

fn ui(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("ui").join(name)
}

/// `node <args>`: its exit code and output.
fn node(args: &[&std::ffi::OsStr]) -> (Option<i32>, String) {
    let output = Command::new("node").args(args).output().expect("node on PATH");
    let text = String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr);
    (output.status.code(), text)
}

fn dock(scenario: &str) {
    let (checks, page) = (ui("dock_ui_checks.js"), assets().join("dock.html"));
    let (code, text) = node(&[checks.as_os_str(), page.as_os_str(), scenario.as_ref()]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains(&format!("ok {scenario}")), "{text}");
}

macro_rules! dock_checks {
    ($($test:ident => $scenario:literal,)*) => {
        $(#[test] fn $test() { dock($scenario); })*
    };
}

dock_checks! {
    exrun_drones_switch_and_resume => "exrun_drones_switch_and_resume",
    stop_movement_sends_one_brake_request => "stop_movement_sends_one_brake_request",
    auto_repair_switch_shows_and_sets_the_one_setting => "auto_repair_switch_shows_and_sets_the_one_setting",
    mining_needs_a_resource_and_sends_the_chosen_ones => "mining_needs_a_resource_and_sends_the_chosen_ones",
    not_connected_offers_find_game_window => "status_not_connected",
    connecting_shows_progress_without_action => "status_connecting",
    unsupported_layout_is_watching_only => "status_unsupported_layout",
    other_sizes_calibrate_then_run_scaled_routines => "other_sizes_calibrate_then_run_scaled_routines",
    first_start_press_starts_with_no_enable_step => "first_start_press_starts",
    ready_and_active_routine_labels_and_stop => "status_ready_and_active",
    routine_failure_and_focus_wait_are_reported => "routine_failure_is_reported_not_silent",
    npc_mode_toggle_hides_mining_and_ignores_mining_keys => "npc_mode_toggle_hides_mining_and_ignores_mining_keys",
    npc_stats_show_this_run_last_run_and_today => "npc_stats_show_this_run_last_run_and_today",
    spectris_mode_is_its_own_activity => "spectris_mode_is_its_own_activity",
    gemino_mode_farms_blue_npcs_of_any_hp => "gemino_mode_farms_blue_npcs_of_any_hp",
    bonamist_mode_farms_its_platform_and_drones_under_2000_hp => "bonamist_mode_farms_its_platform_and_drones_under_2000_hp",
    spectris_farm_starts_without_a_token_and_its_graph_follows_the_loop => "spectris_farm_starts_without_a_token_and_its_graph_follows_the_loop",
    decision_graph_follows_the_mining_loop => "decision_graph_follows_the_mining_loop",
    unreachable_app_is_reported => "status_app_down",
    scan_start_needs_a_fresh_still_view_and_assist_mode => "start_refused_until_checked",
    one_press_start_posts_current_token_and_assessment => "start_scan_posts_exact_body",
    approach_needs_three_checks_and_wheel_point => "start_approach_requires_all_checks_and_point",
    check_clears_on_scene_change_and_expiry => "check_clears_on_scene_change_and_expiry",
    hotkeys_never_replay_and_route_like_buttons => "hotkeys_never_replay_and_route",
    stop_everything_button_posts_stop_everything => "stop_everything_button",
    unknown_readings_show_dash_not_zero => "readings_unknown_show_dash",
    hud_scale_change_is_named_instead_of_no_target => "hud_scale_changed_is_named_not_no_target",
}

/// observer.html's inline script with its start-up replaced by `hook`, in `harness`, run by node.
fn observer_harness(harness: &str, hook: &str) -> (Option<i32>, String) {
    let html = std::fs::read_to_string(assets().join("observer.html")).unwrap();
    let start = html.find("<script>").expect("an inline script") + "<script>".len();
    let script = &html[start..start + html[start..].find("</script>").unwrap()];
    let tail = "  refreshLive();
  refreshGameState();
  setInterval(renderLive,250);
})();";
    assert!(script.contains(tail), "the page's start-up the harness replaces");
    let script = script.replace(tail, &format!("  {hook}
}})();"));
    let harness = std::fs::read_to_string(ui(harness)).unwrap().replace("eval(SCRIPT)", &format!("eval({})", serde_json::to_string(&script).unwrap()));
    let path = std::env::temp_dir().join(format!("bsgo-observer-ui-{}.js", uuid::Uuid::new_v4().simple()));
    std::fs::write(&path, harness).unwrap();
    let result = node(&[path.as_os_str()]);
    let _ = std::fs::remove_file(&path);
    result
}

#[test]
fn selection_never_activates_and_stop_everything_remains_available_during_start() {
    let (code, text) = observer_harness("modes_ui_harness.js",
        "globalThis.ui={set:(s,m,a)=>{startup=s;mode=m;actions=a;renderLive();},selectMode,selectAction,requestMode,requestAction,requestStartup,captureAssessment,renderLive};");
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("Modes checks passed"), "{text}");
}

#[test]
fn native_display_fallback_freshness_and_numeric_rejection() {
    let (code, text) = observer_harness("ship_telemetry_ui_harness.js", "globalThis.show=(s,m,a)=>{startup=s;mode=m;actions=a;renderLive();};");
    assert_eq!(code, Some(0), "{text}");
    let values: serde_json::Value = serde_json::from_str(text.trim()).unwrap_or_else(|e| panic!("{e}: {text}"));
    let live = &values["live"];
    assert_eq!((&live["speed"], &live["hull"], &live["energy"]), (&"25.7 m/s".into(), &"4,684 / 5,005".into(), &"671 / 800".into()));
    assert_eq!((&live["hp"], &live["startDisabled"], &live["target"]), (&"UNKNOWN".into(), &true.into(), &"No asteroid selected".into()));
    assert_eq!((&values["targetLive"]["hp"], &values["targetLive"]["startDisabled"]), (&"3,000 / 3,180".into(), &true.into()));
    for name in ["targetStale", "targetGeometry", "targetWrongFrame", "targetConflict"] {
        assert_eq!(values[name]["hp"], "UNKNOWN", "{name}");
    }
    // Display-only instruments do not hide rejected calibrated fields or unavailable asteroid
    // identity/health from the field-health count.
    assert!(live["issues"].as_str().unwrap().contains("7 field issues"), "{}", live["issues"]);
    for name in ["stale", "wrongFrame", "invalid"] {
        for field in ["speed", "hull", "energy"] {
            assert_eq!(values[name][field], "UNKNOWN", "{name} {field}");
        }
    }
    assert_eq!((&values["malformed"]["speed"], &values["malformed"]["energy"]), (&"UNKNOWN".into(), &"UNKNOWN".into()));
}

#[test]
fn live_viewer_retains_only_fenced_pixels_and_tracks_source_frame() {
    let (checks, page) = (ui("cockpit_viewer_checks.js"), assets().join("observer.html"));
    let (code, text) = node(&[checks.as_os_str(), page.as_os_str(), "--retain".as_ref()]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("Viewer checks passed"), "{text}");
}
