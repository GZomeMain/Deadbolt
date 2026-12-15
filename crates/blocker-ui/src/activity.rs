use blocker_svc::enforcer::{evaluate_enforcement, EnforcementAction};
use blocker_svc::win_os::{WinProcessEnumerator, WinWindowEnumerator};
use chrono::{DateTime, Local, Utc};
use eframe::egui::{self, RichText, Vec2};
use shared::os::{ProcessEnumerator, WindowEnumerator};
use shared::protocol::ActivityLogEntry;
use shared::schema::{BlockProfile, EffectiveRule};

use crate::app::DeadboltApp;
use crate::diagnostics::SvcHealthState;
use crate::ipc_client::IpcCommand;
use crate::theme::{
    self, ACCENT_CRIMSON, ACCENT_OCHRE, ACCENT_SAGE, ACCENT_VERMILION, BG_ROW, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityFilter {
    All,
    Kills,
    Windows,
}

#[derive(Debug, Clone)]
pub enum DryRunRow {
    Terminate {
        pid: u32,
        exe: String,
        path: String,
        reason: String,
    },
    CloseWindow {
        hwnd: isize,
        pid: u32,
        title: String,
        reason: String,
    },
}

pub fn run_local_dry_run(profile: &BlockProfile) -> Result<(usize, usize, Vec<DryRunRow>), String> {
    let eff = EffectiveRule::from_single_rule(
        &profile.rule,
        profile.display_remaining_secs(Utc::now()).max(60),
    );
    let procs = WinProcessEnumerator::new()
        .enumerate_processes()
        .map_err(|e| format!("Failed enumerating processes: {e}"))?;
    let wins = WinWindowEnumerator
        .enumerate_windows()
        .map_err(|e| format!("Failed enumerating windows: {e}"))?;
    let actions = evaluate_enforcement(&eff, &procs, &wins, std::process::id());
    let rows = actions
        .into_iter()
        .map(|a| match a {
            EnforcementAction::TerminateProcess {
                pid,
                exe,
                full_path,
                reason,
            } => DryRunRow::Terminate {
                pid,
                exe,
                path: full_path,
                reason,
            },
            EnforcementAction::CloseWindow {
                hwnd,
                pid,
                title,
                reason,
            } => DryRunRow::CloseWindow {
                hwnd,
                pid,
                title,
                reason,
            },
        })
        .collect();
    Ok((procs.len(), wins.len(), rows))
}

fn friendly_app_name(exe: &str) -> String {
    let lower = exe.trim().to_ascii_lowercase();
    match lower.as_str() {
        "zen.exe" => "Zen Browser".to_string(),
        "chrome.exe" => "Google Chrome".to_string(),
        "msedge.exe" => "Microsoft Edge".to_string(),
        "brave.exe" => "Brave Browser".to_string(),
        "firefox.exe" => "Firefox".to_string(),
        "vivaldi.exe" => "Vivaldi".to_string(),
        "opera.exe" => "Opera".to_string(),
        "thorium.exe" => "Thorium".to_string(),
        "chromium.exe" => "Chromium".to_string(),
        "waterfox.exe" => "Waterfox".to_string(),
        "librewolf.exe" => "LibreWolf".to_string(),
        "floorp.exe" => "Floorp".to_string(),
        "taskmgr.exe" => "Task Manager".to_string(),
        "regedit.exe" => "Registry Editor".to_string(),
        "discord.exe" => "Discord".to_string(),
        "steam.exe" => "Steam".to_string(),
        "spotify.exe" => "Spotify".to_string(),
        "unknown" | "" => "Unknown App".to_string(),
        _ => {
            let stem = exe.trim().strip_suffix(".exe").or_else(|| exe.trim().strip_suffix(".EXE")).unwrap_or(exe.trim());
            let mut chars = stem.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => "Unknown App".to_string(),
            }
        }
    }
}

fn friendly_reason(reason: &str) -> String {
    let lower = reason.trim().to_ascii_lowercase();
    if lower.contains("matched blocked_exes") {
        "Blocked app rule".to_string()
    } else if lower.contains("picture-in-picture") {
        "Picture-in-Picture video window blocked".to_string()
    } else if lower.contains("heartbeat") || lower.contains("pong") {
        "Browser extension stopped responding".to_string()
    } else if lower.contains("not in allowed_browsers") {
        "Browser is not in your allowed browsers list".to_string()
    } else if lower.contains("bypass cli flag") {
        "Blocked private/incognito or bypass launch flag".to_string()
    } else if let Some(idx) = reason.find("window title matched '") {
        let rest = &reason[idx + "window title matched '".len()..];
        let kw = rest.trim_end_matches('\'');
        format!("Window matched blocked keyword \"{kw}\"")
    } else if lower.contains("brave companion") {
        "Blocked Tor/VPN companion browser".to_string()
    } else {
        reason.to_string()
    }
}

