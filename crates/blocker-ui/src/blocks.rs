use chrono::{DateTime, Local, Utc, Weekday};
use eframe::egui::{self, Color32, RichText, Rounding, Stroke, Vec2};
use shared::schema::{
    normalize_domain, AllowedBrowser, BlockMode, BlockProfile, BlockRule, ExemptRenderer, LockType,
    ScheduleWindow, UnlockMethod, WebsiteRule,
};

use crate::app::{
    default_yt_rule, format_hms, lock_accent_color, lock_type_badge, starter_template_allowance,
    starter_template_no_shorts, starter_template_study, BlockEditorState, DeadboltApp,
    EditorSubTab, NavView,
};
use crate::guards::{validate_hhmm, UiImmutabilityGuards};
use crate::ipc_client::IpcCommand;
use crate::presets::{
    export_profile_to_file, import_profile_from_file, merge_domains, merge_exes,
    pick_open_json_path, pick_save_json_path, APP_CATEGORY_PACKS, WEBSITE_CATEGORY_PACKS,
};
use crate::shortcuts::discover_apps;
use crate::theme::{
    self, ACCENT_CRIMSON, ACCENT_OCHRE, ACCENT_SAGE, ACCENT_VERMILION, BG_HOVER, BG_ROW,
    BORDER_ROW, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};

pub fn slugify_block_id(name: &str, existing_ids: &[String]) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            slug.push(lower);
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        slug = "block".to_string();
    }
    if !existing_ids.iter().any(|id| id == &slug) {
        return slug;
    }
    for n in 2..=9999 {
        let candidate = format!("{slug}-{n}");
        if !existing_ids.iter().any(|id| id == &candidate) {
            return candidate;
        }
    }
    format!("{slug}-{}", Utc::now().timestamp() % 100_000)
}

