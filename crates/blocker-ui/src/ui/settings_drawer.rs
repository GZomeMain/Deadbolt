use std::time::Duration;

use gpui_kit::component::animation::cubic_bezier;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{h_flex, v_flex, Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    div, prelude::FluentBuilder as _, px, Animation, AnimationExt as _, Context, ElementId,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window,
};

use crate::core::activity::svc_state_label;
use crate::core::diagnostics::{set_autostart_enabled, WinRegistryStore};
use crate::core::prefs::{format_zoom_pct, ZOOM_PRESETS};
use crate::core::updater::{self, can_install_update, CURRENT_VERSION};
use crate::theme;
use crate::ui::shell::DeadboltRoot;
use crate::ui::widgets;

impl DeadboltRoot {
    pub fn render_settings_drawer(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.settings_open {
            return None;
        }

        let anim_id =
            ElementId::Name(format!("settings-drawer-{}", self.settings_anim_gen).into());
        let (svc_lbl, svc_tone) = svc_state_label(self.diagnostics.svc_state);
        let (wd_lbl, wd_tone) = svc_state_label(self.diagnostics.watchdog_state);
        let pipe_ok = self.service_error.is_none() && self.service_status.is_some();

        Some(
            div()
                .id("settings-drawer-backdrop")
                .absolute()
                .top(px(48.0))
                .left_0()
                .right_0()
                .bottom_0()
                .bg(gpui_kit::rgba(0x00000088))
                .flex()
                .justify_end()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|root, _, _, cx| {
                        root.settings_open = false;
                        cx.notify();
                    }),
                )
                .child(
                    v_flex()
                        .id("settings-drawer-panel")
                        .w(px(368.0))
                        .h_full()
                        .bg(theme::bg_card())
                        .border_l_1()
                        .border_color(theme::border_subtle())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .with_animation(
                            anim_id,
                            Animation::new(Duration::from_millis(190))
                                .with_easing(|t| cubic_bezier(0.2, 0.0, 0.0, 1.0)(t)),
                            |this, delta| {
                                let tx = (1.0 - delta) * 32.0;
                                this.opacity(delta).ml(px(tx))
                            },
                        )
                        // Drawer Header
                        .child(
                            h_flex()
                                .w_full()
                                .px_5()
                                .py_4()
                                .items_center()
                                .justify_between()
                                .border_b_1()
                                .border_color(theme::border_hairline())
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Icon::default()
                                                .path("icons/settings.svg")
                                                .size(px(16.0))
                                                .text_color(theme::accent()),
                                        )
                                        .child(
                                            div()
                                                .text_base()
                                                .font_weight(gpui_kit::FontWeight::BOLD)
                                                .text_color(theme::text_primary())
                                                .child("Settings"),
                                        ),
                                )
                                .child(
                                    Button::new("settings-close-btn")
                                        .ghost()
                                        .xsmall()
                                        .icon(Icon::default().path("icons/x.svg").size(px(14.0)))
                                        .on_click(cx.listener(|root, _, _, cx| {
                                            root.settings_open = false;
                                            cx.notify();
                                        })),
                                ),
                        )
                        // Scrollable Body
                        .child(
                            div()
                                .id("settings-drawer-scroll")
                                .flex_1()
                                .w_full()
                                .overflow_y_scrollbar()
                                .child(
                                    v_flex()
                                        .w_full()
                                        .p_5()
                                        .gap_5()
                                        // DISPLAY (Zoom)
                                        .child(
                                            v_flex()
                                                .w_full()
                                                .gap_2p5()
                                                .child(
                                                    h_flex()
                                                        .w_full()
                                                        .items_center()
                                                        .justify_between()
                                                        .child(widgets::section_label("DISPLAY"))
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .font_family(theme::font_mono())
                                                                .text_color(theme::text_secondary())
                                                                .child(format_zoom_pct(
                                                                    self.prefs.zoom_factor,
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    widgets::segmented_track().w_full().children(
                                                        ZOOM_PRESETS.into_iter().map(|z| {
                                                            let active =
                                                                (self.prefs.zoom_factor - z).abs()
                                                                    < 0.03;
                                                            let lbl = format_zoom_pct(z);
                                                            widgets::segmented_button(
                                                                ElementId::Name(
                                                                    format!("zoom-{lbl}").into(),
                                                                ),
                                                                lbl,
                                                                active,
                                                                true,
                                                            )
                                                            .flex_1()
                                                            .on_click(cx.listener(
                                                                move |root, _, window, cx| {
                                                                    root.prefs.zoom_factor = z;
                                                                    root.prefs.save();
                                                                    theme::apply_zoom(window, z);
                                                                    cx.notify();
                                                                },
                                                            ))
                                                        }),
                                                    ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme::text_muted())
                                                        .child("Shortcuts: Ctrl + / Ctrl - / Ctrl 0"),
                                                ),
                                        )
                                        // BEHAVIOR
                                        .child(
                                            v_flex()
                                                .w_full()
                                                .gap_2()
                                                .child(widgets::section_label("BEHAVIOR"))
                                                .child(
                                                    widgets::inset_row()
                                                        .px_3p5()
                                                        .py_2p5()
                                                        .child(
                                                            Switch::new("set-minimize-tray")
                                                                .checked(self.prefs.minimize_to_tray)
                                                                .label("Minimize to tray on close")
                                                                .on_change(cx.listener(
                                                                    |root, v: &bool, _, cx| {
                                                                        root.prefs.minimize_to_tray =
                                                                            *v;
                                                                        root.prefs.save();
                                                                        cx.notify();
                                                                    },
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    widgets::inset_row()
                                                        .px_3p5()
                                                        .py_2p5()
                                                        .child(
                                                            Switch::new("set-notify-alerts")
                                                                .checked(
                                                                    self.prefs
                                                                        .notify_phase_and_expiry,
                                                                )
                                                                .label("Lock & break notifications")
                                                                .on_change(cx.listener(
                                                                    |root, v: &bool, _, cx| {
                                                                        root.prefs
                                                                            .notify_phase_and_expiry =
                                                                            *v;
                                                                        root.prefs.save();
                                                                        cx.notify();
                                                                    },
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    widgets::inset_row()
                                                        .px_3p5()
                                                        .py_2p5()
                                                        .child(
                                                            Switch::new("set-sound-alerts")
                                                                .checked(self.prefs.sound_alerts)
                                                                .label("Alert sounds")
                                                                .on_change(cx.listener(
                                                                    |root, v: &bool, _, cx| {
                                                                        root.prefs.sound_alerts = *v;
                                                                        root.prefs.save();
                                                                        cx.notify();
                                                                    },
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    widgets::inset_row()
                                                        .px_3p5()
                                                        .py_2p5()
                                                        .child(
                                                            Switch::new("set-autostart")
                                                                .checked(
                                                                    self.diagnostics
                                                                        .autostart_enabled,
                                                                )
                                                                .label("Launch minimized at login")
                                                                .on_change(cx.listener(
                                                                    |root, v: &bool, _, cx| {
                                                                        let enable = *v;
                                                                        match std::env::current_exe() {
                                                                            Ok(exe) => {
                                                                                match set_autostart_enabled(
                                                                                    &WinRegistryStore,
                                                                                    enable,
                                                                                    &exe,
                                                                                ) {
                                                                                    Ok(()) => {
                                                                                        root.diagnostics.autostart_enabled = enable;
                                                                                        root.push_toast(
                                                                                            "Startup Updated",
                                                                                            if enable {
                                                                                                "Deadbolt will start minimized at login."
                                                                                            } else {
                                                                                                "Removed Deadbolt from login startup."
                                                                                            },
                                                                                            false,
                                                                                            cx,
                                                                                        );
                                                                                    }
                                                                                    Err(e) => {
                                                                                        root.push_toast(
                                                                                            "Startup Error",
                                                                                            e,
                                                                                            true,
                                                                                            cx,
                                                                                        );
                                                                                    }
                                                                                }
                                                                            }
                                                                            Err(e) => {
                                                                                root.push_toast(
                                                                                    "Startup Error",
                                                                                    e.to_string(),
                                                                                    true,
                                                                                    cx,
                                                                                );
                                                                            }
                                                                        }
                                                                        cx.notify();
                                                                    },
                                                                )),
                                                        ),
                                                ),
                                        )
                                        // SYSTEM
                                        .child(
                                            v_flex()
                                                .w_full()
                                                .gap_2()
                                                .child(widgets::section_label("SYSTEM"))
                                                .child(
                                                    widgets::inset_row()
                                                        .px_3p5()
                                                        .py_1()
                                                        .child(
                                                            v_flex()
                                                                .w_full()
                                                                .child(widgets::key_value_row(
                                                                    "BlockerSvc",
                                                                    widgets::status_tag(
                                                                        svc_lbl,
                                                                        theme::tone_hsla(svc_tone),
                                                                    ),
                                                                    false,
                                                                ))
                                                                .child(widgets::key_value_row(
                                                                    "Watchdog",
                                                                    widgets::status_tag(
                                                                        wd_lbl,
                                                                        theme::tone_hsla(wd_tone),
                                                                    ),
                                                                    true,
                                                                ))
                                                                .child(widgets::key_value_row(
                                                                    "Admin Pipe",
                                                                    widgets::status_tag(
                                                                        if pipe_ok {
                                                                            "Connected"
                                                                        } else {
                                                                            "Offline"
                                                                        },
                                                                        if pipe_ok {
                                                                            theme::emerald()
                                                                        } else {
                                                                            theme::crimson()
                                                                        },
                                                                    ),
                                                                    true,
                                                                )),
                                                        ),
                                                ),
                                        )
                                        // UPDATES & APP
                                        .child(
                                            v_flex()
                                                .w_full()
                                                .gap_2p5()
                                                .child(
                                                    h_flex()
                                                        .w_full()
                                                        .items_center()
                                                        .justify_between()
                                                        .child(widgets::section_label("UPDATES"))
                                                        .child(widgets::status_tag(
                                                            format!("v{CURRENT_VERSION}"),
                                                            theme::text_secondary(),
                                                        )),
                                                )
                                                .child(
                                                    h_flex()
                                                        .w_full()
                                                        .gap_2()
                                                        .child(
                                                            Button::new("set-check-updates")
                                                                .small()
                                                                .flex_1()
                                                                .disabled(self.update_checking)
                                                                .icon(
                                                                    Icon::default()
                                                                        .path("icons/refresh-cw.svg")
                                                                        .size(px(13.0)),
                                                                )
                                                                .label(if self.update_checking {
                                                                    "Checking..."
                                                                } else {
                                                                    "Check for Updates"
                                                                })
                                                                .on_click(cx.listener(
                                                                    |root, _, _, cx| {
                                                                        root.trigger_update_check();
                                                                        cx.notify();
                                                                    },
                                                                )),
                                                        )
                                                        .when_some(
                                                            self.available_update.clone(),
                                                            |row, rel| {
                                                                row.child(
                                                                    Button::new("set-open-update")
                                                                        .primary()
                                                                        .small()
                                                                        .label(format!(
                                                                            "Update v{}",
                                                                            rel.version
                                                                        ))
                                                                        .on_click(cx.listener(
                                                                            move |root, _, _, cx| {
                                                                                root.update_install_error = None;
                                                                                root.update_modal = Some(rel.clone());
                                                                                root.settings_open = false;
                                                                                cx.notify();
                                                                            },
                                                                        )),
                                                                )
                                                            },
                                                        ),
                                                )
                                                .when_some(
                                                    self.update_status_msg.clone(),
                                                    |col, msg| {
                                                        col.child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(theme::text_muted())
                                                                .child(msg),
                                                        )
                                                    },
                                                ),
                                        ),
                                ),
                        )
                        // Footer with Quit
                        .child(
                            h_flex()
                                .w_full()
                                .px_5()
                                .py_3p5()
                                .items_center()
                                .justify_between()
                                .border_t_1()
                                .border_color(theme::border_hairline())
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .child("BlockerSvc stays active in the background"),
                                )
                                .child(
                                    Button::new("settings-quit-btn")
                                        .danger()
                                        .xsmall()
                                        .label("Quit UI")
                                        .on_click(cx.listener(|root, _, _, cx| {
                                            root.allow_exit = true;
                                            root.tray.shutdown();
                                            cx.quit();
                                        })),
                                ),
                        ),
                ),
        )
    }

    pub fn render_update_modal(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let rel = self.update_modal.as_ref()?.clone();
        let locked = self
            .service_status
            .as_ref()
            .map(|s| s.locked)
            .unwrap_or(false);
        let can_install = can_install_update(locked) && rel.installer_asset.is_some();

        Some(
            div()
                .id("update-modal-backdrop")
                .absolute()
                .top(px(48.0))
                .left_0()
                .right_0()
                .bottom_0()
                .p_4()
                .bg(gpui_kit::rgba(0x00000099))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|root, _, _, cx| {
                        if !root.update_installing {
                            root.update_modal = None;
                            cx.notify();
                        }
                    }),
                )
                .child(
                    widgets::card()
                        .id("update-modal-card")
                        .w(px(480.0))
                        .max_w(px(520.0))
                        .p_5()
                        .gap_4()
                        .border_color(theme::border_subtle())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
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
                                                .path("icons/download.svg")
                                                .size(px(16.0))
                                                .text_color(theme::accent()),
                                        )
                                        .child(
                                            div()
                                                .text_base()
                                                .font_weight(gpui_kit::FontWeight::BOLD)
                                                .text_color(theme::text_primary())
                                                .child(format!(
                                                    "Deadbolt {} Available",
                                                    rel.tag_name
                                                )),
                                        ),
                                )
                                .child(
                                    Button::new("update-modal-close")
                                        .ghost()
                                        .xsmall()
                                        .disabled(self.update_installing)
                                        .icon(Icon::default().path("icons/x.svg").size(px(14.0)))
                                        .on_click(cx.listener(|root, _, _, cx| {
                                            root.update_modal = None;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            widgets::inset_row()
                                .p_3()
                                .max_h(px(200.0))
                                .overflow_y_scrollbar()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_secondary())
                                        .child(if rel.notes.trim().is_empty() {
                                            "No release notes provided.".to_string()
                                        } else {
                                            rel.notes.clone()
                                        }),
                                ),
                        )
                        .when_some(self.update_install_error.clone(), |col, err| {
                            col.child(
                                widgets::inset_row()
                                    .p_2p5()
                                    .border_color(theme::with_alpha(theme::crimson(), 0.4))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::crimson())
                                            .child(err),
                                    ),
                            )
                        })
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    Button::new("update-skip-btn")
                                        .ghost()
                                        .small()
                                        .disabled(self.update_installing)
                                        .label("Skip Version")
                                        .on_click(cx.listener({
                                            let ver = rel.version.clone();
                                            move |root, _, _, cx| {
                                                root.prefs.skipped_version = Some(ver.clone());
                                                root.prefs.save();
                                                root.available_update = None;
                                                root.update_modal = None;
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .when(!rel.html_url.is_empty(), |row| {
                                            let url = rel.html_url.clone();
                                            row.child(
                                                Button::new("update-open-github")
                                                    .small()
                                                    .icon(
                                                        Icon::default()
                                                            .path("icons/external-link.svg")
                                                            .size(px(12.0)),
                                                    )
                                                    .label("Release Page")
                                                    .on_click(cx.listener(
                                                        move |root, _, _, cx| {
                                                            if let Err(e) = updater::shell_open_target(
                                                                &url,
                                                                "open",
                                                            ) {
                                                                root.push_toast(
                                                                    "Open Failed",
                                                                    e,
                                                                    true,
                                                                    cx,
                                                                );
                                                                cx.notify();
                                                            }
                                                        },
                                                    )),
                                            )
                                        })
                                        .child(
                                            Button::new("update-install-now")
                                                .primary()
                                                .small()
                                                .disabled(self.update_installing || !can_install)
                                                .label(if self.update_installing {
                                                    "Verifying & Installing..."
                                                } else {
                                                    "Download & Install"
                                                })
                                                .on_click(cx.listener(move |root, _, _, cx| {
                                                    root.update_installing = true;
                                                    root.update_install_error = None;
                                                    let wake_tx = root.wake_tx.clone();
                                                    let wake = std::sync::Arc::new(move || {
                                                        let _ = wake_tx.try_send(());
                                                    });
                                                    root.update_install_rx =
                                                        Some(updater::spawn_download_and_install(
                                                            rel.clone(),
                                                            locked,
                                                            wake,
                                                        ));
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        ),
                ),
        )
    }
}
