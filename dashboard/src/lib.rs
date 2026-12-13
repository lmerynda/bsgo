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
pub mod state;
pub mod sync;

pub mod input;
pub mod native_input;
pub mod native_capture;
#[cfg(windows)]
pub mod window_capture;
