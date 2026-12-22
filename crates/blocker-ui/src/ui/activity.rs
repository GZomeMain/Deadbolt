use std::time::Duration;

use gpui_kit::component::animation::cubic_bezier;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{h_flex, v_flex, Icon, Sizable as _};
use gpui_kit::{
    div, prelude::FluentBuilder as _, px, Animation, AnimationExt as _, Context, ElementId,
    InteractiveElement as _, IntoElement, ParentElement as _, StatefulInteractiveElement as _,
    Styled as _, Window,
};
use crate::core::actions::SemanticTone;
use crate::core::activity::{
    friendly_app_name, friendly_reason, friendly_timestamp, svc_state_label, ActivityFilter,
    DryRunRow, OwnedActivityBurstGroup,
};
use crate::core::ipc_client::IpcCommand;
use crate::theme;
use crate::ui::shell::DeadboltRoot;
use crate::ui::widgets;

const DRY_RUN_INITIAL_CAP: usize = 100;

impl DeadboltRoot {
    pub fn render_activity_view(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport_w: f32 = window.viewport_size().width.into();
        let wide = viewport_w >= 860.0;

        let total_events = self.activity_log.len();
        let kills_count = self.cached_kills_count;
        let windows_count = self.cached_windows_count;

        let (svc_lbl, svc_tone) = svc_state_label(self.diagnostics.svc_state);
        let (wd_lbl, wd_tone) = svc_state_label(self.diagnostics.watchdog_state);
        let protection_healthy = self.service_error.is_none()
            && self.diagnostics.svc_state == crate::core::diagnostics::SvcHealthState::Running;

        let bursts = &self.cached_activity_bursts;
        let filtered_count = self.cached_filtered_activity_count;

        div()
            .id("activity-scroll-container")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .w_full()
                    .items_center()
                    .px_6()
                    .py_5()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(1240.0))
                            .gap_4()
                            // Unified Page Header
                            .child(widgets::page_header(
                                "Activity",
                                "Enforcement events, process terminations, and dry-run rule testing.",
                                Button::new("activity-refresh-btn")
                                    .small()
                                    .icon(
                                        Icon::default()
                                            .path("icons/refresh-cw.svg")
                                            .size(px(13.0)),
                                    )
                                    .label("Refresh")
                                    .on_click(cx.listener(|root, _, _, cx| {
                                        root.ipc.send(IpcCommand::FetchActivityLog(150));
                                        root.refresh_diagnostics();
                                        cx.notify();
                                    })),
                            ))
                            // Top 4 KPI Cards
                            .child(self.render_kpi_grid(
                                wide,
                                total_events,
                                kills_count,
                                windows_count,
                                bursts.len(),
                                (svc_lbl, svc_tone),
                                (wd_lbl, wd_tone),
                                protection_healthy,
                            ))
                            // Recent Activity Card (grouped bursts + filters + search)
                            .child(self.render_recent_activity_card(
                                bursts,
                                filtered_count,
                                total_events,
                                cx,
                            ))
                            // Collapsible Rule Tester (Dry-Run) Drawer
                            .child(self.render_rule_tester_drawer(cx)),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_kpi_grid(
        &self,
        wide: bool,
        total_events: usize,
        kills_count: usize,
        windows_count: usize,
        group_count: usize,
        (svc_lbl, svc_tone): (&'static str, SemanticTone),
        (wd_lbl, wd_tone): (&'static str, SemanticTone),
        protection_healthy: bool,
    ) -> impl IntoElement {
        let kpi_card = |id: &'static str,
                        title: &'static str,
                        val: String,
                        sub: String,
                        icon_path: &'static str,
                        accent_color: gpui_kit::Hsla| {
            widgets::card()
                .id(id)
                .flex_1()
                .min_w(px(165.0))
                .p_4()
                .gap_2()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(theme::text_secondary())
                                .child(title),
                        )
                        .child(
                            Icon::default()
                                .path(icon_path)
                                .size(px(14.0))
                                .text_color(accent_color),
                        ),
                )
                .child(
                    div()
                        .text_size(px(28.0))
                        .line_height(px(32.0))
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .font_family(theme::font_mono())
                        .text_color(theme::text_primary())
                        .child(val),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child(sub),
                )
        };

        let c1 = kpi_card(
            "kpi-total-blocked",
            "Total Blocked",
            total_events.to_string(),
            format!("{group_count} timeline groups"),
            "icons/shield-alert.svg",
            theme::accent(),
        );
        let c2 = kpi_card(
            "kpi-apps-closed",
            "Apps Closed",
            kills_count.to_string(),
            "Terminated processes".to_string(),
            "icons/ban.svg",
            theme::crimson(),
        );
        let c3 = kpi_card(
            "kpi-windows-closed",
            "Windows Closed",
            windows_count.to_string(),
            "Matched window titles / PiP".to_string(),
            "icons/x.svg",
            theme::amber(),
        );

        let prot_color = if protection_healthy {
            theme::emerald()
        } else {
            theme::crimson()
        };
        let is_locked = self
            .service_status
            .as_ref()
            .map(|s| s.locked || s.fail_closed_tamper)
            .unwrap_or(false);
        let prot_pulse = self.window_visible && (!protection_healthy || is_locked);
        let c4 = widgets::card()
            .id("kpi-protection")
            .flex_1()
            .min_w(px(185.0))
            .p_4()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(theme::text_secondary())
                            .child("Protection"),
                    )
                    .child(widgets::pulse_dot(
                        "kpi-prot-pulse",
                        prot_color,
                        prot_pulse,
                    )),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .flex_wrap()
                    .child(widgets::status_tag(
                        format!("SVC: {svc_lbl}"),
                        theme::tone_hsla(svc_tone),
                    ))
                    .child(widgets::status_tag(
                        format!("WD: {wd_lbl}"),
                        theme::tone_hsla(wd_tone),
                    )),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child(if self.service_error.is_some() {
                        "Service pipe unreachable"
                    } else if self
                        .service_status
                        .as_ref()
                        .map(|s| s.wall_clock_tampered)
                        .unwrap_or(false)
                    {
                        "Clock Guard flagged offline jump"
                    } else {
                        "Kernel SCM & pipe active"
                    }),
            );

        if wide {
            h_flex()
                .w_full()
                .gap_3()
                .child(c1)
                .child(c2)
                .child(c3)
                .child(c4)
                .into_any_element()
        } else {
            v_flex()
                .w_full()
                .gap_3()
                .child(h_flex().w_full().gap_3().child(c1).child(c2))
                .child(h_flex().w_full().gap_3().child(c3).child(c4))
                .into_any_element()
        }
    }

    fn render_recent_activity_card(
        &self,
        bursts: &[OwnedActivityBurstGroup],
        filtered_count: usize,
        total_events: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let filter_opts = [
            ("act-flt-all", "All", ActivityFilter::All),
            ("act-flt-kills", "Apps", ActivityFilter::Kills),
            ("act-flt-wins", "Tabs & Windows", ActivityFilter::Windows),
        ];

        widgets::card()
            .p_5()
            .gap_3()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .flex_wrap()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(widgets::section_label("RECENT ACTIVITY"))
                            .child(widgets::status_tag(
                                format!("{filtered_count} / {total_events}"),
                                theme::text_secondary(),
                            )),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .flex_wrap()
                            .child(widgets::segmented_track().children(filter_opts.into_iter().map(
                                |(id, lbl, flt)| {
                                    widgets::segmented_button(
                                        id,
                                        lbl,
                                        self.activity_filter == flt,
                                        true,
                                    )
                                    .on_click(cx.listener(move |root, _, _, cx| {
                                        if root.activity_filter != flt {
                                            root.activity_filter = flt;
                                            root.rebuild_activity_cache(cx);
                                            cx.notify();
                                        }
                                    }))
                                },
                            )))
                            .child(
                                div().w(px(210.0)).child(
                                    Input::new(&self.activity_search_input).small().prefix(
                                        Icon::default()
                                            .path("icons/search.svg")
                                            .size(px(13.0))
                                            .text_color(theme::text_muted()),
                                    ),
                                ),
                            ),
                    ),
            )
            .when_some(self.activity_error.clone(), |this, err| {
                this.child(
                    widgets::inset_row()
                        .p_3()
                        .border_color(theme::with_alpha(theme::crimson(), 0.4))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::crimson())
                                .child(format!("Could not load activity log: {err}")),
                        ),
                )
            })
            .child(if bursts.is_empty() {
                widgets::empty_state(
                    "icons/activity.svg",
                    if total_events == 0 {
                        "No blocked events recorded yet"
                    } else {
                        "No matching activity entries"
                    },
                    if total_events == 0 {
                        "Process terminations and closed windows will appear here as rules enforce."
                    } else {
                        "Try switching filters or clearing the search box."
                    },
                )
                .into_any_element()
            } else {
                let shown_count = bursts.len().min(self.activity_display_limit);
                let remaining_groups = bursts.len().saturating_sub(shown_count);
                v_flex()
                    .w_full()
                    .gap_2()
                    .children(bursts.iter().take(shown_count).map(|group| {
                        let first = &self.activity_log[group.entry_indices[0]];
                        let count = group.entry_indices.len();
                        let is_burst = count > 1;
                        let is_expanded = self.expanded_bursts.contains(&group.key);
                        let is_kill = first.action.eq_ignore_ascii_case("kill");
                        let tone_color = if is_kill {
                            theme::crimson()
                        } else {
                            theme::amber()
                        };
                        let action_lbl = if is_kill { "APP KILLED" } else { "WINDOW CLOSED" };
                        let app_name = friendly_app_name(&first.exe);
                        let reason_text = friendly_reason(&first.reason);
                        let ts_text = friendly_timestamp(&first.timestamp);
                        let key_for_toggle = group.key.clone();

                        let row_entries: Vec<(u32, String, String)> = if is_burst && is_expanded {
                            group
                                .entry_indices
                                .iter()
                                .filter_map(|&idx| self.activity_log.get(idx))
                                .map(|e| {
                                    let detail = e
                                        .title
                                        .as_deref()
                                        .filter(|t| !t.trim().is_empty())
                                        .unwrap_or(&e.cmdline)
                                        .to_string();
                                    (e.pid, detail, friendly_timestamp(&e.timestamp))
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };

                        v_flex()
                            .w_full()
                            .relative()
                            .rounded(px(8.0))
                            .bg(theme::bg_control())
                            .border_1()
                            .border_color(theme::border_hairline())
                            .overflow_hidden()
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top_0()
                                    .bottom_0()
                                    .w(px(3.0))
                                    .bg(tone_color),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(format!("act-grp-{}", group.key).into()))
                                    .w_full()
                                    .pl_4()
                                    .pr_3p5()
                                    .py_2p5()
                                    .when(is_burst, |d| {
                                        d.cursor_pointer()
                                            .hover(|s| s.bg(theme::bg_control_hover()))
                                            .on_click(cx.listener(move |root, _, _, cx| {
                                                if root.expanded_bursts.contains(&key_for_toggle) {
                                                    root.expanded_bursts.remove(&key_for_toggle);
                                                } else {
                                                    root.expanded_bursts
                                                        .insert(key_for_toggle.clone());
                                                }
                                                cx.notify();
                                            }))
                                    })
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap_3()
                                            .child(
                                                v_flex()
                                                    .gap_0p5()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .child(
                                                        h_flex()
                                                            .items_center()
                                                            .gap_2()
                                                            .flex_wrap()
                                                            .child(
                                                                div()
                                                                    .text_sm()
                                                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                                    .text_color(theme::text_primary())
                                                                    .child(app_name),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .font_family(theme::font_mono())
                                                                    .text_color(theme::text_muted())
                                                                    .child(first.exe.clone()),
                                                            )
                                                            .when(!is_burst, |r| {
                                                                r.child(
                                                                    div()
                                                                        .text_xs()
                                                                        .font_family(theme::font_mono())
                                                                        .text_color(theme::text_muted())
                                                                        .child(format!("PID {}", first.pid)),
                                                                )
                                                            })
                                                            .when(is_burst, |r| {
                                                                r.child(widgets::status_tag(
                                                                    format!("{count}x"),
                                                                    theme::accent(),
                                                                ))
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(theme::text_secondary())
                                                            .truncate()
                                                            .child(reason_text),
                                                    )
                                                    .when_some(
                                                        first.title.clone().filter(|t| !t.trim().is_empty()),
                                                        |col, title| {
                                                            col.child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(theme::text_muted())
                                                                    .truncate()
                                                                    .child(format!("Window: {title}")),
                                                            )
                                                        },
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap_2p5()
                                                    .flex_shrink_0()
                                                    .child(widgets::status_tag(action_lbl, tone_color))
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_family(theme::font_mono())
                                                            .text_color(theme::text_muted())
                                                            .child(ts_text),
                                                    )
                                                    .when(is_burst, |r| {
                                                        r.child(
                                                            Icon::default()
                                                                .path(if is_expanded {
                                                                    "icons/chevron-up.svg"
                                                                } else {
                                                                    "icons/chevron-down.svg"
                                                                })
                                                                .size(px(14.0))
                                                                .text_color(theme::text_secondary()),
                                                        )
                                                    }),
                                            ),
                                    ),
                            )
                            .when(is_burst && is_expanded, move |card| {
                                card.child(
                                    v_flex()
                                        .w_full()
                                        .bg(theme::bg_canvas())
                                        .border_t_1()
                                        .border_color(theme::border_hairline())
                                        .px_3p5()
                                        .py_2()
                                        .gap_1p5()
                                        .children(row_entries.into_iter().map(|(pid, detail, ts)| {
                                            h_flex()
                                                .w_full()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .child(
                                                    h_flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .font_family(theme::font_mono())
                                                                .text_color(theme::text_secondary())
                                                                .child(format!("PID {pid}")),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(theme::text_muted())
                                                                .truncate()
                                                                .child(detail),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_family(theme::font_mono())
                                                        .text_color(theme::text_muted())
                                                        .child(ts),
                                                )
                                        })),
                                )
                            })
                    }))
                    .when(remaining_groups > 0, |col| {
                        col.child(
                            h_flex().w_full().justify_center().pt_1().child(
                                Button::new("activity-show-more-btn")
                                    .small()
                                    .label(format!("Show more ({remaining_groups} remaining)"))
                                    .on_click(cx.listener(|root, _, _, cx| {
                                        root.activity_display_limit =
                                            root.activity_display_limit.saturating_add(50);
                                        cx.notify();
                                    })),
                            ),
                        )
                    })
                    .into_any_element()
            })
    }

    fn render_rule_tester_drawer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let blocks = self.blocks();
        let editor_draft_name = self.editor.as_ref().map(|e| e.profile.name.clone());

        let selected_id = if self.dry_run_target_id == "__editor__" {
            editor_draft_name
                .as_ref()
                .map(|_| "__editor__".to_string())
                .or_else(|| blocks.first().map(|b| b.id.clone()))
        } else if !self.dry_run_target_id.is_empty() {
            blocks
                .iter()
                .find(|b| b.id == self.dry_run_target_id)
                .map(|b| b.id.clone())
                .or_else(|| blocks.first().map(|b| b.id.clone()))
        } else {
            blocks
                .first()
                .map(|b| b.id.clone())
                .or_else(|| editor_draft_name.as_ref().map(|_| "__editor__".to_string()))
        };

        let anim_id = ElementId::Name(format!("rule-tester-body-{}", self.tester_anim_gen).into());

        widgets::card()
            .p_5()
            .gap_3()
            .child(
                div()
                    .id("rule-tester-toggle-hdr")
                    .w_full()
                    .cursor_pointer()
                    .on_click(cx.listener(|root, _, _, cx| {
                        root.tester_open = !root.tester_open;
                        root.tester_anim_gen = root.tester_anim_gen.wrapping_add(1);
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Icon::default()
                                            .path("icons/terminal.svg")
                                            .size(px(15.0))
                                            .text_color(theme::accent()),
                                    )
                                    .child(widgets::section_label("RULE TESTER (DRY-RUN)"))
                                    .when_some(self.dry_run_profile_name.clone(), |r, pname| {
                                        r.child(widgets::status_tag(pname, theme::text_secondary()))
                                    }),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::text_muted())
                                            .child("Preview matched apps & windows without closing anything"),
                                    )
                                    .child(
                                        Icon::default()
                                            .path(if self.tester_open {
                                                "icons/chevron-up.svg"
                                            } else {
                                                "icons/chevron-down.svg"
                                            })
                                            .size(px(15.0))
                                            .text_color(theme::text_secondary()),
                                    ),
                            ),
                    ),
            )
            .when(self.tester_open, |card| {
                let run_target_id = selected_id.clone();
                card.child(
                    v_flex()
                        .w_full()
                        .gap_3()
                        .pt_2()
                        .border_t_1()
                        .border_color(theme::border_hairline())
                        .with_animation(
                            anim_id,
                            Animation::new(Duration::from_millis(180))
                                .with_easing(|t| cubic_bezier(0.2, 0.0, 0.0, 1.0)(t)),
                            |this, delta| this.opacity(delta),
                        )
                        // Profile selector row + Run button
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .flex_wrap()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .flex_wrap()
                                        .when_some(editor_draft_name, |row, ed_name| {
                                            let active = selected_id.as_deref() == Some("__editor__");
                                            row.child(
                                                widgets::segmented_button(
                                                    "dry-target-editor",
                                                    format!("Draft: {ed_name}"),
                                                    active,
                                                    true,
                                                )
                                                .on_click(cx.listener(
                                                    move |root, _, _, cx| {
                                                        root.dry_run_target_id =
                                                            "__editor__".to_string();
                                                        if let Some(p) = root
                                                            .editor
                                                            .as_ref()
                                                            .map(|e| e.profile.clone())
                                                        {
                                                            root.trigger_dry_run(&p);
                                                        }
                                                        cx.notify();
                                                    },
                                                )),
                                            )
                                        })
                                        .children(blocks.iter().map(|b| {
                                            let is_sel =
                                                selected_id.as_deref() == Some(b.id.as_str());
                                            let bid = b.id.clone();
                                            widgets::segmented_button(
                                                ElementId::Name(
                                                    format!("dry-target-{}", b.id).into(),
                                                ),
                                                b.name.clone(),
                                                is_sel,
                                                true,
                                            )
                                            .on_click(cx.listener(move |root, _, _, cx| {
                                                root.dry_run_target_id = bid.clone();
                                                if let Some(p) =
                                                    root.find_existing_block(&bid).cloned()
                                                {
                                                    root.trigger_dry_run(&p);
                                                }
                                                cx.notify();
                                            }))
                                        })),
                                )
                                .when_some(run_target_id, |row, target_id| {
                                    row.child(
                                        Button::new("dry-run-exec-btn")
                                            .primary()
                                            .small()
                                            .icon(
                                                Icon::default()
                                                    .path("icons/play.svg")
                                                    .size(px(12.0)),
                                            )
                                            .label("Run Dry-Run")
                                            .on_click(cx.listener(move |root, _, _, cx| {
                                                let profile = if target_id == "__editor__" {
                                                    root.editor
                                                        .as_ref()
                                                        .map(|e| e.profile.clone())
                                                } else {
                                                    root.find_existing_block(&target_id).cloned()
                                                };
                                                if let Some(p) = profile {
                                                    root.trigger_dry_run(&p);
                                                }
                                                cx.notify();
                                            })),
                                    )
                                }),
                        )
                        // Scan meta & dry-run results
                        .when_some(self.dry_run_scan_meta, |col, (procs, wins)| {
                            col.child(
                                div()
                                    .text_xs()
                                    .font_family(theme::font_mono())
                                    .text_color(theme::text_muted())
                                    .child(format!(
                                        "Scanned {procs} running processes & {wins} visible windows"
                                    )),
                            )
                        })
                        .child(match &self.dry_run_results {
                            None => widgets::inset_row()
                                .p_3()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .child("Select a block profile above and click Run Dry-Run."),
                                )
                                .into_any_element(),
                            Some(Err(err)) => widgets::inset_row()
                                .p_3()
                                .border_color(theme::with_alpha(theme::crimson(), 0.4))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::crimson())
                                        .child(err.clone()),
                                )
                                .into_any_element(),
                            Some(Ok(rows)) if rows.is_empty() => widgets::inset_row()
                                .p_3()
                                .border_color(theme::with_alpha(theme::emerald(), 0.35))
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Icon::default()
                                                .path("icons/circle-check.svg")
                                                .size(px(14.0))
                                                .text_color(theme::emerald()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::emerald())
                                                .child("No currently running processes or windows would be closed by this rule."),
                                        ),
                                )
                                .into_any_element(),
                            Some(Ok(rows)) => {
                                let shown = if self.dry_run_show_all {
                                    rows.len()
                                } else {
                                    rows.len().min(DRY_RUN_INITIAL_CAP)
                                };
                                let hidden = rows.len().saturating_sub(shown);
                                v_flex()
                                    .w_full()
                                    .gap_1p5()
                                    .children(rows.iter().take(shown).map(|row| match row {
                                        DryRunRow::Terminate {
                                            pid,
                                            exe,
                                            path,
                                            reason,
                                        } => widgets::inset_row()
                                            .px_3()
                                            .py_2()
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_2()
                                                    .child(
                                                        h_flex()
                                                            .items_center()
                                                            .gap_2()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .child(widgets::status_tag(
                                                                "WOULD TERMINATE",
                                                                theme::crimson(),
                                                            ))
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                                    .text_color(theme::text_primary())
                                                                    .child(exe.clone()),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(theme::text_secondary())
                                                                    .truncate()
                                                                    .child(format!(
                                                                        "{} ({})",
                                                                        friendly_reason(reason),
                                                                        path
                                                                    )),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_family(theme::font_mono())
                                                            .text_color(theme::text_muted())
                                                            .child(format!("PID {pid}")),
                                                    ),
                                            ),
                                        DryRunRow::CloseWindow {
                                            hwnd,
                                            pid,
                                            title,
                                            reason,
                                        } => widgets::inset_row()
                                            .px_3()
                                            .py_2()
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_2()
                                                    .child(
                                                        h_flex()
                                                            .items_center()
                                                            .gap_2()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .child(widgets::status_tag(
                                                                "WOULD CLOSE WINDOW",
                                                                theme::amber(),
                                                            ))
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                                    .text_color(theme::text_primary())
                                                                    .truncate()
                                                                    .child(title.clone()),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(theme::text_secondary())
                                                                    .truncate()
                                                                    .child(friendly_reason(reason)),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_family(theme::font_mono())
                                                            .text_color(theme::text_muted())
                                                            .child(format!("HWND 0x{hwnd:X} · PID {pid}")),
                                                    ),
                                            ),
                                    }))
                                    .when(hidden > 0, |col| {
                                        col.child(
                                            h_flex().w_full().justify_center().pt_1().child(
                                                Button::new("dry-run-show-all-btn")
                                                    .small()
                                                    .label(format!("Show all {} matches", rows.len()))
                                                    .on_click(cx.listener(|root, _, _, cx| {
                                                        root.dry_run_show_all = true;
                                                        cx.notify();
                                                    })),
                                            ),
                                        )
                                    })
                                    .into_any_element()
                            }
                        }),
                )
            })
    }
}
