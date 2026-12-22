use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{hsla, px, rgb, rgba, App, Hsla, Pixels, SharedString, Window};

use crate::core::actions::SemanticTone;
use crate::core::prefs::normalize_zoom;

// 3-Tier "Graphite Vault" Dark Surface System (unified with extension UI)
pub const COLOR_CANVAS: u32 = 0x0A0B0E;
pub const COLOR_CARD: u32 = 0x121318;
pub const COLOR_CONTROL: u32 = 0x1A1C23;
pub const COLOR_CONTROL_HOVER: u32 = 0x23262F;
pub const COLOR_CONTROL_ACTIVE: u32 = 0x2B2F3A;

// 1px Hairline Borders & Top-Edge Specular Highlight
pub const COLOR_BORDER_HAIRLINE: u32 = 0x252832;
pub const COLOR_BORDER_SUBTLE: u32 = 0x323644;
pub const COLOR_TOP_HIGHLIGHT: u32 = 0xFFFFFF0D; // rgba(255, 255, 255, 0.05)

// Typography Colors (all verified WCAG AA >= 5.5:1 across all 3 surface tiers)
pub const COLOR_TEXT_PRIMARY: u32 = 0xF3F4F6;
pub const COLOR_TEXT_SECONDARY: u32 = 0xB4B8C4;
pub const COLOR_TEXT_MUTED: u32 = 0x8E93A4;

// Brand & Semantic Status Tokens
// Signal vermilion for icons/badges/indicators (5.3:1+ on all dark surfaces)
pub const COLOR_ACCENT: u32 = 0xF06430;
pub const COLOR_ACCENT_HOVER: u32 = 0xFF7B47;
pub const COLOR_ACCENT_ACTIVE: u32 = 0xA63508;
// Deepened button fill so #FFFFFF labels pass WCAG AA (5.18:1 default, 4.77:1 hover)
pub const COLOR_ACCENT_BTN: u32 = 0xC2410C;
pub const COLOR_ACCENT_BTN_HOVER: u32 = 0xC9471A;

pub const COLOR_EMERALD: u32 = 0x34D399;
pub const COLOR_AMBER: u32 = 0xFBBF24;
pub const COLOR_CRIMSON: u32 = 0xF87171;
pub const COLOR_CRIMSON_BTN: u32 = 0xB91C1C;
pub const COLOR_CRIMSON_BTN_HOVER: u32 = 0xDC2626;
pub const COLOR_CRIMSON_BTN_ACTIVE: u32 = 0x991B1B;

pub const FONT_UI: &str = "Inter";
pub const FONT_MONO: &str = "JetBrains Mono";

pub fn bg_canvas() -> Hsla {
    rgb(COLOR_CANVAS).into()
}

pub fn bg_card() -> Hsla {
    rgb(COLOR_CARD).into()
}

pub fn bg_control() -> Hsla {
    rgb(COLOR_CONTROL).into()
}

pub fn bg_control_hover() -> Hsla {
    rgb(COLOR_CONTROL_HOVER).into()
}

pub fn border_hairline() -> Hsla {
    rgb(COLOR_BORDER_HAIRLINE).into()
}

pub fn border_subtle() -> Hsla {
    rgb(COLOR_BORDER_SUBTLE).into()
}

pub fn top_highlight() -> Hsla {
    rgba(COLOR_TOP_HIGHLIGHT).into()
}

pub fn text_primary() -> Hsla {
    rgb(COLOR_TEXT_PRIMARY).into()
}

pub fn text_secondary() -> Hsla {
    rgb(COLOR_TEXT_SECONDARY).into()
}

pub fn text_muted() -> Hsla {
    rgb(COLOR_TEXT_MUTED).into()
}

pub fn accent() -> Hsla {
    rgb(COLOR_ACCENT).into()
}

pub fn accent_hover() -> Hsla {
    rgb(COLOR_ACCENT_HOVER).into()
}

pub fn accent_soft() -> Hsla {
    let mut c: Hsla = rgb(COLOR_ACCENT).into();
    c.a = 0.16;
    c
}

pub fn emerald() -> Hsla {
    rgb(COLOR_EMERALD).into()
}

pub fn amber() -> Hsla {
    rgb(COLOR_AMBER).into()
}

pub fn crimson() -> Hsla {
    rgb(COLOR_CRIMSON).into()
}

