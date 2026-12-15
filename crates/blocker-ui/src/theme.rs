use std::fs;

use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, Margin, RichText, Rounding, Stroke,
    TextStyle, Vec2,
};

// Warm Matte Carbon & Signal Vermilion Palette (modern layered surfaces)
pub const BG_CANVAS: Color32 = Color32::from_rgb(0x0B, 0x0B, 0x0A);
pub const BG_TOPBAR: Color32 = Color32::from_rgb(0x12, 0x12, 0x10);
pub const BG_PANEL: Color32 = Color32::from_rgb(0x16, 0x16, 0x14);
pub const BG_ROW: Color32 = Color32::from_rgb(0x1E, 0x1E, 0x1B);
pub const BG_INPUT: Color32 = Color32::from_rgb(0x10, 0x10, 0x0F);
pub const BG_CHECKBOX: Color32 = Color32::from_rgb(0x14, 0x14, 0x12);
pub const BG_BTN_SECONDARY: Color32 = Color32::from_rgb(0x23, 0x23, 0x20);
pub const BG_BTN_HOVER: Color32 = Color32::from_rgb(0x2D, 0x2D, 0x29);
pub const BG_HOVER: Color32 = BG_BTN_HOVER;

pub const BORDER_PANEL: Color32 = Color32::from_rgb(0x2A, 0x2A, 0x26);
pub const BORDER_ROW: Color32 = Color32::from_rgb(0x30, 0x30, 0x2B);
pub const BORDER_INPUT: Color32 = Color32::from_rgb(0x3A, 0x3A, 0x34);
pub const BORDER_CHECKBOX: Color32 = Color32::from_rgb(0x46, 0x46, 0x3F);
pub const BORDER_BTN_SECONDARY: Color32 = Color32::from_rgb(0x36, 0x36, 0x30);
pub const BORDER_BTN_HOVER: Color32 = Color32::from_rgb(0x4A, 0x4A, 0x42);
pub const DIVIDER: Color32 = BORDER_PANEL;

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xEE, 0xEC, 0xE6);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0xA3, 0xA0, 0x96);
pub const TEXT_LABEL: Color32 = Color32::from_rgb(0x8E, 0x8B, 0x82);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x6C, 0x69, 0x61);

pub const ACCENT_VERMILION: Color32 = Color32::from_rgb(0xE8, 0x5D, 0x2A);
pub const ACCENT_VERMILION_HOVER: Color32 = Color32::from_rgb(0xF2, 0x6D, 0x3D);
pub const ACCENT_SAGE: Color32 = Color32::from_rgb(0x4D, 0x9A, 0x6A);
pub const ACCENT_OCHRE: Color32 = Color32::from_rgb(0xD9, 0x9B, 0x26);
pub const ACCENT_CRIMSON: Color32 = Color32::from_rgb(0xC9, 0x3B, 0x3B);

pub const MODAL_ROUNDING: Rounding = Rounding::same(10.0);
pub const PANEL_ROUNDING: Rounding = Rounding::same(8.0);
pub const CONTROL_ROUNDING: Rounding = Rounding::same(6.0);
pub const PILL_ROUNDING: Rounding = Rounding::same(999.0);

fn load_first_available_font(paths: &[&str]) -> Option<FontData> {
    for path in paths {
        if let Ok(bytes) = fs::read(path) {
            return Some(FontData::from_owned(bytes));
        }
    }
    None
}

fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    if let Some(ui_font) = load_first_available_font(&[
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\bahnschrift.ttf",
        r"C:\Windows\Fonts\segoeuib.ttf",
    ]) {
        fonts.font_data.insert("win_ui".to_owned(), ui_font);
        if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
            family.insert(0, "win_ui".to_owned());
        }
    }

    if let Some(bold_font) = load_first_available_font(&[
        r"C:\Windows\Fonts\segoeuib.ttf",
        r"C:\Windows\Fonts\bahnschrift.ttf",
    ]) {
        fonts
            .font_data
            .insert("win_ui_bold".to_owned(), bold_font);
        fonts
            .families
            .insert(FontFamily::Name("display".into()), vec!["win_ui_bold".to_owned()]);
    }

    if let Some(mono_font) = load_first_available_font(&[
        r"C:\Windows\Fonts\cascadiamono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
        r"C:\Windows\Fonts\consolab.ttf",
    ]) {
        fonts
            .font_data
            .insert("win_mono".to_owned(), mono_font);
        if let Some(family) = fonts.families.get_mut(&FontFamily::Monospace) {
            family.insert(0, "win_mono".to_owned());
        }
    }

    ctx.set_fonts(fonts);
}

