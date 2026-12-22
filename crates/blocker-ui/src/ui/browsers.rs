use std::time::Duration;

use gpui_kit::component::animation::cubic_bezier;
use gpui_kit::component::button::Button;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{h_flex, v_flex, Icon, Sizable as _};
use gpui_kit::{
    div, prelude::FluentBuilder as _, px, Animation, AnimationExt as _, ClipboardItem, Context,
    ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window,
};
use shared::schema::BrowserEngine;

use crate::core::shortcuts::detect_installed_browsers;
use crate::core::updater::shell_open_target;
use crate::theme;
use crate::ui::shell::DeadboltRoot;
use crate::ui::widgets;

impl DeadboltRoot {
    pub fn render_browsers_view(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let viewport_w: f32 = window.viewport_size().width.into();
        let wide = viewport_w >= 840.0;

        let uninstalled = &self.cached_uninstalled_browsers;

        let heartbeats = self
            .service_status
            .as_ref()
            .map(|s| s.browser_heartbeats.as_slice())
            .unwrap_or(&[]);

        div()
            .id("browsers-scroll-container")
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
                                "Browsers",
                                "Extension heartbeat status, Native Messaging Host readiness, and setup guides.",
                                Button::new("browsers-rescan-btn")
                                    .small()
                                    .icon(
                                        Icon::default()
                                            .path("icons/refresh-cw.svg")
                                            .size(px(13.0)),
                                    )
                                    .label("Rescan")
                                    .on_click(cx.listener(|root, _, _, cx| {
                                        root.installed_browsers = detect_installed_browsers();
                                        root.rebuild_browser_cache();
                                        root.refresh_diagnostics();
                                        root.push_toast(
                                            "Scanned",
                                            format!(
                                                "Detected {} installed browser(s).",
                                                root.installed_browsers.len()
                                            ),
                                            false,
                                            cx,
                                        );
                                        cx.notify();
                                    })),
                            ))
                            // Collapsible Extension Setup Banner
                            .child(self.render_extension_setup_banner(cx))
                            // Installed & Active Section
                            .child(
                                v_flex()
                                    .w_full()
                                    .gap_2p5()
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_2()
                                            .child(widgets::section_label("INSTALLED & ACTIVE"))
                                            .child(widgets::status_tag(
                                                self.installed_browsers.len().to_string(),
                                                theme::emerald(),
                                            )),
                                    )
                                    .child(if self.installed_browsers.is_empty() {
                                        widgets::empty_state(
                                            "icons/globe.svg",
                                            "No supported browsers detected",
                                            "Install a supported Chromium or Gecko browser, then click Rescan.",
                                        )
                                        .into_any_element()
                                    } else {
                                        let cards: Vec<_> = self
                                            .installed_browsers
                                            .iter()
                                            .map(|b| {
                                                let hb = heartbeats.iter().find(|h| {
                                                    h.browser_exe.eq_ignore_ascii_case(&b.exe)
                                                });
                                                let nmh = self
                                                    .diagnostics
                                                    .nmh_checks
                                                    .get(&b.exe.to_ascii_lowercase());
                                                let is_locked = self
                                                    .service_status
                                                    .as_ref()
                                                    .map(|s| s.locked || s.fail_closed_tamper)
                                                    .unwrap_or(false);
                                                self.render_installed_browser_card(b, hb, nmh, is_locked)
                                            })
                                            .collect();

                                        if wide {
                                            div()
                                                .w_full()
                                                .grid()
                                                .grid_cols(2)
                                                .gap_3()
                                                .children(cards)
                                                .into_any_element()
                                        } else {
                                            v_flex()
                                                .w_full()
                                                .gap_3()
                                                .children(cards)
                                                .into_any_element()
                                        }
                                    }),
                            )
                            // Compact Collapsed-by-Default Not Installed Section
                            .when(!uninstalled.is_empty(), |col| {
                        let anim_id = ElementId::Name(
                            format!("uninstalled-grid-{}", self.uninstalled_anim_gen).into(),
                        );
                        col.child(
                            widgets::card()
                                .p_4()
                                .gap_3()
                                .child(
                                    div()
                                        .id("uninstalled-toggle-hdr")
                                        .w_full()
                                        .cursor_pointer()
                                        .on_click(cx.listener(|root, _, _, cx| {
                                            root.uninstalled_open = !root.uninstalled_open;
                                            root.uninstalled_anim_gen =
                                                root.uninstalled_anim_gen.wrapping_add(1);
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
                                                        .child(widgets::section_label(
                                                            "NOT INSTALLED",
                                                        ))
                                                        .child(widgets::status_tag(
                                                            uninstalled.len().to_string(),
                                                            theme::text_muted(),
                                                        )),
                                                )
                                                .child(
                                                    Icon::default()
                                                        .path(if self.uninstalled_open {
                                                            "icons/chevron-up.svg"
                                                        } else {
                                                            "icons/chevron-down.svg"
                                                        })
                                                        .size(px(15.0))
                                                        .text_color(theme::text_secondary()),
                                                ),
                                        ),
                                )
                                .when(self.uninstalled_open, |card| {
                                    card.child(
                                        div()
                                            .w_full()
                                            .pt_2()
                                            .border_t_1()
                                            .border_color(theme::border_hairline())
                                            .with_animation(
                                                anim_id,
                                                Animation::new(Duration::from_millis(180))
                                                    .with_easing(|t| {
                                                        cubic_bezier(0.2, 0.0, 0.0, 1.0)(t)
                                                    }),
                                                |this, delta| this.opacity(delta),
                                            )
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .gap_2()
                                                    .flex_wrap()
                                                    .children(uninstalled.iter().map(|b| {
                                                        widgets::inset_row()
                                                            .px_3()
                                                            .py_2()
                                                            .child(
                                                                h_flex()
                                                                    .items_center()
                                                                    .gap_2()
                                                                    .child(
                                                                        div()
                                                                            .text_xs()
                                                                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                                                                            .text_color(theme::text_secondary())
                                                                            .child(b.display_name.clone()),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .text_xs()
                                                                            .font_family(theme::font_mono())
                                                                            .text_color(theme::text_muted())
                                                                            .child(b.exe.clone()),
                                                                    ),
                                                            )
                                                    })),
                                            ),
                                    )
                                }),
                        )
                    }),
                    ),
            )
    }

    fn render_extension_setup_banner(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let anim_id = ElementId::Name(format!("ext-setup-body-{}", self.setup_anim_gen).into());
        let chrom_dir = self
            .diagnostics
            .chromium_ext_dir
            .as_ref()
            .map(|p| p.display().to_string());
        let gecko_dir = self
            .diagnostics
            .extension_dir
            .as_ref()
            .map(|p| p.display().to_string());

        widgets::card()
            .p_4()
            .gap_3()
            .child(
                div()
                    .id("ext-setup-toggle-hdr")
                    .w_full()
                    .cursor_pointer()
                    .on_click(cx.listener(|root, _, _, cx| {
                        root.setup_open = !root.setup_open;
                        root.setup_anim_gen = root.setup_anim_gen.wrapping_add(1);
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
                                            .path("icons/globe.svg")
                                            .size(px(15.0))
                                            .text_color(theme::accent()),
                                    )
                                    .child(widgets::section_label("EXTENSION SETUP"))
                                    .child(widgets::status_tag(
                                        if self.has_verified_browser_heartbeat() {
                                            "HEARTBEAT LIVE"
                                        } else {
                                            "SETUP GUIDE"
                                        },
                                        if self.has_verified_browser_heartbeat() {
                                            theme::emerald()
                                        } else {
                                            theme::amber()
                                        },
                                    )),
                            )
                            .child(
                                Icon::default()
                                    .path(if self.setup_open {
                                        "icons/chevron-up.svg"
                                    } else {
                                        "icons/chevron-down.svg"
                                    })
                                    .size(px(15.0))
                                    .text_color(theme::text_secondary()),
                            ),
                    ),
            )
            .when(self.setup_open, |card| {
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
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_secondary())
                                .child("Allowed browsers require the Deadbolt extension and Native Messaging Host (com.blocker.host). During an active browser/YouTube lock, browsers without a verified extension heartbeat are closed after the 20s startup grace."),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .gap_3()
                                .flex_wrap()
                                .when_some(chrom_dir, |row, dir| {
                                    let dir_open = dir.clone();
                                    let dir_copy = dir.clone();
                                    row.child(
                                        widgets::inset_row()
                                            .flex_1()
                                            .min_w(px(260.0))
                                            .p_3()
                                            .child(
                                                v_flex()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                            .text_color(theme::text_primary())
                                                            .child("Chromium (Chrome / Edge / Brave / Vivaldi)"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_family(theme::font_mono())
                                                            .text_color(theme::text_muted())
                                                            .truncate()
                                                            .child(dir),
                                                    )
                                                    .child(
                                                        h_flex()
                                                            .gap_2()
                                                            .child(
                                                                Button::new("open-chrom-ext")
                                                                    .xsmall()
                                                                    .icon(
                                                                        Icon::default()
                                                                            .path("icons/folder-open.svg")
                                                                            .size(px(12.0)),
                                                                    )
                                                                    .label("Open Folder")
                                                                    .on_click(cx.listener(
                                                                        move |root, _, _, cx| {
                                                                            if let Err(e) =
                                                                                shell_open_target(
                                                                                    &dir_open,
                                                                                    "open",
                                                                                )
                                                                            {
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
                                                            .child(
                                                                Button::new("copy-chrom-ext")
                                                                    .xsmall()
                                                                    .icon(
                                                                        Icon::default()
                                                                            .path("icons/copy.svg")
                                                                            .size(px(12.0)),
                                                                    )
                                                                    .label("Copy Path")
                                                                    .on_click(cx.listener(
                                                                        move |root, _, _, cx| {
                                                                            cx.write_to_clipboard(
                                                                                ClipboardItem::new_string(
                                                                                    dir_copy.clone(),
                                                                                ),
                                                                            );
                                                                            root.push_toast(
                                                                                "Copied",
                                                                                "Extension folder path copied.",
                                                                                false,
                                                                                cx,
                                                                            );
                                                                            cx.notify();
                                                                        },
                                                                    )),
                                                            ),
                                                    ),
                                            ),
                                    )
                                })
                                .when_some(gecko_dir, |row, dir| {
                                    let dir_open = dir.clone();
                                    let dir_copy = dir.clone();
                                    row.child(
                                        widgets::inset_row()
                                            .flex_1()
                                            .min_w(px(260.0))
                                            .p_3()
                                            .child(
                                                v_flex()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                            .text_color(theme::text_primary())
                                                            .child("Gecko (Zen / Firefox / Waterfox / Floorp)"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_family(theme::font_mono())
                                                            .text_color(theme::text_muted())
                                                            .truncate()
                                                            .child(dir),
                                                    )
                                                    .child(
                                                        h_flex()
                                                            .gap_2()
                                                            .child(
                                                                Button::new("open-gecko-ext")
                                                                    .xsmall()
                                                                    .icon(
                                                                        Icon::default()
                                                                            .path("icons/folder-open.svg")
                                                                            .size(px(12.0)),
                                                                    )
                                                                    .label("Open Folder")
                                                                    .on_click(cx.listener(
                                                                        move |root, _, _, cx| {
                                                                            if let Err(e) =
                                                                                shell_open_target(
                                                                                    &dir_open,
                                                                                    "open",
                                                                                )
                                                                            {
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
                                                            .child(
                                                                Button::new("copy-gecko-ext")
                                                                    .xsmall()
                                                                    .icon(
                                                                        Icon::default()
                                                                            .path("icons/copy.svg")
                                                                            .size(px(12.0)),
                                                                    )
                                                                    .label("Copy Path")
                                                                    .on_click(cx.listener(
                                                                        move |root, _, _, cx| {
                                                                            cx.write_to_clipboard(
                                                                                ClipboardItem::new_string(
                                                                                    dir_copy.clone(),
                                                                                ),
                                                                            );
                                                                            root.push_toast(
                                                                                "Copied",
                                                                                "Extension folder path copied.",
                                                                                false,
                                                                                cx,
                                                                            );
                                                                            cx.notify();
                                                                        },
                                                                    )),
                                                            ),
                                                    ),
                                            ),
                                    )
                                }),
                        ),
                )
            })
    }

    fn render_installed_browser_card(
        &self,
        browser: &crate::core::shortcuts::InstalledBrowser,
        hb: Option<&shared::protocol::BrowserHeartbeatStatus>,
        nmh: Option<&crate::core::diagnostics::NmhHostCheck>,
        is_locked: bool,
    ) -> impl IntoElement {
        let verified = hb.map(|h| h.verified).unwrap_or(false);
        let connected = hb.map(|h| h.connected).unwrap_or(false);
        let nmh_ok = nmh
            .map(|c| c.registry_found && c.manifest_exists)
            .unwrap_or(false);

        let (pulse_color, status_text) = if verified {
            let age = hb
                .and_then(|h| h.last_pong_age_secs)
                .map(|s| format!("Active · {s}s ago"))
                .unwrap_or_else(|| "Active".to_string());
            (theme::emerald(), age)
        } else if connected {
            (theme::amber(), "Connecting handshake...".to_string())
        } else {
            (theme::text_muted(), "Not currently running".to_string())
        };

        let engine_label = match browser.engine {
            BrowserEngine::Chromium => "Chromium",
            BrowserEngine::Gecko => "Gecko",
        };

        widgets::card()
            .id(ElementId::Name(format!("browser-card-{}", browser.exe).into()))
            .p_4()
            .gap_3()
            .border_color(if verified {
                theme::with_alpha(theme::emerald(), 0.35)
            } else {
                theme::border_hairline()
            })
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2p5()
                            .child(widgets::pulse_dot(
                                ElementId::Name(format!("br-dot-{}", browser.exe).into()),
                                pulse_color,
                                self.window_visible && ((connected && !verified) || (verified && is_locked)),
                            ))
                            .child(
                                v_flex()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(theme::text_primary())
                                            .child(browser.display_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_family(theme::font_mono())
                                            .text_color(theme::text_muted())
                                            .child(browser.exe.clone()),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(widgets::status_tag(engine_label, theme::text_secondary()))
                            .child(widgets::status_tag(
                                if nmh_ok { "NMH READY" } else { "NMH MISSING" },
                                if nmh_ok {
                                    theme::emerald()
                                } else {
                                    theme::amber()
                                },
                            )),
                    ),
            )
            .child(
                widgets::inset_row()
                    .px_3()
                    .py_2()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(if verified {
                                        theme::emerald()
                                    } else if connected {
                                        theme::amber()
                                    } else {
                                        theme::text_muted()
                                    })
                                    .child(status_text),
                            )
                            .when_some(hb, |row, h| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .font_family(theme::font_mono())
                                        .text_color(theme::text_muted())
                                        .child(format!("PID {} · {}s up", h.root_pid, h.uptime_secs)),
                                )
                            }),
                    ),
            )
    }
}
