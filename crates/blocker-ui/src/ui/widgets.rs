use std::time::Duration;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::FluentBuilder as _, pulsating_between, px, Animation, AnimationExt as _, Div,
    ElementId, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _,
};

use crate::theme;

/// Elevated card container (`#141418`, 1px hairline border, subtle top-edge highlight).
pub fn card() -> Div {
    v_flex()
        .relative()
        .rounded(px(10.0))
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

/// Inset control/row surface (`#1C1C22`, 1px subtle border).
pub fn inset_row() -> Div {
    div()
        .rounded(px(8.0))
        .bg(theme::bg_control())
        .border_1()
        .border_color(theme::border_subtle())
}

/// Uppercase section header label (`11px`, muted, semibold).
pub fn section_label(text: impl Into<gpui_kit::SharedString>) -> impl IntoElement {
    div()
        .text_xs()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(theme::text_muted())
        .child(text.into().to_ascii_uppercase())
}

/// Compact semantic badge pill (`#color` at 16% fill, 38% border).
pub fn status_tag(text: impl Into<gpui_kit::SharedString>, color: Hsla) -> impl IntoElement {
    div()
        .px_2()
        .py(px(2.0))
        .rounded_full()
        .bg(theme::with_alpha(color, 0.16))
        .border_1()
        .border_color(theme::with_alpha(color, 0.38))
        .text_xs()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(color)
        .child(text.into())
}

/// Subtle breathing pulse indicator dot for active states (capped at 12 FPS).
pub fn pulse_dot(id: impl Into<ElementId>, color: Hsla, active: bool) -> impl IntoElement {
    let dot = div().size(px(8.0)).rounded_full().bg(color);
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

/// Segmented control track (`#0B0B0D` recessed track with `1px` border).
pub fn segmented_track() -> Div {
    h_flex()
        .items_center()
        .gap(px(3.0))
        .p(px(3.0))
        .rounded(px(8.0))
        .bg(theme::bg_canvas())
        .border_1()
        .border_color(theme::border_hairline())
}

/// One clickable option inside `segmented_track`.
pub fn segmented_button(
    id: impl Into<ElementId>,
    label: impl Into<gpui_kit::SharedString>,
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
        .font_weight(if selected {
            gpui_kit::FontWeight::SEMIBOLD
        } else {
            gpui_kit::FontWeight::MEDIUM
        })
        .text_color(fg)
        .when(selected, |this| {
            this.bg(theme::accent_soft())
                .border_1()
                .border_color(theme::accent())
        })
        .when(!selected && enabled, |this| {
            this.cursor_pointer()
                .hover(|s| s.bg(theme::bg_control_hover()).text_color(theme::text_primary()))
        })
        .child(label.into())
}