impl DeadboltApp {
    pub(crate) fn render_blocks_view(&mut self, ui: &mut egui::Ui) {
        let now = Utc::now();
        let existing_ids: Vec<String> = self.blocks().iter().map(|b| b.id.clone()).collect();

        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                theme::section_header(
                    ui,
                    "BLOCK PROFILES",
                    "Build reusable app and YouTube rules. Save drafts or start a lock when ready.",
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::vermilion_button(ui, "+ New Block").clicked() {
                    let name = "Custom Focus Block".to_string();
                    let fresh = BlockProfile {
                        id: slugify_block_id(&name, &existing_ids),
                        name,
                        enabled: false,
                        rule: BlockRule::default(),
                        lock_type: LockType::Timer {
                            remaining_monotonic_secs: 3600,
                        },
                        unlock_method: UnlockMethod::RandomText { char_count: 30 },
                    };
                    self.selected_block_id = Some(fresh.id.clone());
                    self.editor = Some(BlockEditorState::from_profile(fresh, true, now));
                }
                ui.menu_button("Templates / Import ▾", |ui| {
                    if ui.button("Hard No-Shorts (YouTube)").clicked() {
                        let mut tpl = starter_template_no_shorts();
                        tpl.id = slugify_block_id(&tpl.name, &existing_ids);
                        tpl.enabled = false;
                        self.selected_block_id = Some(tpl.id.clone());
                        self.editor = Some(BlockEditorState::from_profile(tpl, true, now));
                        ui.close_menu();
                    }
                    if ui.button("Deep Study (Apps + Sites)").clicked() {
                        let mut tpl = starter_template_study(&self.installed_browsers);
                        tpl.id = slugify_block_id(&tpl.name, &existing_ids);
                        tpl.enabled = false;
                        self.selected_block_id = Some(tpl.id.clone());
                        self.editor = Some(BlockEditorState::from_profile(tpl, true, now));
                        ui.close_menu();
                    }
                    if ui.button("Daily YouTube Cap (30m)").clicked() {
                        let mut tpl = starter_template_allowance();
                        tpl.id = slugify_block_id(&tpl.name, &existing_ids);
                        tpl.enabled = false;
                        self.selected_block_id = Some(tpl.id.clone());
                        self.editor = Some(BlockEditorState::from_profile(tpl, true, now));
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Import from JSON...").clicked() {
                        ui.close_menu();
                        if let Some(path) = pick_open_json_path() {
                            match import_profile_from_file(&path) {
                                Ok(mut imported) => {
                                    imported.id = slugify_block_id(&imported.name, &existing_ids);
                                    imported.enabled = false;
                                    self.selected_block_id = Some(imported.id.clone());
                                    self.editor =
                                        Some(BlockEditorState::from_profile(imported, true, now));
                                    self.toast = Some((
                                        "Imported profile draft — review and click Save or Start Lock.".into(),
                                        false,
                                    ));
                                }
                                Err(e) => {
                                    self.toast = Some((e, true));
                                }
                            }
                        }
                    }
                });
            });
        });

        ui.add_space(12.0);

        let total_w = ui.available_width();
        if total_w >= 740.0 {
            let gutter = 16.0_f32;
            let master_w = ((total_w - gutter) * 0.30).clamp(220.0, 310.0);
            let detail_w = (total_w - gutter - master_w).max(360.0);

            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(master_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_width(master_w);
                        self.render_profiles_master_list(ui, now);
                    },
                );

                ui.add_space(gutter);

                ui.allocate_ui_with_layout(
                    Vec2::new(detail_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_width(detail_w);
                        self.render_blocks_detail_pane(ui, now);
                    },
                );
            });
        } else {
            self.render_profiles_master_list(ui, now);
            ui.add_space(12.0);
            self.render_blocks_detail_pane(ui, now);
        }
    }

    fn render_profiles_master_list(&mut self, ui: &mut egui::Ui, now: DateTime<Utc>) {
        theme::panel_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            theme::section_header(
                ui,
                "PROFILES",
                "Select a profile to edit its rules or lock state.",
            );
            ui.add_space(8.0);

            let blocks = self.blocks().to_vec();
            if blocks.is_empty() {
                ui.label(
                    RichText::new("No saved profiles yet.")
                        .size(12.5)
                        .color(TEXT_SECONDARY),
                );
            } else {
                for block in &blocks {
                    let selected = self
                        .editor
                        .as_ref()
                        .map(|e| e.profile.id == block.id)
                        .unwrap_or_else(|| self.selected_block_id.as_deref() == Some(&block.id));
                    let accent = lock_accent_color(block, now);
                    let is_locked = block.is_locked_at(now);
                    let border_col = if selected {
                        ACCENT_VERMILION
                    } else {
                        BORDER_ROW
                    };

                    let resp = egui::Frame::none()
                        .fill(BG_ROW)
                        .stroke(Stroke::new(1.0_f32, border_col))
                        .rounding(theme::CONTROL_ROUNDING)
                        .inner_margin(egui::Margin::same(10.0))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.add_space(6.0);
                                ui.vertical(|ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new(&block.name)
                                                .size(13.5)
                                                .strong()
                                                .color(TEXT_PRIMARY),
                                        );
                                        if is_locked {
                                            theme::status_tag(ui, "ACTIVE", ACCENT_VERMILION);
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if is_locked {
                                                    if !matches!(
                                                        block.unlock_method,
                                                        UnlockMethod::Unbreakable
                                                    ) && theme::secondary_small_button(
                                                        ui, "Unlock", true,
                                                    )
                                                    .clicked()
                                                    {
                                                        self.open_unlock_modal(block);
                                                    }
                                                } else if theme::secondary_small_button(
                                                    ui, "Start", true,
                                                )
                                                .clicked()
                                                {
                                                    self.ipc.send(IpcCommand::StartBlock {
                                                        block_id: block.id.clone(),
                                                        duration_secs: None,
                                                    });
                                                }
                                            },
                                        );
                                    });
                                    let (lt_txt, lt_col) = lock_type_badge(&block.lock_type, now);
                                    ui.label(
                                        RichText::new(lt_txt)
                                            .size(11.5)
                                            .color(if is_locked { lt_col } else { TEXT_MUTED }),
                                    );
                                });
                            });
                        });

                    let r = resp.response.interact(egui::Sense::click());
                    let bar_rect = egui::Rect::from_min_max(
                        egui::pos2(r.rect.left() + 3.0, r.rect.top() + 6.0),
                        egui::pos2(r.rect.left() + 6.0, r.rect.bottom() - 6.0),
                    );
                    ui.painter().rect_filled(bar_rect, Rounding::ZERO, accent);
                    if r.hovered() && !selected {
                        ui.painter().rect_filled(
                            r.rect,
                            theme::CONTROL_ROUNDING,
                            BG_HOVER.gamma_multiply(0.30),
                        );
                    }
                    if r.clicked() {
                        self.selected_block_id = Some(block.id.clone());
                        self.editor = Some(BlockEditorState::from_profile(block.clone(), false, now));
                    }
                    ui.add_space(5.0);
                }
            }
        });
    }

    fn render_blocks_detail_pane(&mut self, ui: &mut egui::Ui, now: DateTime<Utc>) {
        if self.editor.is_some() {
            self.render_block_editor(ui, now);
        } else {
            theme::panel_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("Select a block profile on the left or click '+ New Block'.")
                        .color(TEXT_SECONDARY),
                );
            });
        }
    }

    fn render_block_editor(&mut self, ui: &mut egui::Ui, now: DateTime<Utc>) {
        let Some(ed_id) = self.editor.as_ref().map(|e| e.profile.id.clone()) else {
            return;
        };
        let existing = self.find_existing_block(&ed_id).cloned();
        let locked = existing
            .as_ref()
            .map(|b| b.is_locked_at(now))
            .unwrap_or(false);
        let existing_ids: Vec<String> = self.blocks().iter().map(|b| b.id.clone()).collect();

        let unsaved = self
            .editor
            .as_ref()
            .map(|e| e.has_unsaved_changes())
            .unwrap_or(false);
        let mut dry_run_profile: Option<BlockProfile> = None;
        let mut duplicate_profile: Option<BlockProfile> = None;
        let mut export_profile: Option<BlockProfile> = None;

        theme::panel_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let title = if locked {
                    "Locked Profile (Stricter Changes Only)"
                } else if self.editor.as_ref().map(|e| e.is_new).unwrap_or(false) {
                    "New Block Profile"
                } else {
                    "Edit Block Profile"
                };
                ui.label(
                    RichText::new(title)
                        .size(16.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                if locked {
                    theme::status_tag(ui, "IMMUTABLE LOCK", ACCENT_CRIMSON);
                } else {
                    theme::status_tag(ui, "UNLOCKED", TEXT_SECONDARY);
                }
                if unsaved {
                    theme::status_tag(ui, "UNSAVED", ACCENT_OCHRE);
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(ex) = &existing {
                        if locked && !matches!(ex.unlock_method, UnlockMethod::Unbreakable) {
                            if theme::danger_button(ui, "Unlock").clicked() {
                                self.open_unlock_modal(ex);
                            }
                        }
                    }

                    if locked {
                        if theme::vermilion_button(ui, "Apply Hardening").clicked() {
                            self.save_editor(true);
                        }
                    } else {
                        if theme::vermilion_button(ui, "Start Lock").clicked() {
                            self.save_editor(true);
                        }
                        if theme::secondary_button(ui, "Save").clicked() {
                            self.save_editor(false);
                        }
                    }

                    let mut delete_id: Option<String> = None;
                    if let Some(ed) = &self.editor {
                        let ex_ref = existing.as_ref();
                        ui.menu_button("More ▾", |ui| {
                            if ui.button("Test Rules (Dry-Run)").clicked() {
                                dry_run_profile = Some(ed.profile.clone());
                                ui.close_menu();
                            }
                            if ui.button("Duplicate Profile").clicked() {
                                duplicate_profile = Some(ed.profile.clone());
                                ui.close_menu();
                            }
                            if ui.button("Export JSON...").clicked() {
                                export_profile = Some(ed.profile.clone());
                                ui.close_menu();
                            }
                            if let Some(ex) = ex_ref {
                                ui.separator();
                                let can_del = UiImmutabilityGuards::can_delete_block(locked);
                                if ui
                                    .add_enabled(can_del, egui::Button::new("Delete Profile"))
                                    .clicked()
                                {
                                    delete_id = Some(ex.id.clone());
                                    ui.close_menu();
                                }
                            }
                        });
                    }
                    if let Some(id) = delete_id {
                        self.ipc.send(IpcCommand::DeleteBlock(id));
                        self.editor = None;
                        self.selected_block_id = None;
                        return;
                    }
                });
            });

            if let Some(ed_ref) = &self.editor {
                let uses_browser = ed_ref.profile.rule.youtube.is_some()
                    || ed_ref.profile.rule.websites.is_some()
                    || ed_ref.profile.rule.block_pip
                    || !ed_ref.profile.rule.allowed_browsers.is_empty();
                if !locked && uses_browser && !self.has_verified_browser_heartbeat() {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(
                                "Pre-flight check: No verified browser extension heartbeat is active. Open your browser with Deadbolt enabled before starting this lock.",
                            )
                            .size(12.0)
                            .color(ACCENT_OCHRE),
                        );
                        if theme::secondary_small_button(ui, "Check Browsers", true).clicked() {
                            self.refresh_diagnostics();
                            self.active_view = NavView::Browsers;
                        }
                    });
                }
            }

            let Some(ed) = self.editor.as_mut() else {
                return;
            };

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Profile Name:").size(13.0).color(TEXT_SECONDARY));
                let name_resp = theme::text_input(
                    ui,
                    egui::TextEdit::singleline(&mut ed.profile.name).desired_width(240.0),
                );
                if name_resp.changed() && ed.is_new {
                    ed.profile.id = slugify_block_id(&ed.profile.name, &existing_ids);
                    self.selected_block_id = Some(ed.profile.id.clone());
                }
            });

            ui.add_space(12.0);

            // Clean horizontal underline sub-tabs with full-width 1px #2E2E2A divider
            ui.horizontal_wrapped(|ui| {
                for (tab, label) in [
                    (EditorSubTab::Apps, "Apps"),
                    (EditorSubTab::Websites, "Websites"),
                    (EditorSubTab::YouTube, "YouTube"),
                    (EditorSubTab::ScheduleAndTimer, "Lock Duration"),
                    (EditorSubTab::Unlock, "How to Unlock"),
                ] {
                    let active = ed.sub_tab == tab;
                    let col = if active { TEXT_PRIMARY } else { TEXT_SECONDARY };
                    let resp = ui.add(
                        egui::Button::new(RichText::new(label).size(13.5).strong().color(col))
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                    );
                    if active {
                        ui.painter().line_segment(
                            [
                                egui::pos2(resp.rect.left() + 4.0, resp.rect.bottom()),
                                egui::pos2(resp.rect.right() - 4.0, resp.rect.bottom()),
                            ],
                            Stroke::new(2.0_f32, ACCENT_VERMILION),
                        );
                    }
                    if resp.clicked() {
                        ed.sub_tab = tab;
                    }
                    ui.add_space(4.0);
                }
            });
            theme::hairline_divider(ui);
            ui.add_space(12.0);

            match ed.sub_tab {
                EditorSubTab::Apps => {
                    self.render_editor_apps_tab(ui, locked, existing.as_ref().map(|b| &b.rule));
                }
                EditorSubTab::Websites => {
                    self.render_editor_websites_tab(ui, locked, existing.as_ref().map(|b| &b.rule));
                }
                EditorSubTab::YouTube => {
                    self.render_editor_youtube_tab(ui, locked, existing.as_ref().map(|b| &b.rule));
                }
                EditorSubTab::ScheduleAndTimer => {
                    self.render_editor_lock_type_tab(ui, locked, existing.as_ref(), now);
                }
                EditorSubTab::Unlock => {
                    self.render_editor_unlock_tab(ui, locked, existing.as_ref());
                }
            }
        });

        if let Some(p) = dry_run_profile {
            self.dry_run_target_id = "__editor__".to_string();
            self.trigger_dry_run(&p);
            self.active_view = NavView::Activity;
        }
        if let Some(mut dup) = duplicate_profile {
            dup.name = format!("{} Copy", dup.name.trim());
            dup.id = slugify_block_id(&dup.name, &existing_ids);
            dup.enabled = false;
            self.selected_block_id = Some(dup.id.clone());
            self.editor = Some(BlockEditorState::from_profile(dup, true, now));
        }
        if let Some(exp) = export_profile {
            if let Some(path) = pick_save_json_path(&exp.id) {
                match export_profile_to_file(&exp, &path) {
                    Ok(()) => {
                        self.toast = Some((
                            format!("Exported '{}' to {}", exp.name, path.display()),
                            false,
                        ));
                    }
                    Err(e) => {
                        self.toast = Some((e, true));
                    }
                }
            }
        }
    }

    fn render_editor_apps_tab(
        &mut self,
        ui: &mut egui::Ui,
        locked: bool,
        existing_rule: Option<&BlockRule>,
    ) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };

        theme::section_header(
            ui,
            "APPS TO BLOCK",
            "Checked apps and custom executables are terminated immediately while this lock is active.",
        );
        ui.add_space(8.0);

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Search:").size(13.0).color(TEXT_SECONDARY));
            theme::text_input(
                ui,
                egui::TextEdit::singleline(&mut self.app_search)
                    .desired_width(220.0)
                    .hint_text("Filter installed or running apps..."),
            );
            ui.checkbox(&mut self.apps_running_only, "Running only");
            if theme::secondary_button(ui, "Rescan").clicked() {
                self.discovered_apps = discover_apps();
            }
            ui.menu_button("+ Add Pack ▾", |ui| {
                for pack in APP_CATEGORY_PACKS {
                    if ui.button(pack.label.trim_start_matches("+ ")).clicked() {
                        merge_exes(&mut ed.profile.rule.blocked_exes, pack.exes);
                        ui.close_menu();
                    }
                }
            });
        });

        ui.add_space(6.0);
        let query = self.app_search.trim().to_ascii_lowercase();
        theme::row_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            egui::ScrollArea::vertical()
                .id_salt("editor_apps_picker")
                .max_height(155.0)
                .show(ui, |ui| {
                    for app in &self.discovered_apps {
                        if self.apps_running_only && !app.source.contains("Running") {
                            continue;
                        }
                        if !query.is_empty()
                            && !app.display_name.to_ascii_lowercase().contains(&query)
                            && !app.exe.to_ascii_lowercase().contains(&query)
                        {
                            continue;
                        }
                        let mut checked = ed
                            .profile
                            .rule
                            .blocked_exes
                            .iter()
                            .any(|e| e.eq_ignore_ascii_case(&app.exe));
                        let can_uncheck = UiImmutabilityGuards::can_remove_blocked_exe(
                            locked,
                            existing_rule,
                            &app.exe,
                        );
                        let enabled = !checked || can_uncheck;
                        if ui
                            .add_enabled(
                                enabled,
                                egui::Checkbox::new(
                                    &mut checked,
                                    format!("{} ({}) — {}", app.display_name, app.exe, app.source),
                                ),
                            )
                            .changed()
                        {
                            if checked {
                                ed.profile.rule.blocked_exes.push(app.exe.clone());
                            } else if can_uncheck {
                                ed.profile
                                    .rule
                                    .blocked_exes
                                    .retain(|e| !e.eq_ignore_ascii_case(&app.exe));
                            }
                        }
                    }
                });
        });

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Custom .exe:").size(13.0).color(TEXT_SECONDARY));
            theme::text_input(
                ui,
                egui::TextEdit::singleline(&mut self.custom_exe_input)
                    .desired_width(200.0)
                    .hint_text("e.g. discord.exe"),
            );
            if theme::secondary_button(ui, "Add App").clicked() {
                let exe = self.custom_exe_input.trim().to_string();
                if !exe.is_empty()
                    && !ed
                        .profile
                        .rule
                        .blocked_exes
                        .iter()
                        .any(|e| e.eq_ignore_ascii_case(&exe))
                {
                    ed.profile.rule.blocked_exes.push(exe);
                    self.custom_exe_input.clear();
                }
            }
        });

        // Show custom/preset .exe entries that weren't in discovered_apps so users can review/remove them.
        let custom_exes: Vec<String> = ed
            .profile
            .rule
            .blocked_exes
            .iter()
            .filter(|exe| {
                !self
                    .discovered_apps
                    .iter()
                    .any(|d| d.exe.eq_ignore_ascii_case(exe))
            })
            .cloned()
            .collect();
        if !custom_exes.is_empty() {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Custom/Preset:").size(12.0).color(TEXT_MUTED));
                for exe in custom_exes {
                    let can_rm = UiImmutabilityGuards::can_remove_blocked_exe(
                        locked,
                        existing_rule,
                        &exe,
                    );
                    let label = if can_rm {
                        format!("{exe}  ×")
                    } else {
                        exe.clone()
                    };
                    if theme::secondary_small_button(ui, &label, can_rm).clicked() {
                        ed.profile
                            .rule
                            .blocked_exes
                            .retain(|e| !e.eq_ignore_ascii_case(&exe));
                    }
                }
            });
        }

        ui.add_space(12.0);
        theme::hairline_divider(ui);
        ui.add_space(12.0);

        let two_cols = ui.available_width() >= 540.0;
        if two_cols {
            ui.columns(2, |cols| {
                render_window_titles_card(
                    &mut cols[0],
                    ed,
                    locked,
                    existing_rule,
                    &mut self.custom_title_input,
                );
                render_allowed_browsers_card(
                    &mut cols[1],
                    ed,
                    locked,
                    existing_rule,
                    &self.installed_browsers,
                    &mut self.custom_exempt_input,
                );
            });
        } else {
            render_window_titles_card(
                ui,
                ed,
                locked,
                existing_rule,
                &mut self.custom_title_input,
            );
            ui.add_space(10.0);
            render_allowed_browsers_card(
                ui,
                ed,
                locked,
                existing_rule,
                &self.installed_browsers,
                &mut self.custom_exempt_input,
            );
        }
    }

    fn render_editor_websites_tab(
        &mut self,
        ui: &mut egui::Ui,
        locked: bool,
        existing_rule: Option<&BlockRule>,
    ) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };

        theme::section_header(
            ui,
            "WEBSITE BLOCKING",
            "Block distracting websites across browsers or restrict browsing to an explicit allowlist.",
        );
        ui.add_space(8.0);

        let mut web_enabled = ed.profile.rule.websites.is_some();
        let can_disable_web = UiImmutabilityGuards::can_disable_websites(locked, existing_rule);
        if ui
            .add_enabled(
                !web_enabled || can_disable_web,
                egui::Checkbox::new(&mut web_enabled, "Enable Website Blocking"),
            )
            .changed()
        {
            if web_enabled {
                ed.profile.rule.websites = Some(WebsiteRule {
                    mode: BlockMode::Blocklist,
                    domains: vec![],
                });
            } else {
                ed.profile.rule.websites = None;
            }
        }

        let Some(web) = ed.profile.rule.websites.as_mut() else {
            return;
        };

        ui.add_space(10.0);
        theme::hairline_divider(ui);
        ui.add_space(10.0);

        theme::section_header(
            ui,
            "FILTER RULES",
            "Choose whether listed domains are blocked or are the only websites allowed.",
        );
        ui.add_space(8.0);

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Website Mode:").size(13.0).color(TEXT_SECONDARY));
            let can_allow = UiImmutabilityGuards::can_change_website_mode(
                locked,
                existing_rule,
                BlockMode::Allowlist,
            );
            let can_block = UiImmutabilityGuards::can_change_website_mode(
                locked,
                existing_rule,
                BlockMode::Blocklist,
            );
            theme::segmented_track(ui, |ui| {
                if theme::segmented_option(
                    ui,
                    can_allow,
                    web.mode == BlockMode::Allowlist,
                    "Only allow listed websites",
                )
                .clicked()
                {
                    web.mode = BlockMode::Allowlist;
                }
                if theme::segmented_option(
                    ui,
                    can_block,
                    web.mode == BlockMode::Blocklist,
                    "Block listed websites",
                )
                .clicked()
                {
                    web.mode = BlockMode::Blocklist;
                }
            });
        });

        ui.add_space(12.0);
        theme::hairline_divider(ui);
        ui.add_space(12.0);

        let dom_subtitle = match web.mode {
            BlockMode::Allowlist => {
                "Only these domains (and their subdomains) can be visited while locked."
            }
            BlockMode::Blocklist => {
                "These domains (and their subdomains) are blocked. Separate multiple with commas."
            }
        };
        theme::section_header(ui, "DOMAINS", dom_subtitle);
        ui.add_space(8.0);

        let can_add_dom = UiImmutabilityGuards::can_add_website_domain(locked, existing_rule);
        let mut add_err: Option<String> = None;
        ui.horizontal_wrapped(|ui| {
            let edit_resp = theme::text_input_enabled(
                ui,
                can_add_dom,
                egui::TextEdit::singleline(&mut self.website_input)
                    .desired_width(280.0)
                    .hint_text("e.g. reddit.com, x.com, twitch.tv"),
            );
            let submitted = edit_resp.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                && !self.website_input.trim().is_empty();
            let clicked = ui
                .add_enabled(
                    can_add_dom && !self.website_input.trim().is_empty(),
                    egui::Button::new("Add Site"),
                )
                .clicked();
            if submitted || clicked {
                let mut added_any = false;
                let mut bad_tokens = Vec::new();
                for token in self
                    .website_input
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|t| !t.trim().is_empty())
                {
                    if let Some(norm) = normalize_domain(token) {
                        if !web.domains.iter().any(|d| d.eq_ignore_ascii_case(&norm)) {
                            web.domains.push(norm);
                        }
                        added_any = true;
                    } else {
                        bad_tokens.push(token.trim().to_string());
                    }
                }
                if added_any && bad_tokens.is_empty() {
                    self.website_input.clear();
                } else if !bad_tokens.is_empty() {
                    if added_any {
                        self.website_input = bad_tokens.join(", ");
                    }
                    add_err = Some(format!(
                        "Invalid domain(s): {} (expected e.g. reddit.com)",
                        bad_tokens.join(", ")
                    ));
                }
            }
            ui.add_enabled_ui(can_add_dom, |ui| {
                ui.menu_button("+ Add Pack ▾", |ui| {
                    for pack in WEBSITE_CATEGORY_PACKS {
                        if ui.button(pack.label.trim_start_matches("+ ")).clicked() {
                            merge_domains(&mut web.domains, pack.domains);
                            ui.close_menu();
                        }
                    }
                });
            });
        });
        if let Some(err) = add_err {
            self.toast = Some((err, true));
        }

        ui.add_space(8.0);
        let mut rm_dom = None;
        let domains_snapshot = web.domains.clone();
        if domains_snapshot.is_empty() {
            theme::row_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("No website domains added yet.")
                        .size(12.5)
                        .color(TEXT_MUTED),
                );
            });
        } else {
            for dom in &domains_snapshot {
                let can_rm =
                    UiImmutabilityGuards::can_remove_website_domain(locked, existing_rule, dom);
                theme::row_frame().show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(dom)
                                .monospace()
                                .size(13.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::secondary_small_button(ui, "Remove", can_rm).clicked() {
                                rm_dom = Some(dom.clone());
                            }
                        });
                    });
                });
                ui.add_space(6.0);
            }
        }
        if let Some(rm) = rm_dom {
            web.domains.retain(|d| d != &rm);
        }
    }

    fn render_editor_youtube_tab(
        &mut self,
        ui: &mut egui::Ui,
        locked: bool,
        existing_rule: Option<&BlockRule>,
    ) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };

        theme::section_header(
            ui,
            "YOUTUBE FILTERING",
            "Block Shorts, home feeds, or restrict YouTube to approved educational channels.",
        );
        ui.add_space(8.0);

        let mut yt_enabled = ed.profile.rule.youtube.is_some();
        let can_disable_yt =
            !locked || existing_rule.and_then(|r| r.youtube.as_ref()).is_none();
        if ui
            .add_enabled(
                !yt_enabled || can_disable_yt,
                egui::Checkbox::new(&mut yt_enabled, "Enable YouTube Filtering"),
            )
            .changed()
        {
            if yt_enabled {
                ed.profile.rule.youtube = Some(default_yt_rule());
            } else {
                ed.profile.rule.youtube = None;
            }
        }

        let Some(yt) = ed.profile.rule.youtube.as_mut() else {
            return;
        };
        let prev_yt = existing_rule.and_then(|r| r.youtube.as_ref());

        ui.add_space(10.0);
        theme::hairline_divider(ui);
        ui.add_space(10.0);

        theme::section_header(
            ui,
            "FILTER RULES",
            "Choose whether listed channels are the only ones allowed or the ones to block.",
        );
        ui.add_space(8.0);

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Channel Mode:").size(13.0).color(TEXT_SECONDARY));
            let can_allow =
                UiImmutabilityGuards::can_change_yt_mode(locked, existing_rule, BlockMode::Allowlist);
            let can_block =
                UiImmutabilityGuards::can_change_yt_mode(locked, existing_rule, BlockMode::Blocklist);
            theme::segmented_track(ui, |ui| {
                if theme::segmented_option(
                    ui,
                    can_allow,
                    yt.mode == BlockMode::Allowlist,
                    "Only allow listed channels",
                )
                .clicked()
                {
                    yt.mode = BlockMode::Allowlist;
                }
                if theme::segmented_option(
                    ui,
                    can_block,
                    yt.mode == BlockMode::Blocklist,
                    "Block listed channels",
                )
                .clicked()
                {
                    yt.mode = BlockMode::Blocklist;
                }
            });
        });

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            for (label, flag_mut, was_on) in [
                (
                    "Block Shorts",
                    &mut yt.block_shorts,
                    prev_yt.map(|p| p.block_shorts).unwrap_or(false),
                ),
                (
                    "Block Home Feed",
                    &mut yt.block_home_feed,
                    prev_yt.map(|p| p.block_home_feed).unwrap_or(false),
                ),
                (
                    "Block Search",
                    &mut yt.block_search,
                    prev_yt.map(|p| p.block_search).unwrap_or(false),
                ),
                (
                    "Block Embeds",
                    &mut yt.block_embeds,
                    prev_yt.map(|p| p.block_embeds).unwrap_or(false),
                ),
                (
                    "Block Live",
                    &mut yt.block_live,
                    prev_yt.map(|p| p.block_live).unwrap_or(false),
                ),
            ] {
                let can_toggle =
                    UiImmutabilityGuards::can_toggle_yt_flag(locked, was_on, !*flag_mut);
                ui.add_enabled(!*flag_mut || can_toggle, egui::Checkbox::new(flag_mut, label));
            }
        });

        ui.add_space(12.0);
        theme::hairline_divider(ui);
        ui.add_space(12.0);

        let ch_subtitle = match yt.mode {
            BlockMode::Allowlist => {
                "Only videos from these channels will play. Paste a URL, @handle, or UC... ID."
            }
            BlockMode::Blocklist => {
                "Videos from these channels will be blocked. Paste a URL, @handle, or UC... ID."
            }
        };
        theme::section_header(ui, "CHANNELS", ch_subtitle);
        ui.add_space(8.0);

        let can_add_ch = UiImmutabilityGuards::can_add_yt_channel(locked, existing_rule);
        let mut do_resolve = false;
        ui.horizontal_wrapped(|ui| {
            theme::text_input_enabled(
                ui,
                can_add_ch,
                egui::TextEdit::singleline(&mut self.yt_input)
                    .desired_width(280.0)
                    .hint_text("https://youtube.com/@channel or UC..."),
            );
            if ui
                .add_enabled(
                    can_add_ch && !self.yt_resolving && !self.yt_input.trim().is_empty(),
                    egui::Button::new(if self.yt_resolving {
                        "Resolving..."
                    } else {
                        "Resolve & Add"
                    }),
                )
                .clicked()
            {
                do_resolve = true;
            }
        });

        ui.add_space(8.0);
        let mut rm_ch = None;
        let ids_snapshot = ed
            .profile
            .rule
            .youtube
            .as_ref()
            .map(|y| y.channel_ids.clone())
            .unwrap_or_default();

        if ids_snapshot.is_empty() {
            theme::row_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("No channels added yet.")
                        .size(12.5)
                        .color(TEXT_MUTED),
                );
            });
        } else {
            for ch in &ids_snapshot {
                let display_name = self
                    .channel_titles
                    .get(ch)
                    .cloned()
                    .unwrap_or_else(|| "YouTube Channel".to_string());
                let can_rm = UiImmutabilityGuards::can_remove_yt_channel(locked, existing_rule, ch);

                theme::row_frame().show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(display_name)
                                    .size(13.5)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            ui.label(
                                RichText::new(ch)
                                    .monospace()
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::secondary_small_button(ui, "Remove", can_rm).clicked() {
                                rm_ch = Some(ch.clone());
                            }
                        });
                    });
                });
                ui.add_space(6.0);
            }
        }

        if let Some(rm) = rm_ch {
            if let Some(yt) = ed.profile.rule.youtube.as_mut() {
                yt.channel_ids.retain(|c| c != &rm);
            }
        }
        if do_resolve {
            self.start_yt_resolve();
        }
    }

    fn render_editor_lock_type_tab(
        &mut self,
        ui: &mut egui::Ui,
        locked: bool,
        existing_block: Option<&BlockProfile>,
        now: DateTime<Utc>,
    ) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };

        theme::section_header(
            ui,
            "LOCK DURATION",
            "Pick whether this lock runs for a fixed countdown, weekly schedule, daily cap, or work/break cycle.",
        );
        ui.add_space(8.0);

        let curr_lt = existing_block.map(|b| &b.lock_type);
        theme::segmented_track(ui, |ui| {
            let variants = [
                (
                    "Timer",
                    LockType::Timer {
                        remaining_monotonic_secs: 3600,
                    },
                ),
                (
                    "Schedule",
                    LockType::Schedule {
                        windows: vec![],
                        lock_end_utc: now + chrono::Duration::days(7),
                    },
                ),
                (
                    "Daily Cap",
                    LockType::Allowance {
                        daily_budget_secs: 30 * 60,
                        used_today_secs: 0,
                        last_reset_day: now.format("%Y-%m-%d").to_string(),
                    },
                ),
                (
                    "Work / Break",
                    LockType::Routine {
                        work_secs: 25 * 60,
                        break_secs: 5 * 60,
                        remaining_cycles: 4,
                        in_break: false,
                        phase_remaining_secs: 25 * 60,
                    },
                ),
            ];
            for (label, proto) in variants {
                let selected =
                    std::mem::discriminant(&ed.profile.lock_type) == std::mem::discriminant(&proto);
                let allowed = curr_lt
                    .map(|c| UiImmutabilityGuards::can_switch_lock_type(locked, c, &proto))
                    .unwrap_or(true);
                if theme::segmented_option(ui, allowed, selected, label).clicked() && !selected {
                    ed.profile.lock_type = proto;
                }
            }
        });

        ui.add_space(12.0);
        theme::hairline_divider(ui);
        ui.add_space(12.0);

        match &mut ed.profile.lock_type {
            LockType::Timer {
                remaining_monotonic_secs,
            } => {
                theme::section_header(
                    ui,
                    "COUNTDOWN DURATION",
                    "Stays locked for this monotonic duration regardless of system clock changes.",
                );
                ui.add_space(8.0);
                theme::segmented_track(ui, |ui| {
                    for (label, mins) in [
                        ("15m", 15u64),
                        ("30m", 30),
                        ("1h", 60),
                        ("2h", 120),
                        ("24h", 1440),
                        ("7d", 10_080),
                    ] {
                        let candidate = mins * 60;
                        let allowed = !locked || candidate >= *remaining_monotonic_secs;
                        let selected = *remaining_monotonic_secs == candidate;
                        if theme::segmented_option(ui, allowed, selected, label).clicked() {
                            ed.timer_hours = mins / 60;
                            ed.timer_mins = mins % 60;
                            *remaining_monotonic_secs = candidate;
                        }
                    }
                });
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label("Hours:");
                    ui.add(egui::DragValue::new(&mut ed.timer_hours).range(0..=87_600));
                    ui.label("Minutes:");
                    ui.add(egui::DragValue::new(&mut ed.timer_mins).range(0..=59));
                    let next_secs = (ed.timer_hours * 3600 + ed.timer_mins * 60).max(60);
                    if !locked || next_secs >= *remaining_monotonic_secs {
                        *remaining_monotonic_secs = next_secs;
                    }
                });
            }
            LockType::Schedule {
                windows,
                lock_end_utc,
            } => {
                let local_offset_mins = Local::now().offset().local_minus_utc() / 60;
                let offset_sign = if local_offset_mins >= 0 { "+" } else { "-" };
                let abs_m = local_offset_mins.abs();
                let local_tz_label =
                    format!("UTC{offset_sign}{:02}:{:02}", abs_m / 60, abs_m % 60);

                theme::section_header(
                    ui,
                    &format!("SCHEDULED WINDOWS (LOCAL TIME · {local_tz_label})"),
                    "Enforces blocking during these recurring daily time windows until the lock end date.",
                );
                ui.add_space(8.0);
                let mut rm_idx = None;
                for (i, win) in windows.iter().enumerate() {
                    theme::row_frame().show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let days_str: Vec<&str> = win
                                .days
                                .iter()
                                .map(|d| match d {
                                    Weekday::Mon => "Mon",
                                    Weekday::Tue => "Tue",
                                    Weekday::Wed => "Wed",
                                    Weekday::Thu => "Thu",
                                    Weekday::Fri => "Fri",
                                    Weekday::Sat => "Sat",
                                    Weekday::Sun => "Sun",
                                })
                                .collect();
                            let tz_tag = if win.utc_offset_mins == 0 && local_offset_mins != 0 {
                                "UTC"
                            } else {
                                let s = if win.utc_offset_mins >= 0 { "+" } else { "-" };
                                let am = win.utc_offset_mins.abs();
                                if am == 0 {
                                    "UTC"
                                } else {
                                    let _ = s;
                                    "Local"
                                }
                            };
                            ui.label(
                                RichText::new(format!(
                                    "{}  |  {} - {} ({tz_tag})",
                                    if days_str.is_empty() {
                                        "Every day".into()
                                    } else {
                                        days_str.join(", ")
                                    },
                                    win.start_hhmm,
                                    win.end_hhmm
                                ))
                                .monospace(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if theme::secondary_small_button(
                                        ui,
                                        "Remove",
                                        UiImmutabilityGuards::can_remove_schedule_window(locked),
                                    )
                                    .clicked()
                                    {
                                        rm_idx = Some(i);
                                    }
                                },
                            );
                        });
                    });
                    ui.add_space(4.0);
                }
                if let Some(i) = rm_idx {
                    windows.remove(i);
                }

                ui.add_space(6.0);
                let day_names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
                let weekdays = [
                    Weekday::Mon,
                    Weekday::Tue,
                    Weekday::Wed,
                    Weekday::Thu,
                    Weekday::Fri,
                    Weekday::Sat,
                    Weekday::Sun,
                ];
                theme::segmented_track(ui, |ui| {
                    for (i, dlabel) in day_names.iter().enumerate() {
                        if theme::segmented_option(ui, true, ed.new_win_days[i], dlabel).clicked() {
                            ed.new_win_days[i] = !ed.new_win_days[i];
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label("Start:");
                    theme::text_input(
                        ui,
                        egui::TextEdit::singleline(&mut ed.new_win_start).desired_width(64.0),
                    );
                    ui.label("End:");
                    theme::text_input(
                        ui,
                        egui::TextEdit::singleline(&mut ed.new_win_end).desired_width(64.0),
                    );
                    let valid = validate_hhmm(&ed.new_win_start) && validate_hhmm(&ed.new_win_end);
                    if ui
                        .add_enabled(valid, egui::Button::new("Add Window"))
                        .clicked()
                    {
                        let days: Vec<Weekday> = weekdays
                            .iter()
                            .zip(ed.new_win_days.iter())
                            .filter_map(|(w, on)| on.then_some(*w))
                            .collect();
                        windows.push(ScheduleWindow {
                            days,
                            start_hhmm: ed.new_win_start.trim().to_string(),
                            end_hhmm: ed.new_win_end.trim().to_string(),
                            utc_offset_mins: local_offset_mins,
                        });
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label("Lock End (from now):");
                    let d_resp = ui.add(egui::DragValue::new(&mut ed.sched_days).range(0..=3650));
                    ui.label("days");
                    let h_resp = ui.add(egui::DragValue::new(&mut ed.sched_hours).range(0..=23));
                    ui.label("hours");
                    if d_resp.changed() || h_resp.changed() {
                        let candidate = now
                            + chrono::Duration::days(ed.sched_days as i64)
                            + chrono::Duration::hours(ed.sched_hours as i64);
                        if !locked || candidate >= *lock_end_utc {
                            *lock_end_utc = candidate;
                        }
                    }
                    let local_end = lock_end_utc.with_timezone(&Local);
                    ui.label(
                        RichText::new(format!("Ends: {}", local_end.format("%Y-%m-%d %H:%M")))
                            .monospace()
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                });
            }
            LockType::Allowance {
                daily_budget_secs,
                used_today_secs,
                ..
            } => {
                theme::section_header(
                    ui,
                    "DAILY TIME BUDGET",
                    "Allows usage up to this daily limit, then blocks until the next day.",
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    theme::segmented_track(ui, |ui| {
                        for mins in [15u64, 30, 60, 120] {
                            let cand = mins * 60;
                            let allowed = UiImmutabilityGuards::can_relax_allowance(
                                locked,
                                *daily_budget_secs,
                                cand,
                            );
                            if theme::segmented_option(
                                ui,
                                allowed,
                                *daily_budget_secs == cand,
                                &format!("{mins}m/day"),
                            )
                            .clicked()
                            {
                                ed.allowance_mins = mins;
                                *daily_budget_secs = cand;
                            }
                        }
                    });
                    ui.label("Custom (min):");
                    ui.add(egui::DragValue::new(&mut ed.allowance_mins).range(1..=720));
                    let cand = ed.allowance_mins * 60;
                    if UiImmutabilityGuards::can_relax_allowance(locked, *daily_budget_secs, cand) {
                        *daily_budget_secs = cand;
                    }
                });
                ui.add_space(8.0);
                let frac = (*used_today_secs as f32) / ((*daily_budget_secs).max(1) as f32);
                ui.label(
                    RichText::new(format!(
                        "Used today: {} / {}",
                        format_hms(*used_today_secs),
                        format_hms(*daily_budget_secs)
                    ))
                    .monospace(),
                );
                theme::progress_bar(ui, frac, ACCENT_OCHRE, 6.0);
            }
            LockType::Routine {
                work_secs,
                break_secs,
                remaining_cycles,
                phase_remaining_secs,
                in_break,
            } => {
                theme::section_header(
                    ui,
                    "WORK / BREAK ROUTINE",
                    "Alternates focused work blocks with short unlocked breaks for N cycles.",
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label("Work (min):");
                    ui.add_enabled(
                        !locked,
                        egui::DragValue::new(&mut ed.routine_work_mins).range(1..=180),
                    );
                    ui.label("Break (min):");
                    ui.add_enabled(
                        !locked,
                        egui::DragValue::new(&mut ed.routine_break_mins).range(0..=60),
                    );
                    ui.label("Cycles:");
                    ui.add_enabled(
                        !locked,
                        egui::DragValue::new(&mut ed.routine_cycles).range(1..=20),
                    );
                });
                if !locked {
                    *work_secs = ed.routine_work_mins * 60;
                    *break_secs = ed.routine_break_mins * 60;
                    *remaining_cycles = ed.routine_cycles;
                    *in_break = false;
                    *phase_remaining_secs = *work_secs;
                } else {
                    ui.add_space(8.0);
                    let phase_lbl = if *in_break { "BREAK PHASE" } else { "WORK PHASE" };
                    let phase_col = if *in_break {
                        ACCENT_SAGE
                    } else {
                        ACCENT_VERMILION
                    };
                    let tot = if *in_break { *break_secs } else { *work_secs }.max(1) as f32;
                    let frac = (1.0 - (*phase_remaining_secs as f32 / tot)).clamp(0.0, 1.0);
                    ui.horizontal(|ui| {
                        theme::status_tag(ui, phase_lbl, phase_col);
                        ui.label(
                            RichText::new(format!(
                                "{} remaining · {} cycle(s) left",
                                format_hms(*phase_remaining_secs),
                                *remaining_cycles
                            ))
                            .monospace()
                            .size(12.5)
                            .color(TEXT_PRIMARY),
                        );
                    });
                    ui.add_space(4.0);
                    theme::progress_bar(ui, frac, phase_col, 6.0);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    for c in 0..(*remaining_cycles).min(8) {
                        let work_w = (ed.routine_work_mins as f32).clamp(16.0, 44.0);
                        let (r1, _) =
                            ui.allocate_exact_size(Vec2::new(work_w, 8.0), egui::Sense::hover());
                        ui.painter()
                            .rect_filled(r1, theme::TAG_ROUNDING, ACCENT_VERMILION);
                        if ed.routine_break_mins > 0 && c + 1 < *remaining_cycles {
                            let brk_w = (ed.routine_break_mins as f32).clamp(8.0, 24.0);
                            let (r2, _) =
                                ui.allocate_exact_size(Vec2::new(brk_w, 8.0), egui::Sense::hover());
                            ui.painter()
                                .rect_filled(r2, theme::TAG_ROUNDING, ACCENT_SAGE);
                        }
                    }
                });
            }
        }
    }

    fn render_editor_unlock_tab(
        &mut self,
        ui: &mut egui::Ui,
        locked: bool,
        existing_block: Option<&BlockProfile>,
    ) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        let curr_um = existing_block.map(|b| &b.unlock_method);

        theme::section_header(
            ui,
            "HOW TO UNLOCK",
            "Choose the requirement needed to end this lock before its timer completes.",
        );
        ui.add_space(8.0);

        let options = [
            (
                "Unbreakable",
                "Cannot be unlocked early under any circumstance until expiry.",
                UnlockMethod::Unbreakable,
                ACCENT_CRIMSON,
            ),
            (
                "Random Text",
                "Requires typing a single-use server string with paste disabled.",
                UnlockMethod::RandomText { char_count: 30 },
                ACCENT_VERMILION,
            ),
            (
                "Passcode",
                "Salted SHA-256 passcode check with 3-second failure backoff.",
                UnlockMethod::Passcode {
                    salt_hex: String::new(),
                    hash_hex: String::new(),
                },
                ACCENT_OCHRE,
            ),
            (
                "Cooldown",
                "Server-enforced monotonic wait timer before unlock confirms.",
                UnlockMethod::Cooldown { wait_secs: 300 },
                ACCENT_OCHRE,
            ),
        ];

        let cols_n = if ui.available_width() >= 520.0 { 2 } else { 1 };
        if cols_n == 2 {
            ui.columns(2, |cols| {
                for (idx, (title, desc, proto, accent)) in options.into_iter().enumerate() {
                    render_unlock_option_card(
                        &mut cols[idx % 2],
                        ed,
                        locked,
                        curr_um,
                        title,
                        desc,
                        proto,
                        accent,
                    );
                }
            });
        } else {
            for (title, desc, proto, accent) in options {
                render_unlock_option_card(ui, ed, locked, curr_um, title, desc, proto, accent);
            }
        }

        ui.add_space(10.0);
        theme::hairline_divider(ui);
        ui.add_space(10.0);

        match &mut ed.profile.unlock_method {
            UnlockMethod::Unbreakable => {
                ui.label(
                    RichText::new(
                        "Warning: Unbreakable blocks cannot be paused, weakened, or unlocked early.",
                    )
                    .strong()
                    .color(ACCENT_CRIMSON),
                );
            }
            UnlockMethod::RandomText { char_count } => {
                let min_c = match curr_um {
                    Some(UnlockMethod::RandomText { char_count: old }) if locked => (*old).max(20),
                    _ => 20,
                };
                if *char_count < min_c {
                    *char_count = min_c;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label("Character count:");
                    ui.add(egui::Slider::new(char_count, min_c..=500));
                });
            }
            UnlockMethod::Passcode { .. } => {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Passcode:");
                    theme::text_input_enabled(
                        ui,
                        !locked,
                        egui::TextEdit::singleline(&mut ed.passcode_new)
                            .password(true)
                            .desired_width(160.0),
                    );
                    ui.label("Confirm:");
                    theme::text_input_enabled(
                        ui,
                        !locked,
                        egui::TextEdit::singleline(&mut ed.passcode_confirm)
                            .password(true)
                            .desired_width(160.0),
                    );
                });
            }
            UnlockMethod::Cooldown { wait_secs } => {
                let min_w = match curr_um {
                    Some(UnlockMethod::Cooldown { wait_secs: old }) if locked => *old,
                    _ => 10,
                };
                ui.horizontal_wrapped(|ui| {
                    theme::segmented_track(ui, |ui| {
                        for (lbl, secs) in [("30s", 30u64), ("2m", 120), ("5m", 300), ("15m", 900)]
                        {
                            if theme::segmented_option(
                                ui,
                                secs >= min_w,
                                *wait_secs == secs,
                                lbl,
                            )
                            .clicked()
                            {
                                *wait_secs = secs;
                            }
                        }
                    });
                    ui.label("Custom (sec):");
                    ui.add(egui::DragValue::new(wait_secs).range(min_w..=86_400));
                });
            }
        }
    }
}