pub fn apply_precision_theme(ctx: &egui::Context) {
    configure_fonts(ctx);

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_CANVAS;
    visuals.window_fill = BG_PANEL;
    visuals.extreme_bg_color = BG_INPUT;
    visuals.faint_bg_color = BG_ROW;
    visuals.code_bg_color = BG_INPUT;
    visuals.override_text_color = Some(TEXT_PRIMARY);

    visuals.window_rounding = MODAL_ROUNDING;
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER_PANEL);
    visuals.window_shadow = egui::epaint::Shadow {
        offset: Vec2::new(0.0, 10.0),
        blur: 28.0,
        spread: 0.0,
        color: Color32::from_black_alpha(150),
    };
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: Vec2::new(0.0, 6.0),
        blur: 18.0,
        spread: 0.0,
        color: Color32::from_black_alpha(130),
    };
    visuals.menu_rounding = CONTROL_ROUNDING;

    visuals.selection.bg_fill = ACCENT_VERMILION.gamma_multiply(0.28);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_VERMILION);

    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.weak_bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_PANEL);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);
    visuals.widgets.noninteractive.rounding = CONTROL_ROUNDING;

    // Unchecked checkboxes read `inactive.bg_fill` + `inactive.bg_stroke`;
    // secondary buttons read `inactive.weak_bg_fill` + `inactive.bg_stroke`.
    visuals.widgets.inactive.bg_fill = BG_CHECKBOX;
    visuals.widgets.inactive.weak_bg_fill = BG_BTN_SECONDARY;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_CHECKBOX);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.5_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.rounding = CONTROL_ROUNDING;

    visuals.widgets.hovered.bg_fill = BG_BTN_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_BTN_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_BTN_HOVER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
    visuals.widgets.hovered.rounding = CONTROL_ROUNDING;

    visuals.widgets.active.bg_fill = ACCENT_VERMILION.gamma_multiply(0.25);
    visuals.widgets.active.weak_bg_fill = BG_BTN_HOVER;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_VERMILION);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
    visuals.widgets.active.rounding = CONTROL_ROUNDING;

    visuals.widgets.open.bg_fill = BG_BTN_SECONDARY;
    visuals.widgets.open.weak_bg_fill = BG_BTN_SECONDARY;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT_VERMILION);
    visuals.widgets.open.rounding = CONTROL_ROUNDING;

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.text_styles.insert(
        TextStyle::Body,
        egui::FontId::new(13.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Button,
        egui::FontId::new(13.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        egui::FontId::new(11.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        egui::FontId::new(13.0, FontFamily::Monospace),
    );
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.interact_size.y = 29.0;
    ctx.set_style(style);
}

/// Generates a crisp 32x32 RGBA program icon: geometric deadbolt/keyhole mark in Signal Vermilion.
pub fn generate_app_icon() -> egui::IconData {
    const SIZE: usize = 32;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];

    let set_px = |buf: &mut [u8], x: usize, y: usize, col: Color32| {
        if x < SIZE && y < SIZE {
            let idx = (y * SIZE + x) * 4;
            buf[idx] = col.r();
            buf[idx + 1] = col.g();
            buf[idx + 2] = col.b();
            buf[idx + 3] = col.a();
        }
    };

    for y in 0..SIZE {
        for x in 0..SIZE {
            set_px(&mut rgba, x, y, BG_CANVAS);
        }
    }

    for i in 2..30 {
        set_px(&mut rgba, i, 2, BORDER_PANEL);
        set_px(&mut rgba, i, 29, BORDER_PANEL);
        set_px(&mut rgba, 2, i, BORDER_PANEL);
        set_px(&mut rgba, 29, i, BORDER_PANEL);
    }

    for y in 6..26 {
        for x in 6..20 {
            let corner = (x == 6 || x == 19) && (y == 6 || y == 25);
            if !corner {
                set_px(&mut rgba, x, y, ACCENT_VERMILION);
            }
        }
    }

    for y in 13..19 {
        for x in 20..27 {
            set_px(&mut rgba, x, y, ACCENT_VERMILION);
        }
    }
    for y in 14..18 {
        set_px(&mut rgba, 25, y, TEXT_PRIMARY);
    }

    for y in 10..22 {
        for x in 10..16 {
            let dx = x as f32 - 12.5;
            let dy = y as f32 - 13.0;
            let in_circle = dx * dx + dy * dy <= 6.25;
            let in_slot = y >= 15 && y <= 21 && x >= 12 && x <= 13;
            if in_circle || in_slot {
                set_px(&mut rgba, x, y, BG_CANVAS);
            }
        }
    }

    egui::IconData {
        rgba,
        width: SIZE as u32,
        height: SIZE as u32,
    }
}

/// Paints the matching crisp geometric deadbolt emblem inline via `egui::Painter`.
pub fn paint_deadbolt_mark(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let p = ui.painter();
    let unit = size / 16.0;

    let body = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 2.0 * unit, rect.top() + 2.5 * unit),
        egui::pos2(rect.left() + 10.0 * unit, rect.top() + 13.5 * unit),
    );
    p.rect_filled(body, Rounding::same(2.0), ACCENT_VERMILION);

    let bolt = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 10.0 * unit, rect.top() + 6.2 * unit),
        egui::pos2(rect.left() + 14.5 * unit, rect.top() + 9.8 * unit),
    );
    p.rect_filled(bolt, Rounding::same(1.0), ACCENT_VERMILION);

    p.circle_filled(
        egui::pos2(rect.left() + 6.0 * unit, rect.top() + 6.6 * unit),
        1.5 * unit,
        BG_TOPBAR,
    );
    let slot = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 5.3 * unit, rect.top() + 7.4 * unit),
        egui::pos2(rect.left() + 6.7 * unit, rect.top() + 11.2 * unit),
    );
    p.rect_filled(slot, Rounding::ZERO, BG_TOPBAR);
}

