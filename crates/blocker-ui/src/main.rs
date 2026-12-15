#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod activity;
mod app;
mod blocks;
mod browsers;
mod diagnostics;
mod guards;
mod ipc_client;
mod overview;
mod prefs;
mod presets;
mod shortcuts;
mod theme;
mod tray;
mod updater;
mod youtube_resolve;

use std::sync::Arc;

use app::DeadboltApp;
use eframe::egui::Vec2;

fn main() -> eframe::Result<()> {
    let start_minimized = std::env::args().any(|a| a == "--minimized");
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size(Vec2::new(1120.0, 720.0))
            .with_min_inner_size(Vec2::new(900.0, 600.0))
            .with_visible(!start_minimized)
            .with_icon(Arc::new(theme::generate_app_icon()))
            .with_title("Deadbolt"),
        ..Default::default()
    };

    eframe::run_native(
        "Deadbolt",
        options,
        Box::new(|cc| Ok(Box::new(DeadboltApp::new(cc)))),
    )
}