fn render_window_titles_card(
    ui: &mut egui::Ui,
    ed: &mut BlockEditorState,
    locked: bool,
    existing_rule: Option<&BlockRule>,
    custom_title_input: &mut String,
) {
    theme::row_frame().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        theme::section_header(
            ui,
            "BLOCKED WINDOW TITLES",
            "Close any window whose title bar matches one of these keywords.",
        );
        ui.add_space(6.0);
        let mut rm_idx = None;
        for (i, title) in ed.profile.rule.blocked_window_titles.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(title);
                let can_rm =
                    UiImmutabilityGuards::can_remove_window_title(locked, existing_rule, title);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::secondary_small_button(ui, "Remove", can_rm).clicked() {
                        rm_idx = Some(i);
                    }
                });
            });
        }
        if let Some(i) = rm_idx {
            ed.profile.rule.blocked_window_titles.remove(i);
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            theme::text_input(
                ui,
                egui::TextEdit::singleline(custom_title_input)
                    .desired_width(160.0)
                    .hint_text("e.g. Reddit"),
            );
            if theme::secondary_button(ui, "Add").clicked() {
                let t = custom_title_input.trim().to_string();
                if !t.is_empty() {
                    ed.profile.rule.blocked_window_titles.push(t);
                    custom_title_input.clear();
                }
            }
        });
    });
}

