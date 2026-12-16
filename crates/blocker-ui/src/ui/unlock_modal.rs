use std::time::{Duration, Instant};

use gpui_kit::component::animation::cubic_bezier;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, Paste};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{h_flex, v_flex, Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    div, prelude::FluentBuilder as _, px, Animation, AnimationExt as _, Context, ElementId,
    Focusable as _, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ParentElement as _, Styled as _, StyledText, Window,
};
use shared::protocol::UnlockChallengeInfo;

use crate::core::actions::{format_duration_human, format_hms, BlockEditorState, UnlockModalState};
use crate::core::guards::{RandomTextInputGuard, TextGuardEvent};
use crate::core::ipc_client::IpcCommand;
use crate::theme;
use crate::ui::shell::DeadboltRoot;
use crate::ui::widgets;

impl DeadboltRoot {
    pub fn close_unlock_modal(&mut self, _cx: &mut Context<Self>) {
        self.unlock_modal = None;
        self.unlock_timer_task = None;
        self.random_paste_flagged = false;
        self.ipc.set_cooldown_active(false);
    }

    pub fn sync_unlock_timer(&mut self, cx: &mut Context<Self>) {
        enum TimerMode {
            None,
            Cooldown,
            PasscodeBackoff,
        }

        let mode = match &self.unlock_modal {
            Some(UnlockModalState::Cooldown { remaining_secs, .. }) if *remaining_secs > 0 => {
                TimerMode::Cooldown
            }
            Some(UnlockModalState::Passcode {
                backoff_until: Some(until),
                ..
            }) if *until > Instant::now() => TimerMode::PasscodeBackoff,
            _ => TimerMode::None,
        };

        match mode {
            TimerMode::None => {
                self.ipc.set_cooldown_active(false);
                self.unlock_timer_task = None;
            }
            TimerMode::Cooldown => {
                self.ipc.set_cooldown_active(true);
                if self.unlock_timer_task.is_some() {
                    return;
                }
                self.unlock_timer_task = Some(cx.spawn(async move |this, cx| loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    let keep_going = this
                        .update(cx, |root, cx| {
                            if let Some(UnlockModalState::Cooldown {
                                block_id,
                                remaining_secs,
                                last_poll,
                                ..
                            }) = &mut root.unlock_modal
                            {
                                if *remaining_secs > 0 {
                                    *last_poll = Instant::now();
                                    root.ipc
                                        .send(IpcCommand::RequestUnlockChallenge(block_id.clone()));
                                    return true;
                                }
                            }
                            root.unlock_timer_task = None;
                            root.ipc.set_cooldown_active(false);
                            let _ = cx;
                            false
                        })
                        .unwrap_or(false);
                    if !keep_going {
                        break;
                    }
                }));
            }
            TimerMode::PasscodeBackoff => {
                self.ipc.set_cooldown_active(false);
                self.unlock_timer_task = Some(cx.spawn(async move |this, cx| loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                    let keep_going = this
                        .update(cx, |root, cx| {
                            let mut finished = false;
                            let mut active = false;
                            if let Some(UnlockModalState::Passcode { backoff_until, .. }) =
                                &mut root.unlock_modal
                            {
                                if let Some(until) = *backoff_until {
                                    if Instant::now() < until {
                                        active = true;
                                    } else {
                                        *backoff_until = None;
                                        finished = true;
                                    }
                                }
                            }
                            if active {
                                if root.window_visible {
                                    cx.notify();
                                }
                                true
                            } else {
                                root.unlock_timer_task = None;
                                if finished && root.window_visible {
                                    cx.notify();
                                }
                                false
                            }
                        })
                        .unwrap_or(false);
                    if !keep_going {
                        break;
                    }
                }));
            }
        }
    }

    pub fn handle_unlock_challenge_event(
        &mut self,
        block_id: &str,
        result: Result<UnlockChallengeInfo, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let block_name = self
            .find_existing_block(block_id)
            .map(|b| b.name.clone())
            .unwrap_or_else(|| block_id.to_string());

        match result {
            Ok(UnlockChallengeInfo::RandomText { prompt }) => {
                self.random_paste_flagged = false;
                let focus_handle = self.unlock_random_input.update(cx, |s, cx| {
                    s.set_value("", window, cx);
                    s.focus_handle(cx)
                });
                focus_handle.focus(window, cx);
                self.unlock_modal = Some(UnlockModalState::RandomText {
                    block_id: block_id.to_string(),
                    block_name,
                    guard: RandomTextInputGuard::new(prompt),
                    error: None,
                    submitting: false,
                });
                self.unlock_modal_anim_gen = self.unlock_modal_anim_gen.wrapping_add(1);
            }
            Ok(UnlockChallengeInfo::Passcode) => {
                let focus_handle = self.unlock_passcode_input.update(cx, |s, cx| {
                    s.set_value("", window, cx);
                    s.focus_handle(cx)
                });
                focus_handle.focus(window, cx);
                self.unlock_modal = Some(UnlockModalState::Passcode {
                    block_id: block_id.to_string(),
                    block_name,
                    input: String::new(),
                    error: None,
                    backoff_until: None,
                    submitting: false,
                });
                self.unlock_modal_anim_gen = self.unlock_modal_anim_gen.wrapping_add(1);
            }
            Ok(UnlockChallengeInfo::Cooldown {
                wait_secs,
                remaining_secs,
            }) => {
                self.unlock_modal = Some(UnlockModalState::Cooldown {
                    block_id: block_id.to_string(),
                    block_name,
                    wait_secs,
                    remaining_secs,
                    last_poll: Instant::now(),
                    error: None,
                    submitting: false,
                });
                self.sync_unlock_timer(cx);
            }
            Err(err) => {
                self.close_unlock_modal(cx);
                self.push_toast("Unlock Error", err, true, cx);
            }
        }
    }

    pub fn handle_unlock_submitted_event(
        &mut self,
        block_id: &str,
        result: Result<(String, shared::protocol::ServiceStatus), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok((msg, st)) => {
                self.service_error = None;
                self.apply_service_status(st, window, cx);
                self.close_unlock_modal(cx);
                self.push_toast("Unlocked", msg, false, cx);
                if let Some(updated) = self.find_existing_block(block_id).cloned() {
                    if self
                        .editor
                        .as_ref()
                        .map(|e| e.profile.id == block_id)
                        .unwrap_or(false)
                    {
                        let state = BlockEditorState::from_profile(updated, false, chrono::Utc::now());
                        self.sync_editor_inputs(&state, window, cx);
                        self.editor = Some(state);
                    }
                }
            }
            Err(err) => match &mut self.unlock_modal {
                Some(UnlockModalState::RandomText {
                    error,
                    submitting,
                    guard,
                    ..
                }) => {
                    *submitting = false;
                    *error = Some(err);
                    guard.typed.clear();
                    self.unlock_random_input.update(cx, |s, cx| {
                        s.set_value("", window, cx);
                    });
                    self.ipc
                        .send(IpcCommand::RequestUnlockChallenge(block_id.to_string()));
                }
                Some(UnlockModalState::Passcode {
                    error,
                    backoff_until,
                    submitting,
                    input,
                    ..
                }) => {
                    *submitting = false;
                    *error = Some(err);
                    *backoff_until = Some(Instant::now() + Duration::from_secs(3));
                    input.clear();
                    self.unlock_passcode_input.update(cx, |s, cx| {
                        s.set_value("", window, cx);
                    });
                    self.sync_unlock_timer(cx);
                }
                Some(UnlockModalState::Cooldown {
                    error, submitting, ..
                }) => {
                    *submitting = false;
                    *error = Some(err);
                }
                _ => {
                    self.push_toast("Unlock Failed", err, true, cx);
                }
            },
        }
    }

    pub fn handle_random_text_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let candidate = self.unlock_random_input.read(cx).value().to_string();
        let Some(UnlockModalState::RandomText { guard, .. }) = &mut self.unlock_modal else {
            return;
        };
        if let Some(revert) =
            process_random_text_edit(guard, &mut self.random_paste_flagged, &candidate)
        {
            self.unlock_random_input.update(cx, |s, cx| {
                s.set_value(revert, window, cx);
            });
        }
        cx.notify();
    }

    pub fn flag_random_paste_blocked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Paste is already blocked and reverted synchronously here; do not leave
        // `random_paste_flagged` set or the next valid keystroke will be rejected.
        self.random_paste_flagged = false;
        if let Some(UnlockModalState::RandomText { guard, .. }) = &mut self.unlock_modal {
            guard.paste_blocked = true;
            let revert = guard.typed.clone();
            self.unlock_random_input.update(cx, |s, cx| {
                s.set_value(revert, window, cx);
            });
        }
        cx.notify();
    }

    pub fn render_unlock_modal(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        self.unlock_modal.as_ref()?;
        let anim_id = ElementId::Name(format!("unlock-modal-{}", self.unlock_modal_anim_gen).into());

        let modal = self.unlock_modal.as_ref()?.clone();

        let body = match modal {
            UnlockModalState::Loading { block_name } => v_flex()
                .w_full()
                .gap_3()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_base()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(theme::text_primary())
                                .child(format!("Unlock '{block_name}'")),
                        )
                        .child(
                            Button::new("unlock-close-loading")
                                .ghost()
                                .xsmall()
                                .icon(Icon::default().path("icons/x.svg").size(px(14.0)))
                                .on_click(cx.listener(|root, _, _, cx| {
                                    root.close_unlock_modal(cx);
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .py_3()
                        .child(widgets::pulse_dot(
                            "unlock-load-dot",
                            theme::accent(),
                            self.window_visible,
                        ))
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme::text_secondary())
                                .child("Requesting challenge from BlockerSvc..."),
                        ),
                )
                .into_any_element(),

            UnlockModalState::RandomText {
                block_id,
                block_name,
                guard,
                error,
                submitting,
            } => {
                let typed_chars: Vec<char> = guard.typed.chars().collect();
                let mut text_buf = String::new();
                let mut highlights: Vec<(std::ops::Range<usize>, gpui_kit::HighlightStyle)> =
                    Vec::new();
                for (idx, exp_ch) in guard.expected.chars().enumerate() {
                    let start = text_buf.len();
                    text_buf.push(exp_ch);
                    let end = text_buf.len();
                    let col = match typed_chars.get(idx) {
                        Some(&t) if t == exp_ch => theme::emerald(),
                        Some(_) => theme::crimson(),
                        None => theme::text_primary(),
                    };
                    highlights.push((
                        start..end,
                        gpui_kit::HighlightStyle {
                            color: Some(col),
                            ..Default::default()
                        },
                    ));
                }

                let typed_cnt = typed_chars.len();
                let total_cnt = guard.expected.chars().count();
                let can_submit = !submitting && guard.is_complete_match();
                let bid_submit = block_id.clone();
                let typed_submit = guard.typed.clone();

                v_flex()
                    .w_full()
                    .gap_3()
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
                                            .text_base()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(theme::text_primary())
                                            .child(format!("Unlock '{block_name}'")),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::text_secondary())
                                            .child("Type the challenge string exactly (paste disabled)."),
                                    ),
                            )
                            .child(
                                Button::new("unlock-close-random")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::default().path("icons/x.svg").size(px(14.0)))
                                    .on_click(cx.listener(|root, _, _, cx| {
                                        root.close_unlock_modal(cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        widgets::inset_row()
                            .id("unlock-random-prompt-scroll")
                            .w_full()
                            .max_h(px(136.0))
                            .p_3()
                            .overflow_y_scrollbar()
                            .child(
                                div()
                                    .w_full()
                                    .font_family(theme::font_mono())
                                    .text_sm()
                                    .line_height(px(22.0))
                                    .child(StyledText::new(text_buf).with_highlights(highlights)),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_family(theme::font_mono())
                                    .text_xs()
                                    .text_color(theme::text_muted())
                                    .child(format!("{typed_cnt} / {total_cnt}")),
                            )
                            .when(guard.paste_blocked, |this| {
                                this.child(widgets::status_tag("PASTE BLOCKED", theme::crimson()))
                            }),
                    )
                    // Anti-paste input wrapper: intercepts Paste action, Ctrl+V, Cmd+V, Shift+Insert, and context-menu paste
                    .child(
                        div()
                            .id("unlock-random-input-guard")
                            .w_full()
                            .capture_action(cx.listener(
                                |root, _: &Paste, window, cx| {
                                    root.flag_random_paste_blocked(window, cx);
                                    cx.stop_propagation();
                                },
                            ))
                            .capture_key_down(cx.listener(
                                |root, ev: &KeyDownEvent, window, cx| {
                                    let key = ev.keystroke.key.as_str();
                                    let m = ev.keystroke.modifiers;
                                    let is_ctrl_v = (m.control || m.platform)
                                        && key.eq_ignore_ascii_case("v");
                                    let is_shift_ins =
                                        m.shift && key.eq_ignore_ascii_case("insert");
                                    if is_ctrl_v || is_shift_ins {
                                        root.flag_random_paste_blocked(window, cx);
                                        cx.stop_propagation();
                                    }
                                },
                            ))
                            .child(
                                Input::new(&self.unlock_random_input)
                                    .disabled(submitting)
                                    .on_paste(|_, _, _| true),
                            ),
                    )
                    .when(guard.paste_blocked, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme::crimson())
                                .child("Paste blocked — manual typing required."),
                        )
                    })
                    .when_some(error, |this, err| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme::crimson())
                                .child(err),
                        )
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .pt_2()
                            .child(
                                Button::new("unlock-cancel-random")
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|root, _, _, cx| {
                                        root.close_unlock_modal(cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("unlock-submit-random")
                                    .primary()
                                    .small()
                                    .disabled(!can_submit)
                                    .label(if submitting { "Unlocking..." } else { "Unlock" })
                                    .on_click(cx.listener(move |root, _, _, cx| {
                                        if let Some(UnlockModalState::RandomText {
                                            submitting,
                                            ..
                                        }) = &mut root.unlock_modal
                                        {
                                            *submitting = true;
                                        }
                                        root.ipc.send(IpcCommand::SubmitUnlockChallenge {
                                            block_id: bid_submit.clone(),
                                            response: typed_submit.clone(),
                                        });
                                        cx.notify();
                                    })),
                            ),
                    )
                    .into_any_element()
            }

            UnlockModalState::Passcode {
                block_id,
                block_name,
                input,
                error,
                backoff_until,
                submitting,
            } => {
                let backoff_rem = backoff_until
                    .and_then(|t| t.checked_duration_since(Instant::now()))
                    .map(|d| d.as_secs_f32())
                    .unwrap_or(0.0);
                let disabled = submitting || backoff_rem > 0.0;
                let can_submit = !disabled && !input.is_empty();
                let bid_submit = block_id.clone();

                v_flex()
                    .w_full()
                    .gap_3()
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
                                            .text_base()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(theme::text_primary())
                                            .child(format!("Unlock '{block_name}'")),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::text_secondary())
                                            .child("Enter your configured passcode."),
                                    ),
                            )
                            .child(
                                Button::new("unlock-close-passcode")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::default().path("icons/x.svg").size(px(14.0)))
                                    .on_click(cx.listener(|root, _, _, cx| {
                                        root.close_unlock_modal(cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(Input::new(&self.unlock_passcode_input).disabled(disabled))
                    .when(backoff_rem > 0.0, |this| {
                        this.child(
                            div()
                                .font_family(theme::font_mono())
                                .text_xs()
                                .text_color(theme::amber())
                                .child(format!("Incorrect passcode. Wait {backoff_rem:.1}s")),
                        )
                    })
                    .when(backoff_rem <= 0.0, |this| {
                        this.when_some(error, |inner, err| {
                            inner.child(
                                div()
                                    .text_xs()
                                    .text_color(theme::crimson())
                                    .child(err),
                            )
                        })
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .pt_2()
                            .child(
                                Button::new("unlock-cancel-passcode")
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|root, _, _, cx| {
                                        root.close_unlock_modal(cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("unlock-submit-passcode")
                                    .primary()
                                    .small()
                                    .disabled(!can_submit)
                                    .label(if submitting { "Unlocking..." } else { "Unlock" })
                                    .on_click(cx.listener(move |root, _, _, cx| {
                                        let resp =
                                            root.unlock_passcode_input.read(cx).value().to_string();
                                        if let Some(UnlockModalState::Passcode {
                                            submitting,
                                            ..
                                        }) = &mut root.unlock_modal
                                        {
                                            *submitting = true;
                                        }
                                        root.ipc.send(IpcCommand::SubmitUnlockChallenge {
                                            block_id: bid_submit.clone(),
                                            response: resp,
                                        });
                                        cx.notify();
                                    })),
                            ),
                    )
                    .into_any_element()
            }

            UnlockModalState::Cooldown {
                block_id,
                block_name,
                wait_secs,
                remaining_secs,
                error,
                submitting,
                ..
            } => {
                let total = wait_secs.max(1) as f32;
                let frac = ((total - remaining_secs as f32) / total).clamp(0.0, 1.0);
                let ready = remaining_secs == 0;
                let bid_submit = block_id.clone();

                v_flex()
                    .w_full()
                    .gap_3()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(theme::text_primary())
                                    .child(format!("Unlock '{block_name}'")),
                            )
                            .child(
                                Button::new("unlock-close-cooldown")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::default().path("icons/x.svg").size(px(14.0)))
                                    .on_click(cx.listener(|root, _, _, cx| {
                                        root.close_unlock_modal(cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .font_family(theme::font_mono())
                                    .text_size(px(26.0))
                                    .font_weight(gpui_kit::FontWeight::BOLD)
                                    .text_color(if ready {
                                        theme::emerald()
                                    } else {
                                        theme::amber()
                                    })
                                    .child(if ready {
                                        "Ready to unlock".to_string()
                                    } else {
                                        format_hms(remaining_secs)
                                    }),
                            )
                            .child(
                                div()
                                    .font_family(theme::font_mono())
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child(if ready {
                                        format!(
                                            "{} cooldown complete",
                                            format_duration_human(wait_secs)
                                        )
                                    } else {
                                        format!(
                                            "{} left of {} total wait",
                                            format_duration_human(remaining_secs),
                                            format_duration_human(wait_secs)
                                        )
                                    }),
                            ),
                    )
                    .child(
                        Progress::new("unlock-cooldown-progress")
                            .value(frac * 100.0)
                            .color(if ready {
                                theme::emerald()
                            } else {
                                theme::amber()
                            })
                            .h(px(6.0)),
                    )
                    .when_some(error, |this, err| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme::crimson())
                                .child(err),
                        )
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .pt_2()
                            .child(
                                Button::new("unlock-cancel-cooldown")
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|root, _, _, cx| {
                                        root.close_unlock_modal(cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("unlock-submit-cooldown")
                                    .primary()
                                    .small()
                                    .disabled(submitting || !ready)
                                    .label("Confirm Unlock")
                                    .on_click(cx.listener(move |root, _, _, cx| {
                                        if let Some(UnlockModalState::Cooldown {
                                            submitting,
                                            ..
                                        }) = &mut root.unlock_modal
                                        {
                                            *submitting = true;
                                        }
                                        root.ipc.send(IpcCommand::SubmitUnlockChallenge {
                                            block_id: bid_submit.clone(),
                                            response: String::new(),
                                        });
                                        cx.notify();
                                    })),
                            ),
                    )
                    .into_any_element()
            }
        };

        Some(
            div()
                .id("unlock-modal-backdrop")
                .absolute()
                .top(px(48.0))
                .left_0()
                .right_0()
                .bottom_0()
                .p_4()
                .bg(gpui_kit::hsla(0.0, 0.0, 0.0, 0.68))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    widgets::card()
                        .id("unlock-modal-card")
                        .w_full()
                        .max_w(px(480.0))
                        .max_h(px(520.0))
                        .overflow_y_scrollbar()
                        .p_5()
                        .border_color(theme::border_subtle())
                        .child(body)
                        .with_animation(
                            anim_id,
                            Animation::new(Duration::from_millis(180))
                                .with_easing(|t| cubic_bezier(0.16, 1.0, 0.3, 1.0)(t)),
                            move |el, d| el.opacity(0.3 + 0.7 * d).mt(px((1.0 - d) * 12.0)),
                        ),
                ),
        )
    }
}

/// Applies a candidate edit to `RandomTextInputGuard`, returning `Some(revert_text)` if rejected.
pub(crate) fn process_random_text_edit(
    guard: &mut RandomTextInputGuard,
    random_paste_flagged: &mut bool,
    candidate: &str,
) -> Option<String> {
    if candidate == guard.typed {
        *random_paste_flagged = false;
        return None;
    }
    let events = if *random_paste_flagged {
        *random_paste_flagged = false;
        vec![TextGuardEvent::PasteAttempt]
    } else {
        Vec::new()
    };
    if !guard.apply_edit(&events, candidate) {
        Some(guard.typed.clone())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_char_keystroke_accepted_after_blocked_paste() {
        let mut guard = RandomTextInputGuard::new("hello world".to_string());
        // Simulate flag_random_paste_blocked: blocks paste and clears random_paste_flagged.
        let mut random_paste_flagged = false;
        guard.paste_blocked = true;

        // Immediately type a valid single character; it must be accepted.
        let revert = process_random_text_edit(&mut guard, &mut random_paste_flagged, "h");
        assert_eq!(revert, None);
        assert_eq!(guard.typed, "h");
    }
}
