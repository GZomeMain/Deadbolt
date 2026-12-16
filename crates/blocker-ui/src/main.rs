#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets;
mod core;
mod theme;
mod ui;

use gpui_kit::component::TitleBar;
use gpui_kit::{px, size, AppContext as _, TaskExt as _, WindowBounds, WindowOptions};

use crate::assets::{register_embedded_fonts, DeadboltAssets};
use crate::ui::shell::DeadboltRoot;

fn main() {
    if core::tray::signal_if_already_running() {
        return;
    }

    let start_minimized = std::env::args().any(|a| a == "--minimized");

    gpui_kit::application()
        .with_assets(DeadboltAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            register_embedded_fonts(cx);
            theme::apply_deadbolt_theme(cx);

            let bounds = WindowBounds::centered(None, size(px(1120.0), px(720.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(bounds),
                window_min_size: Some(size(px(900.0), px(600.0))),
                show: !start_minimized,
                ..TitleBar::window_options()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("Deadbolt");
                cx.new(|cx| DeadboltRoot::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
