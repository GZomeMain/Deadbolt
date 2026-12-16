use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{h_flex, v_flex, Disableable as _, Icon, Sizable as _};
use gpui_kit::{div, prelude::FluentBuilder as _, px, Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, StatefulInteractiveElement as _, Styled as _};
use shared::schema::{normalize_domain, BlockMode, BlockRule, WebsiteRule};
use crate::core::guards::UiImmutabilityGuards;
use crate::core::presets::{merge_domains, WEBSITE_CATEGORY_PACKS};
use crate::theme;
use crate::ui::shell::DeadboltRoot;
use crate::ui::widgets;
use super::{SitePackGaming, SitePackNews, SitePackSocial, SitePackVideo, LOCKED_TOOLTIP};

impl DeadboltRoot {
    pub(super) fn render_editor_websites_tab(
        &self,
        locked: bool,
        existing_rule: Option<&BlockRule>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(ed) = &self.editor else {
            return div().into_any_element();
        };
        let web_enabled = ed.profile.rule.websites.is_some();
        let can_disable = UiImmutabilityGuards::can_disable_websites(locked, existing_rule);
        let toggle_enabled = !web_enabled || can_disable;

        let mut root_col = v_flex()
            .w_full()
            .gap_3()
            .on_action(cx.listener(|root, _: &SitePackSocial, _, cx| {
                if let Some(ed) = &mut root.editor {
                    if let Some(web) = &mut ed.profile.rule.websites {
                        merge_domains(&mut web.domains, WEBSITE_CATEGORY_PACKS[0].domains);
                        cx.notify();
                    }
                }
            }))
            .on_action(cx.listener(|root, _: &SitePackVideo, _, cx| {
                if let Some(ed) = &mut root.editor {
                    if let Some(web) = &mut ed.profile.rule.websites {
                        merge_domains(&mut web.domains, WEBSITE_CATEGORY_PACKS[1].domains);
                        cx.notify();
                    }
                }
            }))
            .on_action(cx.listener(|root, _: &SitePackGaming, _, cx| {
                if let Some(ed) = &mut root.editor {
                    if let Some(web) = &mut ed.profile.rule.websites {
                        merge_domains(&mut web.domains, WEBSITE_CATEGORY_PACKS[2].domains);
                        cx.notify();
                    }
                }
            }))
            .on_action(cx.listener(|root, _: &SitePackNews, _, cx| {
                if let Some(ed) = &mut root.editor {
                    if let Some(web) = &mut ed.profile.rule.websites {
                        merge_domains(&mut web.domains, WEBSITE_CATEGORY_PACKS[3].domains);
                        cx.notify();
                    }
                }
            }))
            .child({
                let sw = Switch::new("ed-web-enable")
                    .checked(web_enabled)
                    .disabled(!toggle_enabled)
                    .label("Website blocking")
                    .on_change(cx.listener(|root, next, _, cx| {
                        if let Some(ed) = &mut root.editor {
                            if *next {
                                ed.profile.rule.websites = Some(WebsiteRule {
                                    mode: BlockMode::Blocklist,
                                    domains: vec![],
                                });
                            } else {
                                ed.profile.rule.websites = None;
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

        let Some(web) = &ed.profile.rule.websites else {
            return root_col.into_any_element();
        };

        let can_allow =
            UiImmutabilityGuards::can_change_website_mode(locked, existing_rule, BlockMode::Allowlist);
        let can_block =
            UiImmutabilityGuards::can_change_website_mode(locked, existing_rule, BlockMode::Blocklist);
        let can_add_dom = UiImmutabilityGuards::can_add_website_domain(locked, existing_rule);
        let input_non_empty = !self.website_input.read(cx).value().trim().is_empty();

        root_col = root_col
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_secondary())
                            .child("Mode"),
                    )
                    .child(
                        widgets::segmented_track()
                            .child({
                                let b = widgets::segmented_button(
                                    "web-mode-block",
                                    "Block listed",
                                    web.mode == BlockMode::Blocklist,
                                    can_block,
                                )
                                .when(can_block, |btn| {
                                    btn.on_click(cx.listener(|root, _, _, cx| {
                                        if let Some(ed) = &mut root.editor {
                                            if let Some(w) = &mut ed.profile.rule.websites {
                                                w.mode = BlockMode::Blocklist;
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
                            })
                            .child({
                                let b = widgets::segmented_button(
                                    "web-mode-allow",
                                    "Allow only listed",
                                    web.mode == BlockMode::Allowlist,
                                    can_allow,
                                )
                                .when(can_allow, |btn| {
                                    btn.on_click(cx.listener(|root, _, _, cx| {
                                        if let Some(ed) = &mut root.editor {
                                            if let Some(w) = &mut ed.profile.rule.websites {
                                                w.mode = BlockMode::Allowlist;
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
                            }),
                    ),
            )
            .child(widgets::section_label("DOMAINS"))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        div().w(px(280.0)).child(
                            Input::new(&self.website_input)
                                .small()
                                .disabled(!can_add_dom),
                        ),
                    )
                    .child({
                        let btn = Button::new("web-add-btn")
                            .small()
                            .disabled(!can_add_dom || !input_non_empty)
                            .label("Add")
                            .on_click(cx.listener(|root, _, window, cx| {
                                let raw = root.website_input.read(cx).value().to_string();
                                let mut added_any = false;
                                let mut bad_tokens = Vec::new();
                                if let Some(ed) = &mut root.editor {
                                    if let Some(web) = &mut ed.profile.rule.websites {
                                        for token in raw
                                            .split(|c: char| c == ',' || c.is_whitespace())
                                            .filter(|t| !t.trim().is_empty())
                                        {
                                            if let Some(norm) = normalize_domain(token) {
                                                if !web
                                                    .domains
                                                    .iter()
                                                    .any(|d| d.eq_ignore_ascii_case(&norm))
                                                {
                                                    web.domains.push(norm);
                                                }
                                                added_any = true;
                                            } else {
                                                bad_tokens.push(token.trim().to_string());
                                            }
                                        }
                                    }
                                }
                                if added_any && bad_tokens.is_empty() {
                                    root.website_input
                                        .update(cx, |s, cx| s.set_value("", window, cx));
                                } else if !bad_tokens.is_empty() {
                                    if added_any {
                                        let rest = bad_tokens.join(", ");
                                        root.website_input
                                            .update(cx, |s, cx| s.set_value(rest, window, cx));
                                    }
                                    root.push_toast(
                                        "Invalid Domain",
                                        format!("Invalid domain(s): {}", bad_tokens.join(", ")),
                                        true,
                                        cx,
                                    );
                                }
                                cx.notify();
                            }));
                        if !can_add_dom {
                            btn.tooltip(LOCKED_TOOLTIP)
                        } else {
                            btn
                        }
                    })
                    .child(
                        Button::new("web-add-pack-btn")
                            .small()
                            .disabled(!can_add_dom)
                            .label("+ Add Pack")
                            .icon(
                                Icon::default()
                                    .path("icons/chevron-down.svg")
                                    .size(px(12.0)),
                            )
                            .dropdown_menu(|menu, _, _| {
                                menu.menu(WEBSITE_CATEGORY_PACKS[0].label, Box::new(SitePackSocial))
                                    .menu(WEBSITE_CATEGORY_PACKS[1].label, Box::new(SitePackVideo))
                                    .menu(WEBSITE_CATEGORY_PACKS[2].label, Box::new(SitePackGaming))
                                    .menu(WEBSITE_CATEGORY_PACKS[3].label, Box::new(SitePackNews))
                            }),
                    ),
            )
            .child(if web.domains.is_empty() {
                widgets::inset_row()
                    .p_3()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child("No domains added."),
                    )
                    .into_any_element()
            } else {
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .children(web.domains.iter().map(|dom| {
                        let can_rm = UiImmutabilityGuards::can_remove_website_domain(
                            locked,
                            existing_rule,
                            dom,
                        );
                        let dom_rm = dom.clone();
                        let btn = Button::new(ElementId::Name(format!("rm-dom-{dom}").into()))
                            .ghost()
                            .xsmall()
                            .disabled(!can_rm)
                            .icon(Icon::default().path("icons/x.svg").size(px(12.0)))
                            .on_click(cx.listener(move |root, _, _, cx| {
                                if let Some(ed) = &mut root.editor {
                                    if let Some(w) = &mut ed.profile.rule.websites {
                                        w.domains.retain(|d| d != &dom_rm);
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
                                        div()
                                            .font_family(theme::font_mono())
                                            .text_xs()
                                            .text_color(theme::text_primary())
                                            .child(dom.clone()),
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