fn render_allowed_browsers_card(
    ui: &mut egui::Ui,
    ed: &mut BlockEditorState,
    locked: bool,
    existing_rule: Option<&BlockRule>,
    installed_browsers: &[crate::shortcuts::InstalledBrowser],
    custom_exempt_input: &mut String,
) {
    theme::row_frame().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        theme::section_header(
            ui,
            "ALLOWED BROWSERS & EXEMPTIONS",
            "Only checked browsers may stay open when a YouTube or browser lock is active.",
        );
        ui.add_space(6.0);
        for b in installed_browsers {
            let mut allowed = ed
                .profile
                .rule
                .allowed_browsers
                .iter()
                .any(|ab| ab.exe.eq_ignore_ascii_case(&b.exe));
            let can_add =
                UiImmutabilityGuards::can_add_allowed_browser(locked, existing_rule, &b.exe);
            if ui
                .add_enabled(
                    allowed || can_add,
                    egui::Checkbox::new(&mut allowed, format!("{} ({})", b.display_name, b.exe)),
                )
                .changed()
            {
                if allowed {
                    ed.profile.rule.allowed_browsers.push(AllowedBrowser {
                        exe: b.exe.clone(),
                        engine: b.engine,
                        allowed_user_data_dirs: vec![],
                    });
                } else {
                    ed.profile
                        .rule
                        .allowed_browsers
                        .retain(|ab| !ab.exe.eq_ignore_ascii_case(&b.exe));
                }
            }
        }
        ui.add_space(6.0);
        theme::hairline_divider(ui);
        ui.add_space(6.0);
        let was_pip = existing_rule.map(|r| r.block_pip).unwrap_or(false);
        let can_toggle_pip = UiImmutabilityGuards::can_toggle_block_pip(
            locked,
            was_pip,
            !ed.profile.rule.block_pip,
        );
        ui.add_enabled(
            !ed.profile.rule.block_pip || can_toggle_pip,
            egui::Checkbox::new(
                &mut ed.profile.rule.block_pip,
                "Block Picture-in-Picture (PiP) windows",
            ),
        );
        ui.add_space(6.0);
        theme::hairline_divider(ui);
        ui.add_space(6.0);
        ui.label(
            RichText::new("Exempt helper apps (never closed by renderer heuristic):")
                .size(11.5)
                .color(TEXT_SECONDARY),
        );
        let mut rm_ex = None;
        for (i, ex) in ed.profile.rule.exempt_renderer_exes.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(&ex.exe);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::secondary_small_button(ui, "Remove", true).clicked() {
                        rm_ex = Some(i);
                    }
                });
            });
        }
        if let Some(i) = rm_ex {
            ed.profile.rule.exempt_renderer_exes.remove(i);
        }
        ui.horizontal_wrapped(|ui| {
            theme::text_input(
                ui,
                egui::TextEdit::singleline(custom_exempt_input)
                    .desired_width(140.0)
                    .hint_text("e.g. Code.exe"),
            );
            let exe = custom_exempt_input.trim().to_string();
            let can_add_ex =
                UiImmutabilityGuards::can_add_exempt_renderer(locked, existing_rule, &exe);
            if ui
                .add_enabled(can_add_ex && !exe.is_empty(), egui::Button::new("Exempt"))
                .clicked()
            {
                ed.profile.rule.exempt_renderer_exes.push(ExemptRenderer {
                    exe,
                    original_filename: None,
                    path_contains: None,
                });
                custom_exempt_input.clear();
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn render_unlock_option_card(
    ui: &mut egui::Ui,
    ed: &mut BlockEditorState,
    locked: bool,
    curr_um: Option<&UnlockMethod>,
    title: &str,
    desc: &str,
    proto: UnlockMethod,
    accent: Color32,
) {
    let selected =
        std::mem::discriminant(&ed.profile.unlock_method) == std::mem::discriminant(&proto);
    let allowed = curr_um
        .map(|c| UiImmutabilityGuards::can_change_unlock_method(locked, c, &proto))
        .unwrap_or(true);

    egui::Frame::none()
        .fill(if selected {
            accent.gamma_multiply(0.14)
        } else {
            BG_ROW
        })
        .stroke(Stroke::new(
            1.0_f32,
            if selected { accent } else { BORDER_ROW },
        ))
        .rounding(theme::CONTROL_ROUNDING)
        .inner_margin(12.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if ui
                .add_enabled(
                    allowed,
                    egui::RadioButton::new(selected, RichText::new(title).strong()),
                )
                .clicked()
            {
                ed.profile.unlock_method = proto;
            }
            ui.label(RichText::new(desc).size(12.0).color(TEXT_SECONDARY));
        });
    ui.add_space(6.0);
}
