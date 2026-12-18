//! Dark Obsidian Glass & Light Frosted Glass color palettes for Direct2D.

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: a as f32 / 255.0,
    }
}

pub fn with_alpha(mut c: D2D1_COLOR_F, alpha_scale: f32) -> D2D1_COLOR_F {
    c.a = (c.a * alpha_scale).clamp(0.0, 1.0);
    c
}

#[derive(Debug, Clone, Copy)]
pub struct IslandTheme {
    pub pill_bg: D2D1_COLOR_F,
    pub pill_border: D2D1_COLOR_F,
    pub card_bg: D2D1_COLOR_F,
    pub card_border: D2D1_COLOR_F,
    pub shadow: D2D1_COLOR_F,
    pub text_primary: D2D1_COLOR_F,
    pub text_secondary: D2D1_COLOR_F,
    pub text_muted: D2D1_COLOR_F,
    pub badge_bg: D2D1_COLOR_F,
    pub badge_text: D2D1_COLOR_F,
    pub hover_row_bg: D2D1_COLOR_F,
    pub button_bg: D2D1_COLOR_F,
    pub button_hover_bg: D2D1_COLOR_F,
    pub button_text: D2D1_COLOR_F,
    pub divider: D2D1_COLOR_F,

    pub accent_idle: D2D1_COLOR_F,
    pub accent_recording: D2D1_COLOR_F,
    pub accent_recording_glow: D2D1_COLOR_F,
    pub accent_transcribing: D2D1_COLOR_F,
    pub accent_transcribing_glow: D2D1_COLOR_F,
    pub accent_success: D2D1_COLOR_F,
    pub accent_warning: D2D1_COLOR_F,
}

pub const DARK_THEME: IslandTheme = IslandTheme {
    pill_bg: rgba(15, 16, 21, 236),
    pill_border: rgba(255, 255, 255, 34),
    card_bg: rgba(18, 20, 27, 240),
    card_border: rgba(255, 255, 255, 30),
    shadow: rgba(0, 0, 0, 125),
    text_primary: rgba(246, 248, 252, 250),
    text_secondary: rgba(186, 194, 210, 235),
    text_muted: rgba(130, 139, 158, 220),
    badge_bg: rgba(255, 255, 255, 22),
    badge_text: rgba(214, 220, 235, 235),
    hover_row_bg: rgba(255, 255, 255, 18),
    button_bg: rgba(255, 255, 255, 24),
    button_hover_bg: rgba(255, 255, 255, 42),
    button_text: rgba(242, 245, 250, 245),
    divider: rgba(255, 255, 255, 18),
    accent_idle: rgba(52, 211, 153, 255),
    accent_recording: rgba(255, 69, 58, 255),
    accent_recording_glow: rgba(255, 69, 58, 95),
    accent_transcribing: rgba(96, 165, 250, 255),
    accent_transcribing_glow: rgba(96, 165, 250, 90),
    accent_success: rgba(52, 211, 153, 255),
    accent_warning: rgba(251, 191, 36, 255),
};

pub const LIGHT_THEME: IslandTheme = IslandTheme {
    pill_bg: rgba(250, 251, 254, 242),
    pill_border: rgba(15, 23, 42, 28),
    card_bg: rgba(252, 253, 255, 246),
    card_border: rgba(15, 23, 42, 24),
    shadow: rgba(15, 23, 42, 55),
    text_primary: rgba(18, 24, 38, 250),
    text_secondary: rgba(71, 85, 105, 235),
    text_muted: rgba(120, 134, 156, 220),
    badge_bg: rgba(15, 23, 42, 14),
    badge_text: rgba(51, 65, 85, 235),
    hover_row_bg: rgba(15, 23, 42, 12),
    button_bg: rgba(15, 23, 42, 14),
    button_hover_bg: rgba(15, 23, 42, 26),
    button_text: rgba(18, 24, 38, 245),
    divider: rgba(15, 23, 42, 16),
    accent_idle: rgba(16, 185, 129, 255),
    accent_recording: rgba(239, 68, 68, 255),
    accent_recording_glow: rgba(239, 68, 68, 70),
    accent_transcribing: rgba(59, 130, 246, 255),
    accent_transcribing_glow: rgba(59, 130, 246, 70),
    accent_success: rgba(16, 185, 129, 255),
    accent_warning: rgba(217, 119, 6, 255),
};

pub fn get_theme(name: &str) -> IslandTheme {
    if name.eq_ignore_ascii_case("light") {
        LIGHT_THEME
    } else {
        DARK_THEME
    }
}
