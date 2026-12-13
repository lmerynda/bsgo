//! The BSGO Wingman dashboard and runtime. One module per former Python module of
//! `tools/offline-bot/bsgo_offline` (see docs/architecture/rust-runtime-migration.md).

pub mod clock;
pub mod cv;
pub mod fixtures;
pub mod pil;
pub mod pyjson;

pub mod artifacts;
pub mod event_log;
pub mod events;
pub mod hud_regions;
pub mod hud_reader;
pub mod large_hud_reader;
pub mod np;
pub mod ship_telemetry;
pub mod state;
