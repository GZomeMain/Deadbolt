use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex, Disableable as _, Sizable as _};
use gpui_kit::{div, prelude::FluentBuilder as _, px, Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, StatefulInteractiveElement as _, Styled as _};
use shared::schema::{BlockProfile, UnlockMethod};
use crate::core::actions::{
    cooldown_display_parts, cooldown_to_secs, format_duration_human, secs_to_cooldown_parts,
    CooldownUnit, MAX_COOLDOWN_SECS, MIN_COOLDOWN_SECS,
};
use crate::core::guards::UiImmutabilityGuards;
use crate::core::ipc_client::IpcCommand;
use crate::theme;
use crate::ui::shell::DeadboltRoot;
use crate::ui::widgets;
use super::LOCKED_TOOLTIP;

impl DeadboltRoot {
    pub(super) fn render_editor_unlock_tab(
        &self,
        locked: bool,
        existing_block: Option<&BlockProfile>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(ed) = &self.editor else {
            return div().into_any_element();
        };
        let curr_um = existing_block.map(|b| &b.unlock_method);

        let options = [
            (
                "um-unbreakable",
                "Unbreakable",
                "Locked until the timer completes.",
                UnlockMethod::Unbreakable,
                theme::crimson(),
            ),
            (
                "um-random",
                "Random Text",
                "Type a generated string (paste disabled).",
                UnlockMethod::RandomText { char_count: 30 },
                theme::accent(),
            ),
            (
                "um-passcode",
                "Passcode",
                "Require a passcode to unlock early.",
                UnlockMethod::Passcode {
                    salt_hex: String::new(),
                    hash_hex: String::new(),
                },
                theme::amber(),
            ),
            (
                "um-cooldown",
                "Cooldown",
                "Wait through a countdown before unlocking.",
                UnlockMethod::Cooldown { wait_secs: 300 },
                theme::amber(),
            ),
        ];

        let mut grid = v_flex().w_full().gap_2p5();
        for pair in options.chunks(2) {
            let row = h_flex().w_full().gap_2p5().children(pair.iter().map(
                |(id, title, desc, proto, accent)| {
                    let selected = std::mem::discriminant(&ed.profile.unlock_method)
                        == std::mem::discriminant(proto);
                    let allowed = curr_um
                        .map(|c| UiImmutabilityGuards::can_change_unlock_method(locked, c, proto))
                        .unwrap_or(true);
                    let proto_c = proto.clone();
                    let accent_c = *accent;

                    let card = div()
                        .id(*id)
                        .flex_1()
                        .p_3()
                        .rounded(px(8.0))
                        .bg(if selected {
                            theme::with_alpha(accent_c, 0.14)
                        } else {
                            theme::bg_control()
                        })
                        .border_1()
                        .border_color(if selected {
                            accent_c
                        } else {
                            theme::border_subtle()
                        })
                        .when(allowed, |this| {
                            this.cursor_pointer()
                                .hover(|s| {
                                    if !selected {
                                        s.bg(theme::bg_control_hover())
                                    } else {
                                        s
                                    }
                                })
                                .on_click(cx.listener(move |root, _, window, cx| {
                                    if let Some(ed) = &mut root.editor {
                                        if matches!(proto_c, UnlockMethod::Cooldown { .. })
                                            && !matches!(
                                                ed.profile.unlock_method,
                                                UnlockMethod::Cooldown { .. }
                                            )
                                        {
                                            ed.cooldown_val = 5;
                                            ed.cooldown_unit = CooldownUnit::Mins;
                                        }
                                        ed.profile.unlock_method = proto_c.clone();
                                        let snap = ed.clone();
                                        root.sync_editor_inputs(&snap, window, cx);
                                        cx.notify();
                                    }
                                }))
                        })
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                .text_color(if allowed {
                                                    theme::text_primary()
                                                } else {
                                                    theme::text_muted()
                                                })
                                                .child(*title),
                                        )
                                        .when(selected, |r| {
                                            r.child(
                                                div()
                                                    .size(px(18.0))
                                                    .rounded_full()
                                                    .bg(theme::with_alpha(accent_c, 0.22))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        gpui_kit::component::Icon::default()
                                                            .path("icons/check.svg")
                                                            .size(px(11.0))
                                                            .text_color(accent_c),
                                                    ),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_secondary())
                                        .child(*desc),
                                ),
                        );
                    if !allowed {
                        card.tooltip(|w, cx| Tooltip::new(LOCKED_TOOLTIP).build(w, cx))
                    } else {
                        card
                    }
                },
            ));
            grid = grid.child(row);
        }

        let details = match &ed.profile.unlock_method {
            UnlockMethod::Unbreakable => {
                let tokens = self
                    .service_status
                    .as_ref()
                    .map(|s| s.bypass_tokens)
                    .unwrap_or(0);
                let next_in = self
                    .service_status
                    .as_ref()
                    .and_then(|s| s.next_bypass_token_in_secs);
                let can_spend = locked
                    && tokens > 0
                    && existing_block
                        .is_some_and(|b| matches!(b.unlock_method, UnlockMethod::Unbreakable));
                let block_id_opt = existing_block.map(|b| b.id.clone());
                let token_subtitle = if tokens > 0 {
                    "1/1 available — recharges every 14 days via verified SNTP.".to_string()
                } else if let Some(secs) = next_in {
                    format!(
                        "0/1 available — next token in {} (verified SNTP).",
                        format_duration_human(secs)
                    )
                } else {
                    "0/1 available — recharges every 14 days via verified SNTP.".to_string()
                };

                v_flex()
                    .w_full()
                    .gap_2p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(theme::crimson())
                            .child(
                                "Warning: Unbreakable blocks cannot be paused, weakened, or unlocked early (except by spending your biweekly bypass token).",
                            ),
                    )
                    .child(
                        widgets::inset_row()
                            .px_3()
                            .py_2p5()
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .child(
                                        v_flex()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                    .text_color(theme::text_primary())
                                                    .child("Biweekly Bypass Token"),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme::text_muted())
                                                    .child(token_subtitle),
                                            ),
                                    )
                                    .when(locked, |row| {
                                        if let Some(bid) = block_id_opt.clone() {
                                            row.child(
                                                Button::new("use-bypass-token-btn")
                                                    .small()
                                                    .danger()
                                                    .disabled(!can_spend)
                                                    .label("Use Bypass Token")
                                                    .on_click(cx.listener(move |root, _, _, _| {
                                                        root.ipc.send(IpcCommand::UseBypassToken(
                                                            bid.clone(),
                                                        ));
                                                    })),
                                            )
                                        } else {
                                            row
                                        }
                                    }),
                            ),
                    )
                    .into_any_element()
            }

            UnlockMethod::RandomText { char_count } => v_flex()
                .w_full()
                .gap_2()
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_secondary())
                                .child("Character count"),
                        )
                        .child(
                            div()
                                .font_family(theme::font_mono())
                                .text_xs()
                                .text_color(theme::text_primary())
                                .child(format!("{char_count} chars")),
                        ),
                )
                .child(Slider::new(&self.ed_random_chars_slider))
                .into_any_element(),

            UnlockMethod::Passcode { .. } => h_flex()
                .w_full()
                .items_center()
                .gap_3()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::text_secondary())
                        .child("Passcode"),
                )
                .child(
                    div()
                        .w(px(170.0))
                        .child(Input::new(&self.ed_passcode_input).small().disabled(locked)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::text_secondary())
                        .child("Confirm"),
                )
                .child(
                    div().w(px(170.0)).child(
                        Input::new(&self.ed_passcode_confirm_input)
                            .small()
                            .disabled(locked),
                    ),
                )
                .into_any_element(),

            UnlockMethod::Cooldown { wait_secs } => {
                let min_w = match curr_um {
                    Some(UnlockMethod::Cooldown { wait_secs: old }) if locked => {
                        (*old).max(MIN_COOLDOWN_SECS)
                    }
                    _ => MIN_COOLDOWN_SECS,
                };
                let presets = [
                    ("30s", 30u64),
                    ("2m", 120),
                    ("5m", 300),
                    ("15m", 900),
                    ("1h", 3600),
                    ("6h", 21_600),
                    ("24h", 86_400),
                    ("3d", 259_200),
                    ("7d", 604_800),
                ];

                v_flex()
                    .w_full()
                    .gap_2p5()
                    .child(
                        widgets::segmented_track().flex_wrap().children(
                            presets.into_iter().map(|(lbl, secs)| {
                                let allowed = secs >= min_w;
                                let btn = widgets::segmented_button(
                                    ElementId::Name(format!("ed-cd-{secs}").into()),
                                    lbl,
                                    *wait_secs == secs,
                                    allowed,
                                )
                                .when(allowed, |b| {
                                    b.on_click(cx.listener(move |root, _, window, cx| {
                                        if let Some(ed) = &mut root.editor {
                                            let (v, u) = secs_to_cooldown_parts(secs);
                                            ed.cooldown_val = v;
                                            ed.cooldown_unit = u;
                                            ed.profile.unlock_method =
                                                UnlockMethod::Cooldown { wait_secs: secs };
                                            let snap = ed.clone();
                                            root.sync_editor_inputs(&snap, window, cx);
                                            cx.notify();
                                        }
                                    }))
                                });
                                if !allowed {
                                    btn.tooltip(|w, cx| Tooltip::new(LOCKED_TOOLTIP).build(w, cx))
                                } else {
                                    btn
                                }
                            }),
                        ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child("Wait"),
                            )
                            .child(
                                div()
                                    .w(px(76.0))
                                    .child(Input::new(&self.ed_cooldown_val_input).small()),
                            )
                            .child(
                                widgets::segmented_track().children(
                                    [
                                        CooldownUnit::Secs,
                                        CooldownUnit::Mins,
                                        CooldownUnit::Hours,
                                        CooldownUnit::Days,
                                    ]
                                    .into_iter()
                                    .map(|unit| {
                                        let selected = ed.cooldown_unit == unit;
                                        widgets::segmented_button(
                                            ElementId::Name(
                                                format!("ed-cd-unit-{}", unit.label()).into(),
                                            ),
                                            unit.label(),
                                            selected,
                                            true,
                                        )
                                        .on_click(cx.listener(move |root, _, window, cx| {
                                            if let Some(ed) = &mut root.editor {
                                                let cand = cooldown_to_secs(
                                                    ed.cooldown_val.max(1),
                                                    unit,
                                                )
                                                .clamp(min_w, MAX_COOLDOWN_SECS);
                                                let (disp_v, disp_u) =
                                                    cooldown_display_parts(cand, unit);
                                                ed.cooldown_unit = disp_u;
                                                ed.cooldown_val = disp_v;
                                                ed.profile.unlock_method = UnlockMethod::Cooldown {
                                                    wait_secs: cooldown_to_secs(disp_v, disp_u),
                                                };
                                                let snap = ed.clone();
                                                root.sync_editor_inputs(&snap, window, cx);
                                                cx.notify();
                                            }
                                        }))
                                    }),
                                ),
                            )
                            .child(
                                div()
                                    .font_family(theme::font_mono())
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child(format!(
                                        "= {} (max 30d)",
                                        format_duration_human(*wait_secs)
                                    )),
                            ),
                    )
                    .into_any_element()
            }
        };

        v_flex()
            .w_full()
            .gap_3()
            .child(grid)
            .child(div().h(px(1.0)).bg(theme::border_hairline()))
            .child(details)
            .into_any_element()
    }
}
