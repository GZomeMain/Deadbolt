pub mod actions;
pub mod activity;
pub mod date_input;
pub mod diagnostics;
pub mod guards;
pub mod ipc_client;
pub mod prefs;
pub mod presets;
pub mod schedule_grid;
pub mod shortcuts;
pub mod tray;
pub mod updater;
pub mod youtube_resolve;

use std::sync::Arc;

pub type WakeupFn = Arc<dyn Fn() + Send + Sync>;
