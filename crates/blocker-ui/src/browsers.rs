use std::collections::BTreeSet;

use eframe::egui::{self, RichText};
use shared::protocol::BrowserHeartbeatStatus;

use crate::app::{all_supported_browsers, DeadboltApp};
use crate::theme::{
    self, ACCENT_CRIMSON, ACCENT_OCHRE, ACCENT_SAGE, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};

impl DeadboltApp {
    pub(crate) fn render_browsers_view(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            theme::section_label(ui, "BROWSERS");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::secondary_small_button(ui, "Refresh", true).clicked() {
                    self.refresh_diagnostics();
                }
            });
        });
        ui.add_space(10.0);

        // Extension Setup banner (collapsible)
        theme::panel_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            egui::CollapsingHeader::new(
                RichText::new("Extension Setup")
                    .size(13.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            )
            .default_open(false)
            .show(ui, |ui| {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if let Some(ext_dir) = self.diagnostics.extension_dir.clone() {
                        if theme::secondary_button(ui, "Open Extension Folder").clicked() {
                            let _ = std::process::Command::new("explorer.exe")
                                .arg(&ext_dir)
                                .spawn();
                        }
                    }
                    if let Some(chr_dir) = self.diagnostics.chromium_ext_dir.clone() {
                        if theme::secondary_button(ui, "Copy Chromium Path").clicked() {
                            ui.ctx().copy_text(chr_dir.display().to_string());
                            self.toast = Some((
                                format!("Copied: {}", chr_dir.display()),
                                false,
                            ));
                        }
                    } else {
                        ui.label(
                            RichText::new("Extension bundle not found beside executable.")
                                .size(12.0)
                                .color(ACCENT_OCHRE),
                        );
                    }
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Chromium: open chrome://extensions, enable Developer Mode, click 'Load unpacked' and select the copied folder.  Zen/Firefox: deployed automatically by the installer.",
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
                                    .size(14.5)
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
                                    } else if let Some(chk) = nmh_check {
                                        if is_installed && !chk.registry_found {
                                            theme::status_tag(ui, "HOST MISSING", ACCENT_CRIMSON);
                                        } else if chk.registry_found && !chk.manifest_exists {
                                            theme::status_tag(ui, "HOST BROKEN", ACCENT_OCHRE);
                                        } else {
                                            theme::status_tag(ui, "IDLE", TEXT_MUTED);
                                        }
                                    } else {
                                        theme::status_tag(ui, "IDLE", TEXT_MUTED);
                                    }
                                },
                            );
                        });
                        ui.label(
                            RichText::new(if is_installed {
                                format!("{} · Installed", browser.exe)
                            } else {
                                browser.exe.clone()
                            })
                            .monospace()
                            .size(11.5)
                            .color(TEXT_SECONDARY),
                        );
                        ui.add_space(8.0);
                        if let Some(hb) = matching.first() {
                            let age_txt = hb
                                .last_pong_age_secs
                                .map(|s| format!("Active · {s}s ago"))
                                .unwrap_or_else(|| "Connecting...".into());
                            ui.label(
                                RichText::new(age_txt)
                                    .size(12.0)
                                    .color(ACCENT_SAGE),
                            );
                        } else {
                            let (hint, col) = match nmh_check {
                                Some(chk) if !chk.registry_found && is_installed => (
                                    "Native host not registered — run installer.",
                                    ACCENT_CRIMSON,
                                ),
                                Some(chk) if chk.registry_found && !chk.manifest_exists => (
                                    "Native host manifest missing.",
                                    ACCENT_OCHRE,
                                ),
                                _ if is_installed => (
                                    "Open browser with Deadbolt extension.",
                                    TEXT_MUTED,
                                ),
                                _ => ("Not installed", TEXT_MUTED),
                            };
                            let lbl = ui.label(RichText::new(hint).size(12.0).color(col));
                            if let Some(path) = nmh_check.and_then(|c| c.manifest_path.as_deref())
                            {
                                lbl.on_hover_text(format!("Manifest: {path}"));
                            }
                        }
                    });
                }
            });
            ui.add_space(10.0);
        }
    }
}
