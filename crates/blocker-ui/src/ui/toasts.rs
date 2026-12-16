use std::time::Duration;

use gpui_kit::component::animation::cubic_bezier;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex, Icon, Sizable as _};
use gpui_kit::{
    div, px, Animation, AnimationExt as _, Context, ElementId, InteractiveElement as _,
    IntoElement, ParentElement as _, Styled as _, Window,
};

use crate::theme;
use crate::ui::shell::DeadboltRoot;

const TOAST_TTL_MS: u64 = 5000;

impl DeadboltRoot {
    pub fn render_toast_stack(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if self.toasts.is_empty() || !self.window_visible {
            return None;
        }

        Some(
            v_flex()
                .id("toast-stack-container")
                .absolute()
                .bottom_4()
                .right_4()
                .w(px(330.0))
                .gap_2()
                .children(self.toasts.iter().map(|toast| {
                    let accent = if toast.is_error {
                        theme::crimson()
                    } else {
                        theme::emerald()
                    };
                    let icon_path = if toast.is_error {
                        "icons/circle-alert.svg"
                    } else {
                        "icons/circle-check.svg"
                    };
                    let toast_id = toast.id;
                    let card_anim =
                        ElementId::Name(format!("toast-card-anim-{toast_id}").into());
                    let bar_anim = ElementId::Name(format!("toast-bar-anim-{toast_id}").into());

                    v_flex()
                        .id(ElementId::Name(format!("toast-{toast_id}").into()))
                        .w_full()
                        .rounded(px(10.0))
                        .bg(theme::bg_card())
                        .border_1()
                        .border_color(theme::with_alpha(accent, 0.45))
                        .overflow_hidden()
                        .shadow_lg()
                        .with_animation(
                            card_anim,
                            Animation::new(Duration::from_millis(200))
                                .with_easing(|t| cubic_bezier(0.2, 0.0, 0.0, 1.0)(t)),
                            |this, delta| {
                                let y = (1.0 - delta) * 14.0;
                                this.opacity(delta).mt(px(y))
                            },
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .px_3p5()
                                .py_2p5()
                                .items_start()
                                .justify_between()
                                .gap_2p5()
                                .child(
                                    h_flex()
                                        .items_start()
                                        .gap_2p5()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div().pt(px(2.0)).child(
                                                Icon::default()
                                                    .path(icon_path)
                                                    .size(px(15.0))
                                                    .text_color(accent),
                                            ),
                                        )
                                        .child(
                                            v_flex()
                                                .gap_0p5()
                                                .flex_1()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                        .text_color(theme::text_primary())
                                                        .child(toast.title.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme::text_secondary())
                                                        .child(toast.message.clone()),
                                                ),
                                        ),
                                )
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("toast-dismiss-{toast_id}").into(),
                                    ))
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::default().path("icons/x.svg").size(px(12.0)))
                                    .on_click(cx.listener(move |root, _, _, cx| {
                                        root.toasts.retain(|t| t.id != toast_id);
                                        if root.toasts.is_empty() {
                                            root.toast_prune_task = None;
                                        }
                                        cx.notify();
                                    })),
                                ),
                        )
                        // Slim auto-dismiss countdown progress bar
                        .child(
                            div()
                                .w_full()
                                .h(px(2.0))
                                .bg(theme::bg_control())
                                .child(
                                    div()
                                        .h_full()
                                        .bg(accent)
                                        .w_full()
                                        .with_animation(
                                            bar_anim,
                                            Animation::new(Duration::from_millis(TOAST_TTL_MS))
                                                .with_max_fps(15.0),
                                            |this, delta| this.w(gpui_kit::relative(1.0 - delta)),
                                        ),
                                ),
                        )
                })),
        )
    }
}
