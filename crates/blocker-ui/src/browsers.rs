use std::collections::BTreeSet;

use eframe::egui::{self, RichText};
use shared::protocol::BrowserHeartbeatStatus;

use crate::app::{all_supported_browsers, DeadboltApp};
use crate::theme::{
    self, ACCENT_CRIMSON, ACCENT_OCHRE, ACCENT_SAGE, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};

impl DeadboltApp {
    pub(crate) fn render_browsers_view(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                theme::section_header(
                    ui,
                    "BROWSERS",
                    "See which installed browsers are connected to Deadbolt.",
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::secondary_button(ui, "Refresh").clicked() {
                    self.refresh_diagnostics();
                }
            });
        });
        ui.add_space(10.0);

        // Extension Setup banner (collapsible)
        theme::panel_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            egui::CollapsingHeader::new(
                RichText::new("Extension Setup & Folder Paths")
                    .size(13.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            )
            .default_open(false)
            .show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if let Some(ext_dir) = self.diagnostics.extension_dir.clone() {
                        if theme::secondary_button(ui, "Open Extension Folder").clicked() {
                            let _ = std::process::Command::new("explorer.exe")
                                .arg(&ext_dir)
                                .spawn();
                        }
                    }
                    if let Some(chr_dir) = self.diagnostics.chromium_ext_dir.clone() {
                        if theme::secondary_button(ui, "Copy Chromium Ext Path").clicked() {
                            ui.ctx().copy_text(chr_dir.display().to_string());
                            self.toast = Some((
                                format!("Copied Chromium extension path: {}", chr_dir.display()),
                                false,
                            ));
                        }
                        ui.label(
                            RichText::new(chr_dir.display().to_string())
                                .monospace()
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                    } else {
                        ui.label(
                            RichText::new(
                                "Extension bundle folder not found beside executable.",
                            )
                            .size(12.0)
                            .color(ACCENT_OCHRE),
                        );
                    }
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Chromium (Chrome, Edge, Brave): open chrome://extensions, enable Developer Mode, click 'Load unpacked' and select the copied folder.  Zen/Firefox: Deadbolt installer deploys deadbolt.xpi automatically.",
                    )
                    .size(11.5)
                    .color(TEXT_SECONDARY),
                );
            });
        });

        ui.add_space(12.0);

        let heartbeats: Vec<BrowserHeartbeatStatus> = self
            .service_status
            .as_ref()
            .map(|s| s.browser_heartbeats.clone())
            .unwrap_or_default();
        let installed_set: BTreeSet<String> = self
            .installed_browsers
            .iter()
            .map(|b| b.exe.to_ascii_lowercase())
            .collect();

        let browsers = all_supported_browsers();
        let total_w = ui.available_width();
        let cols_count = if total_w >= 840.0 {
            3usize
        } else if total_w >= 540.0 {
            2usize
        } else {
            1usize
        };

        for chunk in browsers.chunks(cols_count) {
            ui.columns(cols_count, |cols| {
                for (i, browser) in chunk.iter().enumerate() {
                    let matching: Vec<&BrowserHeartbeatStatus> = heartbeats
                        .iter()
                        .filter(|h| h.browser_exe.eq_ignore_ascii_case(&browser.exe))
                        .collect();
                    let verified = matching.iter().any(|h| h.verified);
                    let connected = !matching.is_empty();
                    let is_installed = installed_set.contains(&browser.exe.to_ascii_lowercase());
                    let nmh_check = self
                        .diagnostics
                        .nmh_checks
                        .get(&browser.exe.to_ascii_lowercase());

                    theme::panel_frame().show(&mut cols[i], |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(&browser.display_name)
                                    .size(15.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if verified {
                                        theme::status_tag(ui, "CONNECTED", ACCENT_SAGE);
                                    } else if connected {
                                        theme::status_tag(ui, "CONNECTING", ACCENT_OCHRE);
                                    } else {
                                        theme::status_tag(ui, "NOT RUNNING", TEXT_MUTED);
                                    }
                                    if let Some(chk) = nmh_check {
                                        if chk.registry_found && chk.manifest_exists {
                                            theme::status_tag(ui, "HOST OK", ACCENT_SAGE);
                                        } else if chk.registry_found {
                                            theme::status_tag(ui, "HOST BROKEN", ACCENT_OCHRE);
                                        } else if is_installed {
                                            theme::status_tag(ui, "HOST MISSING", ACCENT_CRIMSON);
                                        }
                                    }
                                },
                            );
                        });
                        ui.label(
                            RichText::new(format!(
                                "{} · {:?}{}",
                                browser.exe,
                                browser.engine,
                                if is_installed { " · installed" } else { "" }
                            ))
                            .monospace()
                            .size(11.5)
                            .color(TEXT_SECONDARY),
                        );
                        ui.add_space(8.0);
                        if let Some(hb) = matching.first() {
                            ui.label(
                                RichText::new(format!(
                                    "pid {}   pong {}",
                                    hb.root_pid,
                                    hb.last_pong_age_secs
                                        .map(|s| format!("{s}s ago"))
                                        .unwrap_or_else(|| "pending".into())
                                ))
                                .monospace()
                                .size(12.0)
                                .color(TEXT_PRIMARY),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "ext {}",
                                    hb.ext_id.as_deref().unwrap_or("-")
                                ))
                                .monospace()
                                .size(11.0)
                                .color(TEXT_MUTED),
                            );
                        } else {
                            let hint = match nmh_check {
                                Some(chk) if !chk.registry_found && is_installed => {
                                    "NMH registry key not found — run Deadbolt installer."
                                }
                                Some(chk) if chk.registry_found && !chk.manifest_exists => {
                                    "NMH manifest file missing on disk."
                                }
                                _ if is_installed => {
                                    "Installed — open browser with Deadbolt extension active."
                                }
                                _ => "No active heartbeat session.",
                            };
                            ui.label(RichText::new(hint).size(12.0).color(TEXT_MUTED));
                        }
                        if let Some(path) = nmh_check.and_then(|c| c.manifest_path.as_deref()) {
                            ui.label(
                                RichText::new(path)
                                    .monospace()
                                    .size(10.5)
                                    .color(TEXT_MUTED),
                            );
                        }
                    });
                }
            });
            ui.add_space(10.0);
        }
    }
}
