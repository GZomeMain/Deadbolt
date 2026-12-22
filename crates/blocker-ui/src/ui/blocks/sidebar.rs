use chrono::{DateTime, Utc};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{div, prelude::FluentBuilder as _, px, Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, StatefulInteractiveElement as _, Styled as _};
use crate::core::actions::{lock_accent_tone, lock_type_badge_info};
use crate::theme;
use crate::ui::shell::DeadboltRoot;
use crate::ui::widgets;

impl DeadboltRoot {
    pub(super) fn render_profiles_sidebar(
        &self,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let blocks = self.blocks();
        widgets::card()
            .p_4()
            .gap_3()
            .child(widgets::section_label("PROFILES"))
            .child(if blocks.is_empty() {
                div()
                    .py_3()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child("No saved profiles yet.")
                    .into_any_element()
            } else {
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .children(blocks.iter().map(|block| {
                        let selected = self
                            .editor
                            .as_ref()
                            .map(|e| e.profile.id == block.id)
                            .unwrap_or_else(|| self.selected_block_id.as_deref() == Some(&block.id));
                        let is_locked = block.is_locked_at(now);
                        let dot_color = theme::tone_hsla(lock_accent_tone(block, now));
                        let block_click_id = block.id.clone();

                        // Clean sidebar rows: status dot + profile name (+ active timer badge ONLY when locked).
                        // Redundant `TIMER 00:00:00` subtitles and per-row `Start` buttons are removed.
                        div()
                            .id(ElementId::Name(format!("sidebar-prof-{}", block.id).into()))
                            .w_full()
                            .px_3()
                            .py_2p5()
                            .rounded(px(8.0))
                            .bg(if selected {
                                theme::accent_soft()
                            } else {
                                theme::bg_card()
                            })
                            .border_1()
                            .border_color(if selected {
                                theme::with_alpha(theme::accent(), 0.65)
                            } else {
                                theme::border_hairline()
                            })
                            .cursor_pointer()
                            .hover(|s| {
                                if !selected {
                                    s.bg(theme::bg_control_hover())
                                        .border_color(theme::border_subtle())
                                } else {
                                    s
                                }
                            })
                            .on_click(cx.listener(move |root, _, window, cx| {
                                if let Some(b) = root.find_existing_block(&block_click_id).cloned()
                                {
                                    root.select_editor_profile(b, false, window, cx);
                                }
                            }))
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
                                            .flex_1()
                                            .min_w_0()
                                            .child(widgets::pulse_dot(
                                                ElementId::Name(
                                                    format!("prof-dot-{}", block.id).into(),
                                                ),
                                                dot_color,
                                                is_locked && self.window_visible,
                                            ))
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(if selected || is_locked {
                                                        gpui_kit::FontWeight::SEMIBOLD
                                                    } else {
                                                        gpui_kit::FontWeight::MEDIUM
                                                    })
                                                    .text_color(theme::text_primary())
                                                    .truncate()
                                                    .child(block.name.clone()),
                                            ),
                                    )
                                    .when(is_locked, |row| {
                                        let (lt_txt, lt_tone) =
                                            lock_type_badge_info(&block.lock_type, now);
                                        row.child(widgets::status_tag(
                                            lt_txt,
                                            theme::tone_hsla(lt_tone),
                                        ))
                                    }),
                            )
                    }))
                    .into_any_element()
            })
    }

}
