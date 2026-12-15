use chrono::{DateTime, Utc};
use eframe::egui::{self, RichText, Vec2};
use shared::protocol::BrowserHeartbeatStatus;
use shared::schema::{BlockProfile, LockType, UnlockMethod};

use crate::app::{
    format_hms, lock_accent_color, lock_type_badge, target_summary, unlock_method_badge,
    BlockEditorState, DeadboltApp, NavView,
};
use crate::ipc_client::IpcCommand;
use crate::theme::{
    self, ACCENT_CRIMSON, ACCENT_OCHRE, ACCENT_SAGE, ACCENT_VERMILION, BG_PANEL, BG_ROW,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};

impl DeadboltApp {
    pub(crate) fn render_home(&mut self, ui: &mut egui::Ui) {
        let now = Utc::now();
        let total_w = ui.available_width();

        if total_w >= 740.0 {
            let gutter = 16.0_f32;
            let left_w = ((total_w - gutter) * 0.63).max(340.0);
            let right_w = (total_w - gutter - left_w).max(240.0);

            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(left_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_width(left_w);
                        self.render_home_left(ui, now);
                    },
                );

                ui.add_space(gutter);

                ui.allocate_ui_with_layout(
                    Vec2::new(right_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_width(right_w);
                        self.render_home_right(ui);
                    },
                );
            });
        } else {
            self.render_home_left(ui, now);
            ui.add_space(12.0);
            self.render_home_right(ui);
        }
    }

    fn render_home_left(&mut self, ui: &mut egui::Ui, now: DateTime<Utc>) {
        let blocks = self.blocks().to_vec();
        let active_blocks: Vec<BlockProfile> = blocks
            .iter()
            .filter(|b| b.is_locked_at(now) || b.is_actively_blocking(now))
            .cloned()
            .collect();
        let inactive_blocks: Vec<BlockProfile> = blocks
            .iter()
            .filter(|b| !b.is_locked_at(now) && !b.is_actively_blocking(now))
            .cloned()
            .collect();

        if !active_blocks.is_empty() {
            let rem = self
                .service_status
                .as_ref()
                .map(|s| s.effective_rule.remaining_monotonic_secs)
                .unwrap_or(0);
            let has_unbreakable = active_blocks
                .iter()
                .any(|b| matches!(b.unlock_method, UnlockMethod::Unbreakable));
            let hero_accent = if has_unbreakable {
                ACCENT_CRIMSON
            } else {
                ACCENT_VERMILION
            };

            theme::panel_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    theme::section_label(ui, "PROTECTION ACTIVE");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        theme::status_tag(
                            ui,
                            if has_unbreakable {
                                "UNBREAKABLE"
                            } else {
                                "LOCKED"
                            },
                            hero_accent,
                        );
                    });
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(if rem > 0 {
                        format_hms(rem)
                    } else {
                        "ACTIVE".into()
                    })
                    .font(egui::FontId::monospace(36.0))
                    .strong()
                    .color(TEXT_PRIMARY),
                );
                ui.add_space(6.0);
                let hero_frac = active_blocks
                    .iter()
                    .filter_map(|b| match &b.lock_type {
                        LockType::Allowance {
                            daily_budget_secs,
                            used_today_secs,
                            ..
                        } => Some(
                            (*used_today_secs as f32 / (*daily_budget_secs).max(1) as f32)
                                .clamp(0.0, 1.0),
                        ),
                        LockType::Routine {
                            work_secs,
                            break_secs,
                            in_break,
                            phase_remaining_secs,
                            ..
                        } => {
                            let tot = if *in_break { *break_secs } else { *work_secs }.max(1);
                            Some(1.0 - (*phase_remaining_secs as f32 / tot as f32))
                        }
                        _ => None,
                    })
                    .next()
                    .unwrap_or(1.0);
                theme::progress_bar(ui, hero_frac, hero_accent, 5.0);
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!(
                        "{} active block{} enforcing rules",
                        active_blocks.len(),
                        if active_blocks.len() == 1 { "" } else { "s" }
                    ))
                    .size(12.5)
                    .color(TEXT_SECONDARY),
                );
            });

            ui.add_space(12.0);
            theme::section_header(
                ui,
                "ACTIVE LOCKS",
                "Active locks stay enforced until their timer ends or you complete the unlock check.",
            );
            ui.add_space(6.0);

            for block in &active_blocks {
                let accent = lock_accent_color(block, now);
                theme::accent_row(ui, accent, BG_PANEL, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(&block.name)
                                .size(15.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        let (lt_label, lt_col) = lock_type_badge(&block.lock_type, now);
                        theme::status_tag(ui, &lt_label, lt_col);
                        let (um_label, um_col) = unlock_method_badge(&block.unlock_method);
                        theme::status_tag(ui, &um_label, um_col);
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(target_summary(&block.rule))
                            .size(12.5)
                            .color(TEXT_SECONDARY),
                    );
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if !matches!(block.lock_type, LockType::Allowance { .. }) {
                            if theme::secondary_button(ui, "+15m Extend").clicked() {
                                self.ipc.send(IpcCommand::ExtendBlock {
                                    block_id: block.id.clone(),
                                    add_seconds: 15 * 60,
                                });
                            }
                            if theme::secondary_button(ui, "+1h Extend").clicked() {
                                self.ipc.send(IpcCommand::ExtendBlock {
                                    block_id: block.id.clone(),
                                    add_seconds: 3600,
                                });
                            }

                            let ext_entry = self
                                .active_extend_mins
                                .entry(block.id.clone())
                                .or_insert_with(|| "30".to_string());
                            let resp = theme::text_input(
                                ui,
                                egui::TextEdit::singleline(ext_entry)
                                    .desired_width(44.0)
                                    .hint_text("min"),
                            );
                            if resp.changed() {
                                ext_entry.retain(|c| c.is_ascii_digit());
                            }
                            let custom_mins = ext_entry.trim().parse::<u64>().ok().filter(|&m| m > 0);
                            if ui
                                .add_enabled(
                                    custom_mins.is_some(),
                                    egui::Button::new("+ Custom (m)"),
                                )
                                .on_hover_text("Extend active lock by custom minutes")
                                .clicked()
                            {
                                if let Some(m) = custom_mins {
                                    self.ipc.send(IpcCommand::ExtendBlock {
                                        block_id: block.id.clone(),
                                        add_seconds: m.min(10_080) * 60,
                                    });
                                }
                            }
                        }
                        if !matches!(block.unlock_method, UnlockMethod::Unbreakable)
                            && theme::danger_button(ui, "Unlock").clicked()
                        {
                            self.open_unlock_modal(block);
                        }
                    });
                });
                ui.add_space(8.0);
            }
        } else {
            theme::panel_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    theme::section_label(ui, "NO ACTIVE LOCKS");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        theme::status_tag(ui, "IDLE", TEXT_MUTED);
                    });
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Start a saved block below, or use Quick Lock on the right for an instant focus timer.")
                        .size(12.5)
                        .color(TEXT_SECONDARY),
                );
            });
            ui.add_space(12.0);
        }

        // Ready to Arm (saved inactive profiles)
        theme::panel_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    theme::section_header(
                        ui,
                        "YOUR BLOCKS",
                        "Start a saved block with one click, or open it in Blocks to edit rules.",
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::secondary_button(ui, "Manage Blocks").clicked() {
                        self.active_view = NavView::Blocks;
                    }
                });
            });
            ui.add_space(10.0);

            if inactive_blocks.len() > 3 {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Filter:").size(12.5).color(TEXT_SECONDARY));
                    theme::text_input(
                        ui,
                        egui::TextEdit::singleline(&mut self.profile_search)
                            .desired_width(200.0)
                            .hint_text("Search saved profiles..."),
                    );
                });
                ui.add_space(8.0);
            }

            let has_browser_profile = inactive_blocks.iter().any(|b| {
                b.rule.youtube.is_some()
                    || b.rule.websites.is_some()
                    || b.rule.block_pip
                    || !b.rule.allowed_browsers.is_empty()
            });
            if has_browser_profile && !self.has_verified_browser_heartbeat() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(
                            "Tip: No verified browser extension heartbeat yet — open your browser before arming strict browser/YouTube locks.",
                        )
                        .size(11.5)
                        .color(ACCENT_OCHRE),
                    );
                    if theme::secondary_small_button(ui, "Browsers", true).clicked() {
                        self.refresh_diagnostics();
                        self.active_view = NavView::Browsers;
                    }
                });
                ui.add_space(6.0);
            }

            if inactive_blocks.is_empty() && active_blocks.is_empty() {
                ui.label(
                    RichText::new(
                        "No saved profiles yet — start a Quick Lock below or create a profile in Blocks.",
                    )
                    .size(13.0)
                    .color(TEXT_SECONDARY),
                );
            } else if inactive_blocks.is_empty() {
                ui.label(
                    RichText::new("All saved profiles are currently locked above.")
                        .size(12.5)
                        .color(TEXT_SECONDARY),
                );
            } else {
                let q = self.profile_search.trim().to_ascii_lowercase();
                for block in &inactive_blocks {
                    if !q.is_empty()
                        && !block.name.to_ascii_lowercase().contains(&q)
                        && !block.id.to_ascii_lowercase().contains(&q)
                    {
                        continue;
                    }
                    theme::accent_row(ui, TEXT_MUTED, BG_ROW, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(&block.name)
                                            .size(14.5)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    );
                                    let dur_lbl = default_duration_label(&block.lock_type)
                                        .replace("Saved (", "")
                                        .replace(')', "");
                                    theme::status_tag(ui, &dur_lbl, TEXT_MUTED);
                                });
                                ui.label(
                                    RichText::new(target_summary(&block.rule))
                                        .size(12.0)
                                        .color(TEXT_SECONDARY),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if theme::vermilion_button(ui, "Start").clicked() {
                                        self.ipc.send(IpcCommand::StartBlock {
                                            block_id: block.id.clone(),
                                            duration_secs: None,
                                        });
                                    }
                                    if theme::secondary_button(ui, "Edit").clicked() {
                                        self.selected_block_id = Some(block.id.clone());
                                        self.editor = Some(BlockEditorState::from_profile(
                                            block.clone(),
                                            false,
                                            now,
                                        ));
                                        self.active_view = NavView::Blocks;
                                    }
                                },
                            );
                        });
                    });
                    ui.add_space(6.0);
                }
            }
        });
    }

    fn render_home_right(&mut self, ui: &mut egui::Ui) {
        let now = Utc::now();
        let ql_active = self
            .blocks()
            .iter()
            .any(|b| b.id == "quick-lock" && (b.is_locked_at(now) || b.is_actively_blocking(now)));

        // Quick Lock card (streamlined)
        theme::panel_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    theme::section_header(
                        ui,
                        "QUICK LOCK",
                        "Start a fast focus timer without creating a profile.",
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ql_active {
                        theme::status_tag(ui, "RUNNING", ACCENT_VERMILION);
                    }
                });
            });
            ui.add_space(8.0);
            theme::hairline_divider(ui);
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Duration:").size(12.5).color(TEXT_SECONDARY));
                theme::segmented_track(ui, |ui| {
                    for (mins, label) in [(15u64, "15m"), (30, "30m"), (60, "1h"), (120, "2h")] {
                        let sel = self.quick_mins == mins;
                        if theme::segmented_option(ui, true, sel, label).clicked() {
                            self.quick_mins = mins;
                            self.quick_mins_input = mins.to_string();
                        }
                    }
                });
                let resp = theme::text_input(
                    ui,
                    egui::TextEdit::singleline(&mut self.quick_mins_input)
                        .desired_width(46.0)
                        .hint_text("min"),
                );
                if resp.changed() {
                    self.quick_mins_input.retain(|c| c.is_ascii_digit());
                    if let Ok(parsed) = self.quick_mins_input.parse::<u64>() {
                        self.quick_mins = parsed.clamp(1, 5_256_000);
                    }
                }
                if resp.lost_focus() {
                    if self.quick_mins_input.trim().is_empty() {
                        self.quick_mins = 15;
                    }
                    self.quick_mins_input = self.quick_mins.to_string();
                }
                ui.label(RichText::new("min (up to 10y)").size(11.5).color(TEXT_MUTED));
            });

            ui.add_space(8.0);
            ui.checkbox(&mut self.quick_block_shorts, "Block YouTube Shorts");
            ui.checkbox(&mut self.quick_block_home, "Block YouTube Home Feed");
            ui.checkbox(&mut self.quick_block_taskmgr, "Block Task Manager & Regedit");

            ui.add_space(8.0);
            ui.label(
                RichText::new("Block Websites (optional)")
                    .size(12.5)
                    .color(TEXT_SECONDARY),
            );
            theme::text_input(
                ui,
                egui::TextEdit::singleline(&mut self.quick_blocked_sites)
                    .desired_width(f32::INFINITY)
                    .hint_text("e.g. reddit.com, x.com, twitch.tv"),
            );

            ui.add_space(8.0);
            ui.label(RichText::new("Unlock Method").size(12.5).color(TEXT_SECONDARY));
            theme::segmented_track(ui, |ui| {
                for (idx, lbl) in [(0usize, "Random Text"), (1, "Cooldown"), (2, "Unbreakable")] {
                    if theme::segmented_option(ui, true, self.quick_unlock_kind == idx, lbl)
                        .clicked()
                    {
                        self.quick_unlock_kind = idx;
                    }
                }
            });

            if self.quick_unlock_kind == 0 {
                ui.add_space(4.0);
                ui.add(
                    egui::Slider::new(&mut self.quick_random_chars, 20..=200)
                        .text("characters"),
                );
            } else if self.quick_unlock_kind == 1 {
                ui.add_space(4.0);
                ui.add(
                    egui::Slider::new(&mut self.quick_cooldown_secs, 15..=900)
                        .text("wait secs"),
                );
            }

            ui.add_space(10.0);
            let ql_btn = if ql_active {
                "Extend Quick Lock"
            } else {
                "Start Quick Lock"
            };
            if theme::vermilion_button(ui, ql_btn).clicked() {
                self.arm_quick_lock();
            }
        });

        ui.add_space(12.0);

        let heartbeats: Vec<&BrowserHeartbeatStatus> = self
            .service_status
            .as_ref()
            .map(|s| s.browser_heartbeats.iter().collect())
            .unwrap_or_default();
        let verified_ct = heartbeats.iter().filter(|h| h.verified).count();

        theme::panel_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                theme::section_label(ui, "PROTECTION STATUS");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::secondary_small_button(ui, "Browsers", true).clicked() {
                        self.refresh_diagnostics();
                        self.active_view = NavView::Browsers;
                    }
                });
            });
            ui.add_space(8.0);

            let (svc_val, svc_col) = if self.service_error.is_some() {
                ("Not Running", ACCENT_CRIMSON)
            } else if self.service_status.is_some() {
                ("Running", ACCENT_SAGE)
            } else {
                ("Connecting...", ACCENT_OCHRE)
            };

            let (clk_val, clk_col) = if self
                .service_status
                .as_ref()
                .map(|s| s.wall_clock_tampered)
                .unwrap_or(false)
            {
                ("Time Jump Blocked", ACCENT_OCHRE)
            } else {
                ("Protected", ACCENT_SAGE)
            };

            let (ext_val, ext_col) = if verified_ct > 0 {
                (
                    format!(
                        "{verified_ct} Browser{} Connected",
                        if verified_ct == 1 { "" } else { "s" }
                    ),
                    ACCENT_SAGE,
                )
            } else {
                ("No Browser Connected".to_string(), TEXT_MUTED)
            };

            for (idx, (k, v, col)) in [
                ("Background Service", svc_val, svc_col),
                ("Clock Protection", clk_val, clk_col),
                ("Browser Extension", ext_val.as_str(), ext_col),
            ]
            .into_iter()
            .enumerate()
            {
                if idx > 0 {
                    theme::hairline_divider(ui);
                    ui.add_space(4.0);
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(k).size(12.5).color(TEXT_SECONDARY));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(v).size(12.5).strong().color(col));
                    });
                });
                ui.add_space(4.0);
            }
        });
    }
}