pub fn panel_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER_PANEL))
        .rounding(PANEL_ROUNDING)
        .inner_margin(Margin::same(16.0))
}

pub fn modal_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER_INPUT))
        .rounding(MODAL_ROUNDING)
        .shadow(egui::epaint::Shadow {
            offset: Vec2::new(0.0, 12.0),
            blur: 32.0,
            spread: 0.0,
            color: Color32::from_black_alpha(165),
        })
        .inner_margin(Margin::same(20.0))
}

pub fn popover_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER_INPUT))
        .rounding(MODAL_ROUNDING)
        .shadow(egui::epaint::Shadow {
            offset: Vec2::new(0.0, 10.0),
            blur: 26.0,
            spread: 0.0,
            color: Color32::from_black_alpha(160),
        })
        .inner_margin(Margin::same(18.0))
}

pub fn row_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(BG_ROW)
        .stroke(Stroke::new(1.0_f32, BORDER_ROW))
        .rounding(CONTROL_ROUNDING)
        .inner_margin(Margin::symmetric(12.0, 10.0))
}

pub fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text.to_ascii_uppercase())
            .size(11.0)
            .strong()
            .color(TEXT_LABEL),
    );
}

pub fn hairline_divider(ui: &mut egui::Ui) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, Rounding::ZERO, DIVIDER);
}

pub fn status_tag(ui: &mut egui::Ui, text: &str, fg: Color32) {
    let bg = fg.gamma_multiply(0.16);
    egui::Frame::none()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, fg.gamma_multiply(0.40)))
        .rounding(PILL_ROUNDING)
        .inner_margin(Margin::symmetric(8.0, 2.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.5).strong().color(fg));
        });
}

pub fn status_dot_pill(ui: &mut egui::Ui, text: &str, dot_col: Color32) -> egui::Response {
    egui::Frame::none()
        .fill(BG_ROW)
        .stroke(Stroke::new(1.0_f32, BORDER_ROW))
        .rounding(PILL_ROUNDING)
        .inner_margin(Margin::symmetric(9.0, 4.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (dot_rect, _) =
                    ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
                ui.painter()
                    .circle_filled(dot_rect.center(), 3.5, dot_col);
                ui.label(
                    RichText::new(text)
                        .size(11.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
            });
        })
        .response
}