fn friendly_timestamp(raw: &str) -> String {
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw.trim()) {
        dt.with_timezone(&Local).format("%b %d, %H:%M:%S").to_string()
    } else {
        raw.to_string()
    }
}

fn svc_state_label(state: SvcHealthState) -> (&'static str, egui::Color32) {
    match state {
        SvcHealthState::Running => ("RUNNING", ACCENT_SAGE),
        SvcHealthState::Stopped => ("STOPPED", ACCENT_CRIMSON),
        SvcHealthState::StopPending => ("STOPPING", ACCENT_OCHRE),
        SvcHealthState::NotInstalledOrDenied => ("NOT INSTALLED", TEXT_MUTED),
    }
}

impl DeadboltApp {
    pub(crate) fn trigger_dry_run(&mut self, profile: &BlockProfile) {
        self.dry_run_profile_name = Some(profile.name.clone());
        match run_local_dry_run(profile) {
            Ok((proc_ct, win_ct, rows)) => {
                self.dry_run_scan_meta = Some((proc_ct, win_ct));
                self.dry_run_results = Some(Ok(rows));
            }
            Err(err) => {
                self.dry_run_scan_meta = None;
                self.dry_run_results = Some(Err(err));
            }
        }
    }

    pub(crate) fn render_activity_view(&mut self, ui: &mut egui::Ui) {
        if self.activity_last_fetch.elapsed() >= std::time::Duration::from_secs(5) {
            self.activity_last_fetch = std::time::Instant::now();
            self.ipc.send(IpcCommand::FetchActivityLog(150));
        }

        theme::section_header(
            ui,
            "ACTIVITY",
            "See what Deadbolt has blocked recently and check whether your protection is running.",
        );
        ui.add_space(10.0);

        let total_entries = self.activity_log.len();
        let kill_count = self
            .activity_log
            .iter()
            .filter(|e| e.action.eq_ignore_ascii_case("KILL"))
            .count();
        let win_count = self
            .activity_log
            .iter()
            .filter(|e| e.action.eq_ignore_ascii_case("CLOSE_WINDOW"))
            .count();

        let (svc_lbl, svc_col) = svc_state_label(self.diagnostics.svc_state);
        let (wd_lbl, wd_col) = svc_state_label(self.diagnostics.watchdog_state);

        ui.columns(4, |cols| {
            render_metric_card(&mut cols[0], "TOTAL BLOCKED", &total_entries.to_string(), TEXT_PRIMARY);
            render_metric_card(&mut cols[1], "APPS CLOSED", &kill_count.to_string(), ACCENT_VERMILION);
            render_metric_card(&mut cols[2], "WINDOWS CLOSED", &win_count.to_string(), ACCENT_OCHRE);
            theme::panel_frame().show(&mut cols[3], |ui| {
                ui.set_min_width(ui.available_width());
                theme::section_label(ui, "PROTECTION");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Service:").size(12.0).color(TEXT_SECONDARY));
                    theme::status_tag(ui, svc_lbl, svc_col);
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Guard:").size(12.0).color(TEXT_SECONDARY));
                    theme::status_tag(ui, wd_lbl, wd_col);
                });
            });
        });

        ui.add_space(12.0);

        // Recent Blocked Activity (Primary section)
        theme::panel_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    theme::section_header(
                        ui,
                        "RECENT BLOCKED ACTIVITY",
                        "Apps and windows closed while a lock was active.",
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::secondary_button(ui, "Refresh").clicked() {
                        self.activity_last_fetch = std::time::Instant::now();
                        self.ipc.send(IpcCommand::FetchActivityLog(150));
                        self.refresh_diagnostics();
                    }
                });
            });

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Filter:").size(12.5).color(TEXT_SECONDARY));
                theme::text_input(
                    ui,
                    egui::TextEdit::singleline(&mut self.activity_search)
                        .desired_width(220.0)
                        .hint_text("Search app, title, or reason..."),
                );
                theme::segmented_track(ui, |ui| {
                    for (f, lbl) in [
                        (ActivityFilter::All, "All"),
                        (ActivityFilter::Kills, "Apps"),
                        (ActivityFilter::Windows, "Tabs & Windows"),
                    ] {
                        if theme::segmented_option(ui, true, self.activity_filter == f, lbl)
                            .clicked()
                        {
                            self.activity_filter = f;
                        }
                    }
                });
            });

            ui.add_space(8.0);
            if let Some(err) = &self.activity_error {
                ui.label(
                    RichText::new(format!("Could not load recent activity: {err}"))
                        .size(12.5)
                        .color(ACCENT_OCHRE),
                );
            } else {
                let q = self.activity_search.trim().to_ascii_lowercase();
                let filtered: Vec<&ActivityLogEntry> = self
                    .activity_log
                    .iter()
                    .filter(|e| match self.activity_filter {
                        ActivityFilter::All => true,
                        ActivityFilter::Kills => e.action.eq_ignore_ascii_case("KILL"),
                        ActivityFilter::Windows => e.action.eq_ignore_ascii_case("CLOSE_WINDOW"),
                    })
                    .filter(|e| {
                        if q.is_empty() {
                            return true;
                        }
                        friendly_app_name(&e.exe).to_ascii_lowercase().contains(&q)
                            || e.exe.to_ascii_lowercase().contains(&q)
                            || friendly_reason(&e.reason).to_ascii_lowercase().contains(&q)
                            || e.reason.to_ascii_lowercase().contains(&q)
                            || e.title
                                .as_deref()
                                .map(|t| t.to_ascii_lowercase().contains(&q))
                                .unwrap_or(false)
                    })
                    .collect();

                if filtered.is_empty() {
                    theme::row_frame().show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(
                            RichText::new(if self.activity_log.is_empty() {
                                "Nothing blocked yet — apps or browser tabs stopped by Deadbolt will appear here."
                            } else {
                                "No activity entries match your search."
                            })
                            .size(12.5)
                            .color(TEXT_MUTED),
                        );
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("activity_log_scroll")
                        .max_height(320.0)
                        .show(ui, |ui| {
                            for entry in filtered {
                                let (badge, col) = if entry.action.eq_ignore_ascii_case("KILL") {
                                    ("APP BLOCKED", ACCENT_CRIMSON)
                                } else {
                                    ("TAB / WINDOW CLOSED", ACCENT_OCHRE)
                                };
                                let app_name = friendly_app_name(&entry.exe);
                                let headline = match entry.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                                    Some(tab_title) => format!("{tab_title}  ({app_name})"),
                                    None => app_name.clone(),
                                };
                                let reason_text = friendly_reason(&entry.reason);
                                let time_text = friendly_timestamp(&entry.timestamp);

                                theme::accent_row(ui, col, BG_ROW, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        theme::status_tag(ui, badge, col);
                                        ui.label(
                                            RichText::new(&headline)
                                                .strong()
                                                .color(TEXT_PRIMARY),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(&time_text)
                                                        .size(11.5)
                                                        .color(TEXT_MUTED),
                                                );
                                            },
                                        );
                                    });
                                    ui.label(
                                        RichText::new(&reason_text)
                                            .size(12.5)
                                            .color(TEXT_SECONDARY),
                                    );
                                });
                                ui.add_space(5.0);
                            }
                        });
                }
            }
        });

        ui.add_space(12.0);

        // Collapsible Rule Simulator (auto-expanded when results exist, e.g. from Test Rules)
        theme::panel_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let default_open = self.dry_run_results.is_some();
            egui::CollapsingHeader::new(
                RichText::new("Test Rules (Preview What Would Be Blocked)")
                    .size(13.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            )
            .default_open(default_open)
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Check which currently open apps or windows a profile would stop, without closing anything.")
                        .size(12.0)
                        .color(TEXT_SECONDARY),
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Profile:").size(12.5).color(TEXT_SECONDARY));
                    let blocks = self.blocks().to_vec();
                    if self.dry_run_target_id.is_empty() {
                        if self.editor.is_some() {
                            self.dry_run_target_id = "__editor__".to_string();
                        } else if let Some(first) = blocks.first() {
                            self.dry_run_target_id = first.id.clone();
                        }
                    }
                    let selected_label = if self.dry_run_target_id == "__editor__" {
                        self.editor
                            .as_ref()
                            .map(|e| format!("Unsaved Draft: {}", e.profile.name))
                            .unwrap_or_else(|| "Select profile".into())
                    } else {
                        blocks
                            .iter()
                            .find(|b| b.id == self.dry_run_target_id)
                            .map(|b| b.name.clone())
                            .unwrap_or_else(|| "Select profile".into())
                    };

                    egui::ComboBox::from_id_salt("dry_run_profile_combo")
                        .width(240.0)
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            if let Some(ed) = &self.editor {
                                ui.selectable_value(
                                    &mut self.dry_run_target_id,
                                    "__editor__".to_string(),
                                    format!("Unsaved Draft: {}", ed.profile.name),
                                );
                            }
                            for b in &blocks {
                                ui.selectable_value(
                                    &mut self.dry_run_target_id,
                                    b.id.clone(),
                                    &b.name,
                                );
                            }
                        });

                    if theme::vermilion_button(ui, "Run Test").clicked() {
                        let target = if self.dry_run_target_id == "__editor__" {
                            self.editor.as_ref().map(|e| e.profile.clone())
                        } else {
                            self.find_existing_block(&self.dry_run_target_id)
                                .cloned()
                                .or_else(|| self.blocks().first().cloned())
                        };
                        if let Some(p) = target {
                            self.trigger_dry_run(&p);
                        } else {
                            self.toast = Some(("Select or create a profile to test.".into(), true));
                        }
                    }
                });

                if let Some(res) = &self.dry_run_results {
                    ui.add_space(8.0);
                    match res {
                        Ok(rows) => {
                            let name = self.dry_run_profile_name.as_deref().unwrap_or("Profile");
                            if rows.is_empty() {
                                theme::row_frame().show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.label(
                                        RichText::new(format!(
                                            "'{name}': No currently open apps or windows would be blocked."
                                        ))
                                        .size(12.5)
                                        .color(ACCENT_SAGE),
                                    );
                                });
                            } else {
                                ui.label(
                                    RichText::new(format!(
                                        "'{name}' would block {} currently open item(s):",
                                        rows.len()
                                    ))
                                    .size(12.5)
                                    .strong()
                                    .color(ACCENT_OCHRE),
                                );
                                ui.add_space(4.0);
                                egui::ScrollArea::vertical()
                                    .id_salt("dry_run_rows_scroll")
                                    .max_height(150.0)
                                    .show(ui, |ui| {
                                        for row in rows {
                                            theme::row_frame().show(ui, |ui| {
                                                ui.set_min_width(ui.available_width());
                                                match row {
                                                    DryRunRow::Terminate {
                                                        exe,
                                                        reason,
                                                        ..
                                                    } => {
                                                        ui.horizontal_wrapped(|ui| {
                                                            theme::status_tag(
                                                                ui,
                                                                "WOULD CLOSE APP",
                                                                ACCENT_CRIMSON,
                                                            );
                                                            ui.label(
                                                                RichText::new(exe)
                                                                    .strong()
                                                                    .color(TEXT_PRIMARY),
                                                            );
                                                            ui.label(
                                                                RichText::new(reason)
                                                                    .size(12.0)
                                                                    .color(TEXT_SECONDARY),
                                                            );
                                                        });
                                                    }
                                                    DryRunRow::CloseWindow {
                                                        title,
                                                        reason,
                                                        ..
                                                    } => {
                                                        ui.horizontal_wrapped(|ui| {
                                                            theme::status_tag(
                                                                ui,
                                                                "WOULD CLOSE WINDOW",
                                                                ACCENT_OCHRE,
                                                            );
                                                            ui.label(
                                                                RichText::new(format!("\"{title}\""))
                                                                    .strong()
                                                                    .color(TEXT_PRIMARY),
                                                            );
                                                            ui.label(
                                                                RichText::new(reason)
                                                                    .size(12.0)
                                                                    .color(TEXT_SECONDARY),
                                                            );
                                                        });
                                                    }
                                                }
                                            });
                                            ui.add_space(4.0);
                                        }
                                    });
                            }
                        }
                        Err(err) => {
                            ui.label(RichText::new(err).color(ACCENT_CRIMSON));
                        }
                    }
                }
            });
        });
    }
}

fn render_metric_card(ui: &mut egui::Ui, label: &str, value: &str, val_color: egui::Color32) {
    theme::panel_frame().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        theme::section_label(ui, label);
        ui.add_space(4.0);
        ui.label(
            RichText::new(value)
                .font(egui::FontId::monospace(24.0))
                .strong()
                .color(val_color),
        );
        ui.allocate_space(Vec2::new(0.0, 2.0));
    });
}
