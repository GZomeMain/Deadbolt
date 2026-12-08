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
                    theme::section_label(ui, "ACTIVE ENFORCEMENT · STRICTEST LOCK");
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
                "Active locks cannot be shortened or weakened until they expire or pass their unlock check.",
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
        }

        // Ready to Arm (saved inactive profiles)
        theme::panel_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    theme::section_header(
                        ui,
                        "SAVED BLOCK PROFILES",
                        "Start a saved profile right away or open Blocks to customize rules.",
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::secondary_button(ui, "Manage Blocks").clicked() {
                        self.active_view = NavView::Blocks;
                    }
                });
            });
            ui.add_space(10.0);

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
                for block in &inactive_blocks {
                    theme::accent_row(ui, TEXT_MUTED, BG_ROW, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(&block.name)
                                        .size(14.5)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.label(
                                    RichText::new(target_summary(&block.rule))
                                        .size(12.0)
                                        .color(TEXT_SECONDARY),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if theme::vermilion_button(ui, "Start Lock").clicked() {
                                        let mut armed = block.clone();
                                        armed.enabled = true;
                                        if matches!(
                                            armed.lock_type,
                                            LockType::Timer {
                                                remaining_monotonic_secs: 0
                                            }
                                        ) {
                                            armed.lock_type = LockType::Timer {
                                                remaining_monotonic_secs: 3600,
                                            };
                                        }
                                        self.ipc.send(IpcCommand::UpsertBlock(armed));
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

        ui.add_space(12.0);

        // Quick Lock card (single unified Quick Lock experience on Home)
        theme::panel_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            theme::section_header(
                ui,
                "QUICK LOCK",
                "Start an immediate focus timer without creating a full profile.",
            );
            ui.add_space(8.0);
            theme::hairline_divider(ui);
            ui.add_space(10.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Name:").size(13.0).color(TEXT_SECONDARY));
                theme::text_input(
                    ui,
                    egui::TextEdit::singleline(&mut self.quick_name).desired_width(180.0),
                );
            });
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Duration:").size(13.0).color(TEXT_SECONDARY));
                theme::segmented_track(ui, |ui| {
                    for (mins, label) in [(15u64, "15m"), (30, "30m"), (60, "1h"), (120, "2h")] {
                        let sel = self.quick_mins == mins;
                        if theme::segmented_option(ui, true, sel, label).clicked() {
                            self.quick_mins = mins;
                            self.quick_mins_input = mins.to_string();
                        }
                    }
                });

                ui.add_space(6.0);
                ui.label(RichText::new("Custom (min):").size(12.5).color(TEXT_SECONDARY));
                let resp = theme::text_input(
                    ui,
                    egui::TextEdit::singleline(&mut self.quick_mins_input)
                        .desired_width(54.0)
                        .hint_text("min"),
                );
                if resp.changed() {
                    self.quick_mins_input.retain(|c| c.is_ascii_digit());
                    if let Ok(parsed) = self.quick_mins_input.parse::<u64>() {
                        self.quick_mins = parsed.clamp(1, 1440);
                    }
                }
                if resp.lost_focus() {
                    if self.quick_mins_input.trim().is_empty() {
                        self.quick_mins = 15;
                    }
                    self.quick_mins_input = self.quick_mins.to_string();
                }
            });

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.quick_block_shorts, "Block YouTube Shorts");
                ui.checkbox(&mut self.quick_block_home, "Block YouTube Home Feed");
                ui.checkbox(&mut self.quick_block_taskmgr, "Block Task Manager + Regedit");
            });

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("How to Unlock:").size(13.0).color(TEXT_SECONDARY));
                theme::segmented_track(ui, |ui| {
                    for (idx, lbl) in [(0usize, "Random Text"), (1, "Cooldown"), (2, "Unbreakable")]
                    {
                        if theme::segmented_option(ui, true, self.quick_unlock_kind == idx, lbl)
                            .clicked()
                        {
                            self.quick_unlock_kind = idx;
                        }
                    }
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::vermilion_button(ui, "Start Quick Lock").clicked() {
                        self.arm_quick_lock();
                    }
                });
            });

            if self.quick_unlock_kind == 0 {
                ui.add_space(4.0);
                ui.add(
                    egui::Slider::new(&mut self.quick_random_chars, 20..=200)
                        .text("characters to type"),
                );
            } else if self.quick_unlock_kind == 1 {
                ui.add_space(4.0);
                ui.add(
                    egui::Slider::new(&mut self.quick_cooldown_secs, 15..=900)
                        .text("wait seconds"),
                );
            }
        });
    }

    fn render_home_right(&mut self, ui: &mut egui::Ui) {
        let heartbeats = self
            .service_status
            .as_ref()
            .map(|s| s.browser_heartbeats.clone())
            .unwrap_or_default();

        theme::panel_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                theme::section_label(ui, "BROWSER HEARTBEATS");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let verified_ct = heartbeats.iter().filter(|h| h.verified).count();
                    ui.label(
                        RichText::new(format!("{verified_ct} verified"))
                            .monospace()
                            .size(11.5)
                            .color(if verified_ct > 0 {
                                ACCENT_SAGE
                            } else {
                                TEXT_MUTED
                            }),
                    );
                });
            });
            ui.label(
                RichText::new("Allowed browsers report a live extension heartbeat here.")
                    .size(12.0)
                    .color(TEXT_SECONDARY),
            );
            ui.add_space(8.0);

            for browser in &self.installed_browsers {
                let matching: Vec<&BrowserHeartbeatStatus> = heartbeats
                    .iter()
                    .filter(|h| h.browser_exe.eq_ignore_ascii_case(&browser.exe))
                    .collect();
                let hb = matching.first().copied();
                let verified = matching.iter().any(|h| h.verified);

                ui.horizontal(|ui| {
                    let (dot_r, _) =
                        ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                    let dot_col = if verified {
                        ACCENT_SAGE
                    } else if hb.is_some() {
                        ACCENT_OCHRE
                    } else {
                        TEXT_MUTED
                    };
                    ui.painter().circle_filled(dot_r.center(), 3.5, dot_col);

                    ui.label(
                        RichText::new(&browser.display_name)
                            .size(13.0)
                            .color(TEXT_PRIMARY),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let meta = match hb {
                            Some(h) => format!(
                                "pid {} · {}",
                                h.root_pid,
                                h.last_pong_age_secs
                                    .map(|s| format!("{s}s"))
                                    .unwrap_or_else(|| "pending".into())
                            ),
                            None => "offline".into(),
                        };
                        ui.label(
                            RichText::new(meta)
                                .monospace()
                                .size(11.5)
                                .color(if verified {
                                    TEXT_SECONDARY
                                } else {
                                    TEXT_MUTED
                                }),
                        );
                    });
                });
                ui.add_space(3.0);
            }
        });

        ui.add_space(12.0);

        theme::panel_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            theme::section_header(
                ui,
                "SYSTEM INTEGRITY",
                "Service connection, anti-tamper clock, and signed rule state.",
            );
            ui.add_space(8.0);

            let (svc_val, svc_col) = if self.service_error.is_some() {
                ("Offline", ACCENT_CRIMSON)
            } else if self.service_status.is_some() {
                ("Connected", ACCENT_SAGE)
            } else {
                ("Connecting", ACCENT_OCHRE)
            };

            let (clk_val, clk_col) = if self
                .service_status
                .as_ref()
                .map(|s| s.wall_clock_tampered)
                .unwrap_or(false)
            {
                ("Tamper Guard Active", ACCENT_OCHRE)
            } else {
                ("Monotonic + SNTP OK", ACCENT_SAGE)
            };

            let (state_val, state_col) = if self
                .service_status
                .as_ref()
                .map(|s| s.fail_closed_tamper)
                .unwrap_or(false)
            {
                ("Fail-Closed Tamper", ACCENT_CRIMSON)
            } else {
                ("HMAC-SHA256 Verified", TEXT_PRIMARY)
            };

            let rules_ver = self
                .service_status
                .as_ref()
                .map(|s| format!("v{}", s.rules_version))
                .unwrap_or_else(|| "-".into());

            for (idx, (k, v, col)) in [
                ("Service", svc_val, svc_col),
                ("Clock", clk_val, clk_col),
                ("State Store", state_val, state_col),
                ("Rules Version", rules_ver.as_str(), TEXT_SECONDARY),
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
                        ui.label(RichText::new(v).monospace().size(12.0).color(col));
                    });
                });
                ui.add_space(4.0);
            }
        });
    }
}