pub fn accent_row(
    ui: &mut egui::Ui,
    accent: Color32,
    fill: Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let resp = egui::Frame::none()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, BORDER_ROW))
        .rounding(PANEL_ROUNDING)
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.add_space(7.0);
                ui.vertical(|ui| {
                    add_contents(ui);
                });
            });
        });

    let rect = resp.response.rect;
    let bar_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 4.0, rect.top() + 8.0),
        egui::pos2(rect.left() + 7.0, rect.bottom() - 8.0),
    );
    ui.painter().rect_filled(bar_rect, PILL_ROUNDING, accent);
}

pub fn vermilion_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    vermilion_button_enabled(ui, true, label)
}

pub fn vermilion_button_enabled(ui: &mut egui::Ui, enabled: bool, label: &str) -> egui::Response {
    let resp = ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).strong().color(if enabled {
            Color32::WHITE
        } else {
            TEXT_MUTED
        }))
        .fill(if enabled {
            ACCENT_VERMILION
        } else {
            BG_BTN_SECONDARY
        })
        .stroke(Stroke::new(
            1.0_f32,
            if enabled {
                ACCENT_VERMILION_HOVER
            } else {
                BORDER_BTN_SECONDARY
            },
        ))
        .rounding(CONTROL_ROUNDING),
    );
    if resp.hovered() && enabled {
        ui.painter().rect_filled(
            resp.rect,
            CONTROL_ROUNDING,
            ACCENT_VERMILION_HOVER.gamma_multiply(0.18),
        );
    }
    resp
}

pub fn secondary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    secondary_button_enabled(ui, true, label)
}

pub fn secondary_button_enabled(ui: &mut egui::Ui, enabled: bool, label: &str) -> egui::Response {
    ui.scope(|ui| {
        let widgets = &mut ui.style_mut().visuals.widgets;
        widgets.inactive.weak_bg_fill = BG_BTN_SECONDARY;
        widgets.inactive.bg_fill = BG_BTN_SECONDARY;
        widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_BTN_SECONDARY);
        widgets.hovered.weak_bg_fill = BG_BTN_HOVER;
        widgets.hovered.bg_fill = BG_BTN_HOVER;
        widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_BTN_HOVER);
        let col = if enabled { TEXT_PRIMARY } else { TEXT_MUTED };
        ui.add_enabled(
            enabled,
            egui::Button::new(RichText::new(label).color(col)).rounding(CONTROL_ROUNDING),
        )
    })
    .inner
}

pub fn secondary_small_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    ui.scope(|ui| {
        let widgets = &mut ui.style_mut().visuals.widgets;
        widgets.inactive.weak_bg_fill = BG_BTN_SECONDARY;
        widgets.inactive.bg_fill = BG_BTN_SECONDARY;
        widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_BTN_SECONDARY);
        widgets.hovered.weak_bg_fill = BG_BTN_HOVER;
        widgets.hovered.bg_fill = BG_BTN_HOVER;
        widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_BTN_HOVER);
        ui.add_enabled(
            enabled,
            egui::Button::new(
                RichText::new(label)
                    .size(12.0)
                    .color(if enabled { TEXT_PRIMARY } else { TEXT_MUTED }),
            )
            .min_size(Vec2::new(0.0, 24.0))
            .rounding(CONTROL_ROUNDING),
        )
    })
    .inner
}

pub fn danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
            .fill(ACCENT_CRIMSON)
            .stroke(Stroke::new(1.0_f32, ACCENT_CRIMSON.gamma_multiply(1.25)))
            .rounding(CONTROL_ROUNDING),
    )
}

pub fn icon_close_button(ui: &mut egui::Ui, tooltip: &str) -> egui::Response {
    icon_close_button_enabled(ui, true, tooltip)
}

