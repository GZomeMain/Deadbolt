use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex, Disableable as _, Icon, Sizable as _};
use gpui_kit::{div, prelude::FluentBuilder as _, px, Context, ElementId, IntoElement, ParentElement as _, StatefulInteractiveElement as _, Styled as _};
use shared::schema::{BlockMode, BlockRule};
use crate::core::actions::default_yt_rule;
use crate::core::guards::UiImmutabilityGuards;
use crate::theme;
use crate::ui::shell::DeadboltRoot;
use crate::ui::widgets;
use super::LOCKED_TOOLTIP;

impl DeadboltRoot {
    pub(super) fn render_editor_youtube_tab(
        &self,
        locked: bool,
        existing_rule: Option<&BlockRule>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(ed) = &self.editor else {
            return div().into_any_element();
        };
        let yt_enabled = ed.profile.rule.youtube.is_some();
        let can_disable = !locked || existing_rule.and_then(|r| r.youtube.as_ref()).is_none();
        let toggle_enabled = !yt_enabled || can_disable;

        let mut root_col = v_flex().w_full().gap_3().child({
            let sw = Switch::new("ed-yt-enable")
                .checked(yt_enabled)
                .disabled(!toggle_enabled)
                .label("YouTube filtering")
                .on_change(cx.listener(|root, next, _, cx| {
                    if let Some(ed) = &mut root.editor {
                        if *next {
                            ed.profile.rule.youtube = Some(default_yt_rule());
                        } else {
                            ed.profile.rule.youtube = None;
                        }
                        cx.notify();
                    }
                }));
            if !toggle_enabled {
                sw.tooltip(LOCKED_TOOLTIP)
            } else {
                sw
            }
        });

        let Some(yt) = &ed.profile.rule.youtube else {
            return root_col.into_any_element();
        };

        let prev_yt = existing_rule.and_then(|r| r.youtube.as_ref());
        let can_allow =
            UiImmutabilityGuards::can_change_yt_mode(locked, existing_rule, BlockMode::Allowlist);
        let can_block =
            UiImmutabilityGuards::can_change_yt_mode(locked, existing_rule, BlockMode::Blocklist);
        let can_add_ch = UiImmutabilityGuards::can_add_yt_channel(locked, existing_rule);
        let yt_input_non_empty = !self.yt_input.read(cx).value().trim().is_empty();

        root_col = root_col
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_secondary())
                            .child("Channel Mode"),
                    )
                    .child(
                        widgets::segmented_track()
                            .child({
                                let b = widgets::segmented_button(
                                    "yt-mode-allow",
                                    "Allow only listed",
                                    yt.mode == BlockMode::Allowlist,
                                    can_allow,
                                )
                                .when(can_allow, |btn| {
                                    btn.on_click(cx.listener(|root, _, _, cx| {
                                        if let Some(ed) = &mut root.editor {
                                            if let Some(y) = &mut ed.profile.rule.youtube {
                                                y.mode = BlockMode::Allowlist;
                                                cx.notify();
                                            }
                                        }
                                    }))
                                });
                                if !can_allow {
                                    b.tooltip(|w, cx| Tooltip::new(LOCKED_TOOLTIP).build(w, cx))
                                } else {
                                    b
                                }
                            })
                            .child({
                                let b = widgets::segmented_button(
                                    "yt-mode-block",
                                    "Block listed",
                                    yt.mode == BlockMode::Blocklist,
                                    can_block,
                                )
                                .when(can_block, |btn| {
                                    btn.on_click(cx.listener(|root, _, _, cx| {
                                        if let Some(ed) = &mut root.editor {
                                            if let Some(y) = &mut ed.profile.rule.youtube {
                                                y.mode = BlockMode::Blocklist;
                                                cx.notify();
                                            }
                                        }
                                    }))
                                });
                                if !can_block {
                                    b.tooltip(|w, cx| Tooltip::new(LOCKED_TOOLTIP).build(w, cx))
                                } else {
                                    b
                                }
                            }),
                    ),
            )
            // Independent YouTube toggles
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .flex_wrap()
                    .children(
                        [
                            (
                                "yt-shorts",
                                "Block Shorts",
                                yt.block_shorts,
                                prev_yt.map(|p| p.block_shorts).unwrap_or(false),
                                0usize,
                            ),
                            (
                                "yt-home",
                                "Block Home",
                                yt.block_home_feed,
                                prev_yt.map(|p| p.block_home_feed).unwrap_or(false),
                                1,
                            ),
                            (
                                "yt-search",
                                "Block Search",
                                yt.block_search,
                                prev_yt.map(|p| p.block_search).unwrap_or(false),
                                2,
                            ),
                            (
                                "yt-embeds",
                                "Block Embeds",
                                yt.block_embeds,
                                prev_yt.map(|p| p.block_embeds).unwrap_or(false),
                                3,
                            ),
                            (
                                "yt-live",
                                "Block Live",
                                yt.block_live,
                                prev_yt.map(|p| p.block_live).unwrap_or(false),
                                4,
                            ),
                        ]
                        .into_iter()
                        .map(|(id, lbl, val, was_on, field_idx)| {
                            let can_toggle =
                                UiImmutabilityGuards::can_toggle_yt_flag(locked, was_on, !val);
                            let enabled = !val || can_toggle;
                            let cb = Checkbox::new(id)
                                .checked(val)
                                .disabled(!enabled)
                                .label(lbl)
                                .on_click(cx.listener(move |root, next, _, cx| {
                                    if let Some(ed) = &mut root.editor {
                                        if let Some(y) = &mut ed.profile.rule.youtube {
                                            match field_idx {
                                                0 => y.block_shorts = *next,
                                                1 => y.block_home_feed = *next,
                                                2 => y.block_search = *next,
                                                3 => y.block_embeds = *next,
                                                _ => y.block_live = *next,
                                            }
                                            cx.notify();
                                        }
                                    }
                                }));
                            if !enabled {
                                cb.tooltip(LOCKED_TOOLTIP)
                            } else {
                                cb
                            }
                        }),
                    ),
            )
            .child(widgets::section_label("CHANNELS"))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(300.0))
                            .child(Input::new(&self.yt_input).small().disabled(!can_add_ch)),
                    )
                    .child({
                        let btn = Button::new("yt-add-ch-btn")
                            .small()
                            .disabled(!can_add_ch || self.yt_resolving || !yt_input_non_empty)
                            .label(if self.yt_resolving {
                                "Resolving..."
                            } else {
                                "Add"
                            })
                            .on_click(cx.listener(|root, _, _, cx| {
                                root.start_yt_resolve(cx);
                            }));
                        if !can_add_ch {
                            btn.tooltip(LOCKED_TOOLTIP)
                        } else {
                            btn
                        }
                    }),
            )
            .child(if yt.channel_ids.is_empty() && yt.handles.is_empty() {
                widgets::inset_row()
                    .p_3()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child("No channels added."),
                    )
                    .into_any_element()
            } else {
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .children(yt.channel_ids.iter().map(|ch| {
                        let display_name = self
                            .channel_titles
                            .get(ch)
                            .cloned()
                            .unwrap_or_else(|| "YouTube Channel".to_string());
                        let can_rm = UiImmutabilityGuards::can_remove_yt_channel(
                            locked,
                            existing_rule,
                            ch,
                        );
                        let ch_rm = ch.clone();
                        let btn = Button::new(ElementId::Name(format!("rm-yt-{ch}").into()))
                            .ghost()
                            .xsmall()
                            .disabled(!can_rm)
                            .icon(Icon::default().path("icons/x.svg").size(px(12.0)))
                            .on_click(cx.listener(move |root, _, _, cx| {
                                if let Some(ed) = &mut root.editor {
                                    if let Some(y) = &mut ed.profile.rule.youtube {
                                        y.channel_ids.retain(|c| c != &ch_rm);
                                        cx.notify();
                                    }
                                }
                            }));

                        widgets::inset_row()
                            .px_3()
                            .py_2()
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        v_flex()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                    .text_color(theme::text_primary())
                                                    .child(display_name),
                                            )
                                            .child(
                                                div()
                                                    .font_family(theme::font_mono())
                                                    .text_xs()
                                                    .text_color(theme::text_muted())
                                                    .child(ch.clone()),
                                            ),
                                    )
                                    .child(if !can_rm {
                                        btn.tooltip(LOCKED_TOOLTIP)
                                    } else {
                                        btn
                                    }),
                            )
                    }))
                    .children(yt.handles.iter().map(|h| {
                        let can_rm = UiImmutabilityGuards::can_remove_yt_handle(
                            locked,
                            existing_rule,
                            h,
                        );
                        let h_rm = h.clone();
                        let btn = Button::new(ElementId::Name(format!("rm-yt-handle-{h}").into()))
                            .ghost()
                            .xsmall()
                            .disabled(!can_rm)
                            .icon(Icon::default().path("icons/x.svg").size(px(12.0)))
                            .on_click(cx.listener(move |root, _, _, cx| {
                                if let Some(ed) = &mut root.editor {
                                    if let Some(y) = &mut ed.profile.rule.youtube {
                                        y.handles.retain(|x| !x.eq_ignore_ascii_case(&h_rm));
                                        cx.notify();
                                    }
                                }
                            }));

                        widgets::inset_row()
                            .px_3()
                            .py_2()
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        v_flex()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                    .text_color(theme::text_primary())
                                                    .child("Channel Handle"),
                                            )
                                            .child(
                                                div()
                                                    .font_family(theme::font_mono())
                                                    .text_xs()
                                                    .text_color(theme::text_muted())
                                                    .child(h.clone()),
                                            ),
                                    )
                                    .child(if !can_rm {
                                        btn.tooltip(LOCKED_TOOLTIP)
                                    } else {
                                        btn
                                    }),
                            )
                    }))
                    .into_any_element()
            });

        root_col.into_any_element()
    }

}
