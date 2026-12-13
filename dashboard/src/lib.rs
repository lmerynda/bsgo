//! The BSGO Wingman dashboard and runtime. One module per former Python module of
//! `tools/offline-bot/bsgo_offline` (see docs/architecture/rust-runtime-migration.md).

pub mod clock;
pub mod http;
pub mod cv;
pub mod fixtures;
pub mod pil;
pub mod pyjson;

pub mod artifacts;
pub mod event_log;
pub mod events;
pub mod hud_regions;
pub mod state;
