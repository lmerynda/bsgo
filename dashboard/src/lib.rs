//! The BSGO Wingman dashboard and runtime. One module per module of the
//! former Python runtime (see docs/architecture/rust-runtime-migration.md).

pub mod clock;
pub mod exception;
pub mod http;
pub mod cv;
pub mod fixtures;
pub mod pil;
pub mod pyjson;
pub mod repo;

pub mod artifacts;
pub mod event_log;
pub mod events;
pub mod hud_regions;
pub mod hud_reader;
pub mod large_hud_reader;
pub mod np;
pub mod ship_telemetry;
pub mod stationary_scan;
pub mod hud_layout;
pub mod hud_calibration;
pub mod game_state;
pub mod dialogs;
pub mod squad_targets;
pub mod recognition;
pub mod mining_recognition;
pub mod hud_scale;
pub mod selected_scan_vision;
pub mod visible_scan_vision;
pub mod spectris_vision;
pub mod factions;
pub mod sector;
pub mod combat_log;
pub mod selected_target;
pub mod startup_layout;
pub mod system_map;
pub mod fly_to;
pub mod state;

pub mod difflib;
pub mod galaxy_map;

pub mod ammo_plates;
pub mod ammo_restock;
pub mod notification;
pub mod auto_repair;
pub mod loadout;
pub mod log_retention;
pub mod run_timing;
pub mod weapon_slots;
pub mod day_stats;
pub mod npc_stats;
pub mod stats;
pub mod execution;
pub mod execution_status;
pub mod npc_farm;
pub mod npc_farm_demo;
pub mod policy;
pub mod readiness;
pub mod scan_catalog;
pub mod tracking;
pub mod trace;
pub mod replay;
pub mod sync;
pub mod diagnostics;

pub mod input;
pub mod native_input;
pub mod native_capture;
pub mod live_frame;
pub mod game_observation;
pub mod observation_api;
pub mod hotkeys;
pub mod dock_window;
pub mod side_panel;
#[cfg(windows)]
pub mod window_capture;

pub mod selected_scan_toggle;
pub mod gear;
pub mod ship_change;
pub mod travel;
pub mod ui_probe;
pub mod manual_assist;
pub mod escalate;
pub mod incidents;
pub mod program;
pub mod ship;
pub mod npc_fight;
pub mod mining;
pub mod activities;
pub mod wingman;
pub mod wingman_mcp;
pub mod spectris_farm;
pub mod station;

pub mod scan_probe;
pub mod throttle_probe;
pub mod approach_probe;
pub mod visible_scan_probe;
pub mod field_scan;
pub mod flying_scan;
pub mod manual_routines;
pub mod manual_assist_session;
pub mod easy_launcher;
pub mod observer_ui;