pub fn with_alpha(mut color: Hsla, alpha: f32) -> Hsla {
    color.a = alpha.clamp(0.0, 1.0);
    color
}

pub fn tone_hsla(tone: SemanticTone) -> Hsla {
    match tone {
        SemanticTone::Muted => text_muted(),
        SemanticTone::Secondary => text_secondary(),
        SemanticTone::Sage => emerald(),
        SemanticTone::Ochre => amber(),
        SemanticTone::Vermilion => accent(),
        SemanticTone::Crimson => crimson(),
    }
}

pub fn font_ui() -> SharedString {
    FONT_UI.into()
}

pub fn font_mono() -> SharedString {
    FONT_MONO.into()
}

/// Applies Deadbolt's 3-tier dark surface theme onto `gpui_component::Theme`.
pub fn apply_deadbolt_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = font_ui();
        theme.mono_font_family = font_mono();
        theme.font_size = px(14.0);
        theme.mono_font_size = px(13.0);
        theme.radius = px(8.0);
        theme.radius_lg = px(12.0);
        theme.shadow = true;

        let c = &mut theme.colors;
        c.background = bg_canvas();
        c.foreground = text_primary();
        c.muted = bg_control();
        c.muted_foreground = text_muted();
        c.border = border_hairline();
        c.input = border_subtle();
        c.ring = accent();
        c.caret = accent();
        c.selection = with_alpha(accent(), 0.28);

        c.title_bar = bg_canvas();
        c.title_bar_border = border_hairline();
        c.popover = bg_card();
        c.popover_foreground = text_primary();
        c.overlay = hsla(0.0, 0.0, 0.0, 0.70);

        c.primary = rgb(COLOR_ACCENT_BTN).into();
        c.primary_hover = rgb(COLOR_ACCENT_BTN_HOVER).into();
        c.primary_active = rgb(COLOR_ACCENT_ACTIVE).into();
        c.primary_foreground = rgb(0xFFFFFF).into();

        c.secondary = bg_control();
        c.secondary_hover = bg_control_hover();
        c.secondary_active = rgb(COLOR_CONTROL_ACTIVE).into();
        c.secondary_foreground = text_primary();

        c.button = bg_control();
        c.button_hover = bg_control_hover();
        c.button_active = rgb(COLOR_CONTROL_ACTIVE).into();
        c.button_foreground = text_primary();
        c.button_primary = rgb(COLOR_ACCENT_BTN).into();
        c.button_primary_hover = rgb(COLOR_ACCENT_BTN_HOVER).into();
        c.button_primary_active = rgb(COLOR_ACCENT_ACTIVE).into();
        c.button_primary_foreground = rgb(0xFFFFFF).into();
        c.button_secondary = bg_control();
        c.button_secondary_hover = bg_control_hover();
        c.button_secondary_active = rgb(COLOR_CONTROL_ACTIVE).into();
        c.button_secondary_foreground = text_primary();

        c.success = emerald();
        c.success_foreground = rgb(0x0A0B0E).into();
        c.warning = amber();
        c.warning_foreground = rgb(0x0A0B0E).into();
        c.danger = rgb(COLOR_CRIMSON_BTN).into();
        c.danger_foreground = rgb(0xFFFFFF).into();
        c.info = accent();
        c.info_foreground = rgb(0xFFFFFF).into();

        c.accent = bg_control();
        c.accent_foreground = text_primary();
        c.switch = rgb(COLOR_CONTROL_ACTIVE).into();
        c.switch_thumb = text_primary();
        c.slider_bar = accent();
        c.slider_thumb = rgb(0xFFFFFF).into();
        c.progress_bar = accent();
        c.list = bg_card();
        c.list_hover = bg_control();
        c.list_active = with_alpha(accent(), 0.14);
        c.list_active_border = accent();
        c.scrollbar = bg_canvas();
        c.scrollbar_thumb = rgb(COLOR_BORDER_SUBTLE).into();
        c.scrollbar_thumb_hover = rgb(0x474C5E).into();
    });
}

/// Applies the `85%`–`125%` global UI zoom multiplier via root `rem` sizing.
pub fn apply_zoom(window: &mut Window, zoom_factor: f32) -> Pixels {
    let clamped = normalize_zoom(zoom_factor);
    let rem = px(16.0 * clamped);
    window.set_rem_size(rem);
    rem
}