pub fn icon_close_button_enabled(
    ui: &mut egui::Ui,
    enabled: bool,
    tooltip: &str,
) -> egui::Response {
    let btn = egui::Button::new(
        RichText::new("×")
            .size(15.0)
            .color(if enabled { TEXT_SECONDARY } else { TEXT_MUTED }),
    )
    .fill(Color32::TRANSPARENT)
    .stroke(Stroke::NONE)
    .rounding(CONTROL_ROUNDING)
    .min_size(Vec2::new(24.0, 24.0));
    let resp = ui.add_enabled(enabled, btn);
    if resp.hovered() && enabled {
        ui.painter()
            .rect_filled(resp.rect, CONTROL_ROUNDING, BG_BTN_HOVER.gamma_multiply(0.7));
    }
    resp.on_hover_text(tooltip)
}

pub fn nav_tab(ui: &mut egui::Ui, active: bool, label: &str) -> egui::Response {
    let text_col = if active { TEXT_PRIMARY } else { TEXT_SECONDARY };
    let fill = if active {
        BG_BTN_SECONDARY
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if active {
        Stroke::new(1.0_f32, BORDER_BTN_SECONDARY)
    } else {
        Stroke::NONE
    };
    let resp = ui.add(
        egui::Button::new(RichText::new(label).size(13.0).strong().color(text_col))
            .fill(fill)
            .stroke(stroke)
            .rounding(CONTROL_ROUNDING)
            .min_size(Vec2::new(0.0, 30.0)),
    );
    if resp.hovered() && !active {
        ui.painter().rect_filled(
            resp.rect,
            CONTROL_ROUNDING,
            BG_BTN_HOVER.gamma_multiply(0.55),
        );
    }
    if active {
        ui.painter().line_segment(
            [
                egui::pos2(resp.rect.left() + 10.0, resp.rect.bottom() - 2.0),
                egui::pos2(resp.rect.right() - 10.0, resp.rect.bottom() - 2.0),
            ],
            Stroke::new(2.0_f32, ACCENT_VERMILION),
        );
    }
    resp
}

pub fn sub_tab(ui: &mut egui::Ui, active: bool, label: &str) -> egui::Response {
    let col = if active { TEXT_PRIMARY } else { TEXT_SECONDARY };
    let resp = ui.add(
        egui::Button::new(RichText::new(label).size(13.0).strong().color(col))
            .fill(if active {
                BG_ROW
            } else {
                Color32::TRANSPARENT
            })
            .stroke(Stroke::NONE)
            .rounding(CONTROL_ROUNDING)
            .min_size(Vec2::new(0.0, 28.0)),
    );
    if resp.hovered() && !active {
        ui.painter().rect_filled(
            resp.rect,
            CONTROL_ROUNDING,
            BG_BTN_HOVER.gamma_multiply(0.45),
        );
    }
    if active {
        ui.painter().line_segment(
            [
                egui::pos2(resp.rect.left() + 8.0, resp.rect.bottom() - 1.5),
                egui::pos2(resp.rect.right() - 8.0, resp.rect.bottom() - 1.5),
            ],
            Stroke::new(2.0_f32, ACCENT_VERMILION),
        );
    }
    resp
}

pub fn toggle_switch(ui: &mut egui::Ui, checked: &mut bool, label: &str) -> egui::Response {
    toggle_switch_enabled(ui, true, checked, label)
}

pub fn toggle_switch_enabled(
    ui: &mut egui::Ui,
    enabled: bool,
    checked: &mut bool,
    label: &str,
) -> egui::Response {
    let resp = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 9.0;
            let switch_size = Vec2::new(34.0, 18.0);
            let (rect, switch_resp) =
                ui.allocate_exact_size(switch_size, if enabled { egui::Sense::click() } else { egui::Sense::hover() });

            let track_fill = if !enabled {
                if *checked {
                    ACCENT_VERMILION.gamma_multiply(0.35)
                } else {
                    BG_INPUT
                }
            } else if *checked {
                ACCENT_VERMILION
            } else if switch_resp.hovered() {
                BG_BTN_HOVER
            } else {
                BG_BTN_SECONDARY
            };
            let track_stroke = if *checked && enabled {
                Stroke::new(1.0_f32, ACCENT_VERMILION_HOVER)
            } else {
                Stroke::new(1.0_f32, BORDER_CHECKBOX)
            };

            ui.painter()
                .rect_filled(rect, PILL_ROUNDING, track_fill);
            ui.painter()
                .rect_stroke(rect, PILL_ROUNDING, track_stroke);

            let knob_x = if *checked {
                rect.right() - 9.0
            } else {
                rect.left() + 9.0
            };
            let knob_col = if enabled {
                if *checked {
                    Color32::WHITE
                } else {
                    TEXT_SECONDARY
                }
            } else {
                TEXT_MUTED
            };
            ui.painter()
                .circle_filled(egui::pos2(knob_x, rect.center().y), 6.5, knob_col);

            let lbl_resp = ui.add(
                egui::Label::new(
                    RichText::new(label)
                        .size(13.0)
                        .color(if enabled { TEXT_PRIMARY } else { TEXT_MUTED }),
                )
                .sense(if enabled {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                }),
            );

            let mut combined = switch_resp.union(lbl_resp);
            if enabled && combined.clicked() {
                *checked = !*checked;
                combined.mark_changed();
            }
            combined
        })
        .inner;
    resp
}