fn default_duration_label(lt: &LockType) -> String {
    match lt {
        LockType::Timer {
            remaining_monotonic_secs,
        } => {
            let secs = if *remaining_monotonic_secs == 0 {
                1800
            } else {
                *remaining_monotonic_secs
            };
            if secs >= 3600 && secs % 3600 == 0 {
                format!("Saved ({}h)", secs / 3600)
            } else {
                format!("Saved ({}m)", (secs / 60).max(1))
            }
        }
        LockType::Schedule { .. } => "Saved (24h)".to_string(),
        LockType::Routine {
            work_secs,
            phase_remaining_secs,
            ..
        } => {
            let secs = if *phase_remaining_secs > 0 {
                *phase_remaining_secs
            } else if *work_secs > 0 {
                *work_secs
            } else {
                1500
            };
            format!("Saved ({}m)", (secs / 60).max(1))
        }
        LockType::Allowance { .. } => "Daily Cap".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_default_duration_labels_cleanly() {
        assert_eq!(
            default_duration_label(&LockType::Timer {
                remaining_monotonic_secs: 0
            }),
            "Saved (30m)"
        );
        assert_eq!(
            default_duration_label(&LockType::Timer {
                remaining_monotonic_secs: 7200
            }),
            "Saved (2h)"
        );
        assert_eq!(
            default_duration_label(&LockType::Routine {
                work_secs: 1500,
                break_secs: 300,
                remaining_cycles: 4,
                in_break: false,
                phase_remaining_secs: 0,
            }),
            "Saved (25m)"
        );
    }
}
