use chrono::Utc;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{h_flex, v_flex, Disableable as _, Icon, Sizable as _};
use gpui_kit::{div, prelude::FluentBuilder as _, px, uniform_list, Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _};
use shared::schema::{AllowedBrowser, BlockRule, ExemptRenderer};
use crate::core::guards::UiImmutabilityGuards;
use crate::core::presets::{merge_exes, APP_CATEGORY_PACKS};
use crate::theme;
use crate::ui::shell::DeadboltRoot;
use crate::ui::widgets;
use super::{AppPackBypass, AppPackChat, AppPackLaunchers, LOCKED_TOOLTIP};

impl DeadboltRoot {
    pub(super) fn render_editor_apps_tab(
        &self,
        locked: bool,
        existing_rule: Option<&BlockRule>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(ed) = &self.editor else {
            return div().into_any_element();
        };
        let custom_exe_val = self.custom_exe_input.read(cx).value().trim().to_string();
        let custom_title_val = self.custom_title_input.read(cx).value().trim().to_string();
        let custom_exempt_val = self.custom_exempt_input.read(cx).value().trim().to_string();

        let filtered_count = self.cached_filtered_app_indices.len();

        let custom_exes: Vec<String> = ed
            .profile
            .rule
            .blocked_exes
            .iter()
            .filter(|exe| {
                !self
                    .discovered_exes_lower
                    .contains(&exe.to_ascii_lowercase())
            })
            .cloned()
            .collect();

        let was_pip = existing_rule.map(|r| r.block_pip).unwrap_or(false);
        let can_toggle_pip = UiImmutabilityGuards::can_toggle_block_pip(
            locked,
            was_pip,
            !ed.profile.rule.block_pip,
        );

        v_flex()
            .w_full()
            .gap_3()
            .on_action(cx.listener(|root, _: &AppPackLaunchers, _, cx| {
                if let Some(ed) = &mut root.editor {
                    merge_exes(&mut ed.profile.rule.blocked_exes, APP_CATEGORY_PACKS[0].exes);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|root, _: &AppPackChat, _, cx| {
                if let Some(ed) = &mut root.editor {
                    merge_exes(&mut ed.profile.rule.blocked_exes, APP_CATEGORY_PACKS[1].exes);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|root, _: &AppPackBypass, _, cx| {
                if let Some(ed) = &mut root.editor {
                    merge_exes(&mut ed.profile.rule.blocked_exes, APP_CATEGORY_PACKS[2].exes);
                    cx.notify();
                }
            }))
            // Filter toolbar
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2p5()
                    .flex_wrap()
                    .child(
                        div().w(px(220.0)).child(
                            Input::new(&self.app_search_input).small().prefix(
                                Icon::default()
                                    .path("icons/search.svg")
                                    .size(px(14.0))
                                    .text_color(theme::text_muted()),
                            ),
                        ),
                    )
                    .child(
                        Switch::new("apps-running-only")
                            .checked(self.apps_running_only)
                            .label("Running only")
                            .on_change(cx.listener(|root, v, _, cx| {
                                root.apps_running_only = *v;
                                root.rebuild_app_cache(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("apps-rescan-btn")
                            .small()
                            .disabled(self.apps_scanning || self.startup_scanning)
                            .icon(
                                Icon::default()
                                    .path("icons/refresh-cw.svg")
                                    .size(px(13.0)),
                            )
                            .label(if self.apps_scanning || self.startup_scanning {
                                "Scanning..."
                            } else {
                                "Rescan"
                            })
                            .on_click(cx.listener(|root, _, _, cx| {
                                root.start_apps_rescan();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("apps-add-pack-btn")
                            .small()
                            .label("+ Add Pack")
                            .icon(
                                Icon::default()
                                    .path("icons/chevron-down.svg")
                                    .size(px(12.0)),
                            )
                            .dropdown_menu(|menu, _, _| {
                                menu.menu(APP_CATEGORY_PACKS[0].label, Box::new(AppPackLaunchers))
                                    .menu(APP_CATEGORY_PACKS[1].label, Box::new(AppPackChat))
                                    .menu(APP_CATEGORY_PACKS[2].label, Box::new(AppPackBypass))
                            }),
                    ),
            )
            // Dedicated virtualized app-picker container (>= 45% of panel height -> 320px)
            .child(
                widgets::inset_row()
                    .id("apps-picker-scroll")
                    .relative()
                    .w_full()
                    .h(px(320.0))
                    .min_h(px(300.0))
                    .p_2p5()
                    .child(
                        if (self.startup_scanning || self.apps_scanning)
                            && self.discovered_apps.is_empty()
                        {
                            div()
                                .p_3()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Scanning running & Start Menu applications...")
                                .into_any_element()
                        } else if filtered_count == 0 {
                            div()
                                .p_3()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("No matching applications discovered.")
                                .into_any_element()
                        } else {
                            div()
                                .relative()
                                .size_full()
                                .child(
                                    uniform_list(
                                        "apps-picker-list",
                                        filtered_count,
                                        cx.processor(|root, range: std::ops::Range<usize>, _window, cx| {
                                            let now_u = Utc::now();
                                            let Some(ed) = root.editor.as_ref() else {
                                                return Vec::new();
                                            };
                                            let existing_b =
                                                root.find_existing_block(&ed.profile.id);
                                            let is_locked = existing_b
                                                .map(|b| b.is_locked_at(now_u))
                                                .unwrap_or(false);
                                            let ex_rule = existing_b.map(|b| &b.rule);

                                            range
                                                .filter_map(|pos| {
                                                    let app_idx = *root
                                                        .cached_filtered_app_indices
                                                        .get(pos)?;
                                                    let app = root.discovered_apps.get(app_idx)?;
                                                    let is_running = app.source.contains("Running");
                                                    let checked = ed
                                                        .profile
                                                        .rule
                                                        .blocked_exes
                                                        .iter()
                                                        .any(|e| {
                                                            e.eq_ignore_ascii_case(&app.exe)
                                                        });
                                                    let can_uncheck =
                                                        UiImmutabilityGuards::can_remove_blocked_exe(
                                                            is_locked,
                                                            ex_rule,
                                                            &app.exe,
                                                        );
                                                    let enabled = !checked || can_uncheck;
                                                    let exe_clone = app.exe.clone();

                                                    Some(
                                                        h_flex()
                                                            .w_full()
                                                            .h(px(34.0))
                                                            .items_center()
                                                            .justify_between()
                                                            .px_2p5()
                                                            .pr_4()
                                                            .rounded(px(6.0))
                                                            .hover(|s| {
                                                                s.bg(theme::bg_control_hover())
                                                            })
                                                            .child(
                                                                h_flex()
                                                                    .items_center()
                                                                    .gap_2()
                                                                    .min_w_0()
                                                                    .child({
                                                                        let cb = Checkbox::new(
                                                                            ElementId::Name(
                                                                                format!(
                                                                                    "app-chk-{}",
                                                                                    app.exe
                                                                                )
                                                                                .into(),
                                                                            ),
                                                                        )
                                                                        .checked(checked)
                                                                        .disabled(!enabled)
                                                                        .label(
                                                                            app.display_name
                                                                                .clone(),
                                                                        )
                                                                        .on_click(cx.listener(
                                                                            move |root, next, _, cx| {
                                                                                if let Some(ed) =
                                                                                    &mut root.editor
                                                                                {
                                                                                    if *next {
                                                                                        if !ed
                                                                                            .profile
                                                                                            .rule
                                                                                            .blocked_exes
                                                                                            .iter()
                                                                                            .any(|e| {
                                                                                                e.eq_ignore_ascii_case(
                                                                                                    &exe_clone,
                                                                                                )
                                                                                            })
                                                                                        {
                                                                                            ed.profile
                                                                                                .rule
                                                                                                .blocked_exes
                                                                                                .push(
                                                                                                    exe_clone.clone(),
                                                                                                );
                                                                                        }
                                                                                    } else if can_uncheck {
                                                                                        ed.profile
                                                                                            .rule
                                                                                            .blocked_exes
                                                                                            .retain(|e| {
                                                                                                !e.eq_ignore_ascii_case(
                                                                                                    &exe_clone,
                                                                                                )
                                                                                            });
                                                                                    }
                                                                                    cx.notify();
                                                                                }
                                                                            },
                                                                        ));
                                                                        if !enabled {
                                                                            cb.tooltip(
                                                                                LOCKED_TOOLTIP,
                                                                            )
                                                                        } else {
                                                                            cb
                                                                        }
                                                                    })
                                                                    .child(
                                                                        div()
                                                                            .font_family(
                                                                                theme::font_mono(),
                                                                            )
                                                                            .text_xs()
                                                                            .text_color(
                                                                                theme::text_muted(),
                                                                            )
                                                                            .truncate()
                                                                            .child(app.exe.clone()),
                                                                    ),
                                                            )
                                                            .when(is_running, |row| {
                                                                row.child(widgets::status_tag(
                                                                    "RUNNING",
                                                                    theme::emerald(),
                                                                ))
                                                            }),
                                                    )
                                                })
                                                .collect()
                                        }),
                                    )
                                    .size_full()
                                    .track_scroll(&self.apps_scroll_handle),
                                )
                                .child(Scrollbar::vertical(&self.apps_scroll_handle))
                                .into_any_element()
                        },
                    ),
            )
            // Custom exe input
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_secondary())
                            .child("Custom executable"),
                    )
                    .child(
                        div()
                            .w(px(210.0))
                            .child(Input::new(&self.custom_exe_input).small()),
                    )
                    .child(
                        Button::new("apps-add-custom-exe")
                            .small()
                            .disabled(custom_exe_val.is_empty())
                            .label("Add")
                            .on_click(cx.listener(|root, _, window, cx| {
                                let exe = root.custom_exe_input.read(cx).value().trim().to_string();
                                if !exe.is_empty() {
                                    if let Some(ed) = &mut root.editor {
                                        if !ed
                                            .profile
                                            .rule
                                            .blocked_exes
                                            .iter()
                                            .any(|e| e.eq_ignore_ascii_case(&exe))
                                        {
                                            ed.profile.rule.blocked_exes.push(exe);
                                        }
                                    }
                                    root.custom_exe_input
                                        .update(cx, |s, cx| s.set_value("", window, cx));
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .when(!custom_exes.is_empty(), |this| {
                this.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_1p5()
                        .flex_wrap()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Added:"),
                        )
                        .children(custom_exes.into_iter().map(|exe| {
                            let can_rm = UiImmutabilityGuards::can_remove_blocked_exe(
                                locked,
                                existing_rule,
                                &exe,
                            );
                            let exe_rm = exe.clone();
                            let btn = Button::new(ElementId::Name(
                                format!("rm-custom-exe-{exe}").into(),
                            ))
                            .xsmall()
                            .disabled(!can_rm)
                            .label(if can_rm { format!("{exe} ×") } else { exe })
                            .on_click(cx.listener(move |root, _, _, cx| {
                                if let Some(ed) = &mut root.editor {
                                    ed.profile
                                        .rule
                                        .blocked_exes
                                        .retain(|e| !e.eq_ignore_ascii_case(&exe_rm));
                                    cx.notify();
                                }
                            }));
                            if !can_rm {
                                btn.tooltip(LOCKED_TOOLTIP)
                            } else {
                                btn
                            }
                        })),
                )
            })
            // Side-by-side Window Titles & Allowed Browsers cards (responsive wrap)
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_3()
                    .flex_wrap()
                    // Window Titles card
                    .child(
                        widgets::inset_row()
                            .flex_1()
                            .min_w(px(260.0))
                            .p_3p5()
                            .child(
                                v_flex()
                                    .w_full()
                                    .gap_2p5()
                                    .child(widgets::section_label("WINDOW TITLES"))
                                    .children(
                                        ed.profile.rule.blocked_window_titles.iter().enumerate().map(
                                            |(idx, title)| {
                                                let can_rm =
                                                    UiImmutabilityGuards::can_remove_window_title(
                                                        locked,
                                                        existing_rule,
                                                        title,
                                                    );
                                                let btn = Button::new(ElementId::Name(
                                                    format!("rm-title-{idx}").into(),
                                                ))
                                                .ghost()
                                                .xsmall()
                                                .disabled(!can_rm)
                                                .icon(
                                                    Icon::default()
                                                        .path("icons/x.svg")
                                                        .size(px(12.0)),
                                                )
                                                .on_click(cx.listener(move |root, _, _, cx| {
                                                    if let Some(ed) = &mut root.editor {
                                                        if idx
                                                            < ed.profile
                                                                .rule
                                                                .blocked_window_titles
                                                                .len()
                                                        {
                                                            ed.profile
                                                                .rule
                                                                .blocked_window_titles
                                                                .remove(idx);
                                                            cx.notify();
                                                        }
                                                    }
                                                }));
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .justify_between()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(theme::text_primary())
                                                            .child(title.clone()),
                                                    )
                                                    .child(if !can_rm {
                                                        btn.tooltip(LOCKED_TOOLTIP)
                                                    } else {
                                                        btn
                                                    })
                                            },
                                        ),
                                    )
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap_2()
                                            .child(
                                                div().flex_1().child(
                                                    Input::new(&self.custom_title_input).small(),
                                                ),
                                            )
                                            .child(
                                                Button::new("add-win-title")
                                                    .small()
                                                    .disabled(custom_title_val.is_empty())
                                                    .label("Add")
                                                    .on_click(cx.listener(|root, _, window, cx| {
                                                        let t = root
                                                            .custom_title_input
                                                            .read(cx)
                                                            .value()
                                                            .trim()
                                                            .to_string();
                                                        if !t.is_empty() {
                                                            if let Some(ed) = &mut root.editor {
                                                                ed.profile
                                                                    .rule
                                                                    .blocked_window_titles
                                                                    .push(t);
                                                            }
                                                            root.custom_title_input.update(
                                                                cx,
                                                                |s, cx| s.set_value("", window, cx),
                                                            );
                                                            cx.notify();
                                                        }
                                                    })),
                                            ),
                                    ),
                            ),
                    )
                    // Allowed Browsers card
                    .child(
                        widgets::inset_row()
                            .flex_1()
                            .min_w(px(260.0))
                            .p_3p5()
                            .child(
                                v_flex()
                                    .w_full()
                                    .gap_2p5()
                                    .child(widgets::section_label("ALLOWED BROWSERS"))
                                    .children(self.installed_browsers.iter().map(|b| {
                                        let allowed = ed
                                            .profile
                                            .rule
                                            .allowed_browsers
                                            .iter()
                                            .any(|ab| ab.exe.eq_ignore_ascii_case(&b.exe));
                                        let can_add = UiImmutabilityGuards::can_add_allowed_browser(
                                            locked,
                                            existing_rule,
                                            &b.exe,
                                        );
                                        let enabled = allowed || can_add;
                                        let b_clone = b.clone();
                                        let cb = Checkbox::new(ElementId::Name(
                                            format!("allow-br-{}", b.exe).into(),
                                        ))
                                        .checked(allowed)
                                        .disabled(!enabled)
                                        .label(b.display_name.clone())
                                        .on_click(cx.listener(move |root, next, _, cx| {
                                            if let Some(ed) = &mut root.editor {
                                                if *next {
                                                    if !ed
                                                        .profile
                                                        .rule
                                                        .allowed_browsers
                                                        .iter()
                                                        .any(|ab| {
                                                            ab.exe.eq_ignore_ascii_case(
                                                                &b_clone.exe,
                                                            )
                                                        })
                                                    {
                                                        ed.profile.rule.allowed_browsers.push(
                                                            AllowedBrowser {
                                                                exe: b_clone.exe.clone(),
                                                                engine: b_clone.engine,
                                                                allowed_user_data_dirs: vec![],
                                                            },
                                                        );
                                                    }
                                                } else {
                                                    ed.profile.rule.allowed_browsers.retain(|ab| {
                                                        !ab.exe.eq_ignore_ascii_case(&b_clone.exe)
                                                    });
                                                }
                                                cx.notify();
                                            }
                                        }));
                                        if !enabled {
                                            cb.tooltip(LOCKED_TOOLTIP)
                                        } else {
                                            cb
                                        }
                                    }))
                                    .child(div().h(px(1.0)).bg(theme::border_hairline()))
                                    .child({
                                        let pip_enabled =
                                            !ed.profile.rule.block_pip || can_toggle_pip;
                                        let sw = Switch::new("ed-block-pip")
                                            .checked(ed.profile.rule.block_pip)
                                            .disabled(!pip_enabled)
                                            .label("Block Picture-in-Picture")
                                            .on_change(cx.listener(|root, next, _, cx| {
                                                if let Some(ed) = &mut root.editor {
                                                    ed.profile.rule.block_pip = *next;
                                                    cx.notify();
                                                }
                                            }));
                                        if !pip_enabled {
                                            sw.tooltip(LOCKED_TOOLTIP)
                                        } else {
                                            sw
                                        }
                                    })
                                    .child(div().h(px(1.0)).bg(theme::border_hairline()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::text_secondary())
                                            .child("Exempt helper apps"),
                                    )
                                    .children(ed.profile.rule.exempt_renderer_exes.iter().enumerate().map(
                                        |(idx, ex)| {
                                            h_flex()
                                                .w_full()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .font_family(theme::font_mono())
                                                        .text_xs()
                                                        .text_color(theme::text_primary())
                                                        .child(ex.exe.clone()),
                                                )
                                                .child(
                                                    Button::new(ElementId::Name(
                                                        format!("rm-exempt-{idx}").into(),
                                                    ))
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(
                                                        Icon::default()
                                                            .path("icons/x.svg")
                                                            .size(px(12.0)),
                                                    )
                                                    .on_click(cx.listener(move |root, _, _, cx| {
                                                        if let Some(ed) = &mut root.editor {
                                                            if idx
                                                                < ed.profile
                                                                    .rule
                                                                    .exempt_renderer_exes
                                                                    .len()
                                                            {
                                                                ed.profile
                                                                    .rule
                                                                    .exempt_renderer_exes
                                                                    .remove(idx);
                                                                cx.notify();
                                                            }
                                                        }
                                                    })),
                                                )
                                        },
                                    ))
                                    .child({
                                        let can_add_ex =
                                            UiImmutabilityGuards::can_add_exempt_renderer(
                                                locked,
                                                existing_rule,
                                                &custom_exempt_val,
                                            );
                                        let btn = Button::new("add-exempt-btn")
                                            .small()
                                            .disabled(!can_add_ex || custom_exempt_val.is_empty())
                                            .label("Exempt")
                                            .on_click(cx.listener(|root, _, window, cx| {
                                                let exe = root
                                                    .custom_exempt_input
                                                    .read(cx)
                                                    .value()
                                                    .trim()
                                                    .to_string();
                                                if !exe.is_empty() {
                                                    if let Some(ed) = &mut root.editor {
                                                        ed.profile.rule.exempt_renderer_exes.push(
                                                            ExemptRenderer {
                                                                exe,
                                                                original_filename: None,
                                                                path_contains: None,
                                                            },
                                                        );
                                                    }
                                                    root.custom_exempt_input.update(cx, |s, cx| {
                                                        s.set_value("", window, cx)
                                                    });
                                                    cx.notify();
                                                }
                                            }));
                                        h_flex()
                                            .w_full()
                                            .gap_2()
                                            .child(
                                                div().flex_1().child(
                                                    Input::new(&self.custom_exempt_input).small(),
                                                ),
                                            )
                                            .child(if !can_add_ex {
                                                btn.tooltip(LOCKED_TOOLTIP)
                                            } else {
                                                btn
                                            })
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

}
