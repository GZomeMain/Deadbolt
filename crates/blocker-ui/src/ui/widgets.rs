use std::time::Duration;

use gpui_kit::component::{h_flex, v_flex, Icon};
use gpui_kit::{
    div, prelude::FluentBuilder as _, pulsating_between, px, Animation, AnimationExt as _, Div,
    ElementId, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled as _,
};

use crate::theme;

/// Consistent outer page header with clear title hierarchy, concise subtitle, and right actions.
pub fn page_header(
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    right_slot: impl IntoElement,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .items_end()
        .justify_between()
        .gap_4()
        .flex_wrap()
        .pb_1()
        .child(
            v_flex()
                .gap_0p5()
                .min_w_0()
                .child(
                    div()
                        .text_lg()
                        .line_height(px(24.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme::text_primary())
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_xs()
                        .line_height(px(17.0))
                        .text_color(theme::text_muted())
                        .child(subtitle.into()),
                ),
        )
        .child(right_slot)
}

/// Elevated card container (`#121318`, 1px hairline border, subtle top specular highlight).
pub fn card() -> Div {
    v_flex()
        .relative()
        .rounded(px(12.0))
        .bg(theme::bg_card())
        .border_1()
        .border_color(theme::border_hairline())
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(1.0))
                .bg(theme::top_highlight()),
        )
}

/// Inset control/row surface (`#1A1C23`, subtle border, calm 8px corner radius).
pub fn inset_row() -> Div {
    div()
        .rounded(px(8.0))
        .bg(theme::bg_control())
        .border_1()
        .border_color(theme::border_hairline())
}

/// Horizontal key-value status row with aligned left label and right value slot.
pub fn key_value_row(
    label: impl Into<SharedString>,
    value_slot: impl IntoElement,
    with_divider: bool,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .py_2()
        .when(with_divider, |el| {
            el.border_t_1().border_color(theme::border_hairline())
        })
        .child(
            div()
                .text_xs()
                .text_color(theme::text_secondary())
                .child(label.into()),
        )
        .child(value_slot)
}

/// Unified tinted alert/callout banner for offline service or missing extension notices.
pub fn callout_banner(
    color: Hsla,
    icon_path: &'static str,
    title: impl Into<SharedString>,
    detail: Option<SharedString>,
    action: Option<gpui_kit::AnyElement>,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3p5()
        .py_2p5()
        .rounded(px(8.0))
        .bg(theme::with_alpha(color, 0.11))
        .border_1()
        .border_color(theme::with_alpha(color, 0.34))
        .child(
            h_flex()
                .items_center()
                .gap_2p5()
                .flex_1()
                .min_w_0()
                .child(
                    Icon::default()
                        .path(icon_path)
                        .size(px(14.0))
                        .text_color(color)
                        .flex_shrink_0(),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .min_w_0()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color)
                                .child(title.into()),
                        )
                        .when_some(detail, |row, msg| {
                            row.child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .truncate()
                                    .child(msg),
                            )
                        }),
                ),
        )
        .when_some(action, |row, btn| row.child(btn))
}

/// Calm, actionable empty-state container for blank lists and views.
pub fn empty_state(
    icon_path: &'static str,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
) -> impl IntoElement {
    v_flex()
        .w_full()
        .items_center()
        .justify_center()
        .gap_1p5()
        .py_6()
        .px_4()
        .rounded(px(8.0))
        .bg(theme::bg_canvas())
        .border_1()
        .border_color(theme::border_hairline())
        .child(
            div()
                .size(px(32.0))
                .rounded(px(8.0))
                .bg(theme::bg_control())
                .border_1()
                .border_color(theme::border_hairline())
                .flex()
                .items_center()
                .justify_center()
                .mb_1()
                .child(
                    Icon::default()
                        .path(icon_path)
                        .size(px(15.0))
                        .text_color(theme::text_muted()),
                ),
        )
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_secondary())
                .child(title.into()),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme::text_muted())
                .child(description.into()),
        )
}

/// Uppercase card-level eyebrow header label (`11px`, WCAG-AA muted, semibold).
pub fn section_label(text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .text_size(px(11.0))
        .line_height(px(14.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_muted())
        .child(text.into().to_ascii_uppercase())
}

/// Compact semantic badge pill (calibrated 14% tint fill, 32% border, crisp text).
pub fn status_tag(text: impl Into<SharedString>, color: Hsla) -> impl IntoElement {
    div()
        .px_2()
        .py(px(2.0))
        .rounded_full()
        .bg(theme::with_alpha(color, 0.14))
        .border_1()
        .border_color(theme::with_alpha(color, 0.32))
        .text_size(px(11.0))
        .line_height(px(14.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .whitespace_nowrap()
        .child(text.into())
}

/// Subtle breathing pulse indicator dot for active states (capped at 12 FPS).
pub fn pulse_dot(id: impl Into<ElementId>, color: Hsla, active: bool) -> impl IntoElement {
    let dot = div().size(px(8.0)).rounded_full().bg(color).flex_shrink_0();
    if active {
        dot.with_animation(
            id,
            Animation::new(Duration::from_millis(1900))
                .repeat()
                .with_max_fps(12.0)
                .with_easing(pulsating_between(0.42, 1.0)),
            move |this, delta| this.opacity(delta),
        )
        .into_any_element()
    } else {
        dot.into_any_element()
    }
}

/// Segmented control track (recessed canvas track with subtle hairline border).
pub fn segmented_track() -> Div {
    h_flex()
        .items_center()
        .gap(px(2.0))
        .p(px(3.0))
        .rounded(px(8.0))
        .bg(theme::bg_canvas())
        .border_1()
        .border_color(theme::border_hairline())
}

/// One clickable option inside `segmented_track`.
pub fn segmented_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
) -> gpui_kit::Stateful<Div> {
    let fg = if !enabled {
        theme::text_muted()
    } else if selected {
        theme::text_primary()
    } else {
        theme::text_secondary()
    };

    div()
        .id(id)
        .px_2p5()
        .h(px(26.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .text_xs()
        .whitespace_nowrap()
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(fg)
        .when(selected, |this| {
            this.bg(theme::accent_soft())
                .border_1()
                .border_color(theme::with_alpha(theme::accent(), 0.72))
        })
        .when(!selected && enabled, |this| {
            this.cursor_pointer()
                .hover(|s| s.bg(theme::bg_control_hover()).text_color(theme::text_primary()))
        })
        .child(label.into())
}