pub fn text_input<'a>(ui: &mut egui::Ui, edit: egui::TextEdit<'a>) -> egui::Response {
    text_input_enabled(ui, true, edit)
}

pub fn text_input_enabled<'a>(
    ui: &mut egui::Ui,
    enabled: bool,
    edit: egui::TextEdit<'a>,
) -> egui::Response {
    ui.scope(|ui| {
        let visuals = &mut ui.style_mut().visuals;
        visuals.extreme_bg_color = BG_INPUT;
        visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_VERMILION);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_INPUT);
        visuals.widgets.inactive.rounding = CONTROL_ROUNDING;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_BTN_HOVER);
        visuals.widgets.hovered.rounding = CONTROL_ROUNDING;
        ui.add_enabled(enabled, edit.margin(Margin::symmetric(8.0, 5.0)))
    })
    .inner
}

/// Wraps a segmented toggle group in a `#10100F` track with a `1px #30302B` border.
pub fn segmented_track(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none()
        .fill(BG_INPUT)
        .stroke(Stroke::new(1.0_f32, BORDER_ROW))
        .rounding(CONTROL_ROUNDING)
        .inner_margin(Margin::same(3.0))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
                add_contents(ui);
            });
        });
}

/// Renders one clickable segment inside `segmented_track`.
pub fn segmented_option(
    ui: &mut egui::Ui,
    enabled: bool,
    selected: bool,
    label: &str,
) -> egui::Response {
    let (fill, stroke, text_col) = if selected {
        (
            ACCENT_VERMILION.gamma_multiply(0.22),
            Stroke::new(1.0_f32, ACCENT_VERMILION),
            TEXT_PRIMARY,
        )
    } else {
        (
            Color32::TRANSPARENT,
            Stroke::NONE,
            TEXT_SECONDARY,
        )
    };
    let btn = egui::Button::new(
        RichText::new(label)
            .size(12.5)
            .strong()
            .color(if enabled { text_col } else { TEXT_MUTED }),
    )
    .fill(fill)
    .stroke(stroke)
    .rounding(Rounding::same(4.0))
    .min_size(Vec2::new(0.0, 24.0));
    let resp = ui.add_enabled(enabled, btn);
    if resp.hovered() && enabled && !selected {
        ui.painter()
            .rect_filled(resp.rect, Rounding::same(4.0), BG_BTN_HOVER.gamma_multiply(0.6));
    }
    resp
}

pub fn progress_bar(ui: &mut egui::Ui, fraction: f32, fill: Color32, height: f32) {
    let clamped = fraction.clamp(0.0, 1.0);
    let width = ui.available_width().max(60.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::hover());
    let rounding = Rounding::same(height * 0.5);
    ui.painter().rect_filled(rect, rounding, BG_INPUT);
    ui.painter()
        .rect_stroke(rect, rounding, Stroke::new(1.0_f32, BORDER_ROW));
    if clamped > 0.0 {
        let fill_w = (rect.width() * clamped).max(height);
        let fill_rect = egui::Rect::from_min_size(
            rect.min,
            Vec2::new(fill_w.min(rect.width()), rect.height()),
        );
        ui.painter().rect_filled(fill_rect, rounding, fill);
    }
}
