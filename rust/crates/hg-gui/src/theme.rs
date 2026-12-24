//! Visual design tokens from `DESIGN.md` / `src/index.css` and egui styling.

use egui::{Color32, Context, FontData, FontDefinitions, FontFamily, FontId, TextStyle};
use std::sync::Arc;

pub const SIDEBAR_WIDTH: f32 = 214.0;
pub const SIDEBAR_COLLAPSED_WIDTH: f32 = 64.0;
pub const TOOLBAR_HEIGHT: f32 = 48.0;
pub const CONTENT_MAX_WIDTH: f32 = 1180.0;
pub const SETTINGS_MAX_WIDTH: f32 = 840.0;
pub const SPACING: [f32; 7] = [4.0, 8.0, 12.0, 16.0, 20.0, 24.0, 32.0];
pub const FONT_HEADING: f32 = 28.0;
pub const FONT_BODY: f32 = 13.0;
pub const FONT_LABEL: f32 = 12.0;
pub const FONT_CAPTION: f32 = 11.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub fn parse(value: &str) -> Self {
        match value {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }
    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }
    pub fn toggled(self) -> Self {
        if self == Self::Dark {
            Self::Light
        } else {
            Self::Dark
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PosterSize {
    Small,
    Standard,
    Large,
    ExtraLarge,
}

impl PosterSize {
    pub const ALL: [Self; 4] = [Self::Small, Self::Standard, Self::Large, Self::ExtraLarge];
    pub fn parse(value: &str) -> Self {
        match value {
            "small" => Self::Small,
            "large" => Self::Large,
            "extra-large" => Self::ExtraLarge,
            _ => Self::Standard,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Standard => "standard",
            Self::Large => "large",
            Self::ExtraLarge => "extra-large",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Small => "小",
            Self::Standard => "标准",
            Self::Large => "大",
            Self::ExtraLarge => "特大",
        }
    }
    /// Matches `:root[data-poster-size] { --poster-scale }` in `src/index.css`.
    pub fn scale(self) -> f32 {
        match self {
            Self::Small => 0.8,
            Self::Standard => 1.0,
            Self::Large => 1.3,
            Self::ExtraLarge => 1.6,
        }
    }
    pub fn poster_width(self, available: f32) -> f32 {
        (available * 0.10).clamp(150.0, 300.0) * self.scale()
    }
    pub fn card_min_width(self) -> f32 {
        150.0 * self.scale()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub canvas: Color32,
    pub sidebar: Color32,
    pub sidebar_hover: Color32,
    pub sidebar_active: Color32,
    pub surface: Color32,
    pub card: Color32,
    pub inset: Color32,
    pub hover: Color32,
    pub input: Color32,
    pub text: Color32,
    pub text_secondary: Color32,
    pub text_tertiary: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_soft: Color32,
    pub accent_text: Color32,
    pub accent_border: Color32,
    pub success: Color32,
    pub success_bg: Color32,
    pub danger: Color32,
    pub danger_bg: Color32,
    pub danger_border: Color32,
    pub warning: Color32,
    pub border: Color32,
    pub border_muted: Color32,
    pub border_strong: Color32,
    pub selection: Color32,
    pub focus_ring: Color32,
    pub scrim: Color32,
    pub skeleton: Color32,
    pub dark: bool,
}

fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb(
        ((rgb >> 16) & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        (rgb & 0xff) as u8,
    )
}

pub fn light_palette() -> Palette {
    Palette {
        canvas: hex(0xfaf9f7),
        sidebar: hex(0xf0eeeb),
        sidebar_hover: hex(0xe7e4e0),
        sidebar_active: hex(0xe8ded9),
        surface: hex(0xffffff),
        card: hex(0xffffff),
        inset: hex(0xf0eeeb),
        hover: hex(0xf1efec),
        input: hex(0xffffff),
        text: hex(0x252523),
        text_secondary: hex(0x686661),
        text_tertiary: hex(0x77736c),
        accent: hex(0xc8383d),
        accent_hover: hex(0xae2b31),
        accent_soft: hex(0xfae9e7),
        accent_text: hex(0xa5292e),
        accent_border: hex(0xdfaaa6),
        success: hex(0x33745c),
        success_bg: hex(0xeaf2ec),
        danger: hex(0xba3438),
        danger_bg: hex(0xfae9e7),
        danger_border: hex(0xedc6c3),
        warning: hex(0x9a681e),
        border: hex(0xe4e1dc),
        border_muted: hex(0xefede9),
        border_strong: hex(0xc8c3bd),
        selection: hex(0xefd0ce),
        focus_ring: Color32::from_rgba_unmultiplied(0xc8, 0x38, 0x3d, 0x80),
        scrim: Color32::from_rgba_unmultiplied(0x29, 0x23, 0x1b, 0x40),
        skeleton: hex(0xeeebe6),
        dark: false,
    }
}

pub fn dark_palette() -> Palette {
    Palette {
        canvas: hex(0x222220),
        sidebar: hex(0x292826),
        sidebar_hover: hex(0x35332f),
        sidebar_active: hex(0x453331),
        surface: hex(0x2b2b28),
        card: hex(0x2b2b28),
        inset: hex(0x35342f),
        hover: hex(0x3a3833),
        input: hex(0x252522),
        text: hex(0xefede8),
        text_secondary: hex(0xc5c0b8),
        text_tertiary: hex(0xaaa59d),
        accent: hex(0xed9295),
        accent_hover: hex(0xf4aaac),
        accent_soft: hex(0x42302f),
        accent_text: hex(0xf0a4a5),
        accent_border: hex(0x805253),
        success: hex(0x92c8ac),
        success_bg: hex(0x2c3b32),
        danger: hex(0xf0a0a0),
        danger_bg: hex(0x422e2e),
        danger_border: hex(0x805253),
        warning: hex(0xe1b978),
        border: hex(0x46433d),
        border_muted: hex(0x393833),
        border_strong: hex(0x726c62),
        selection: hex(0x75494b),
        focus_ring: hex(0xf0a4a5),
        scrim: Color32::from_rgba_unmultiplied(0, 0, 0, 0x70),
        skeleton: hex(0x35342f),
        dark: true,
    }
}

pub fn palette_for(preference: ThemePreference, system_dark: bool) -> Palette {
    if preference.is_dark(system_dark) {
        dark_palette()
    } else {
        light_palette()
    }
}

/// Install a CJK-capable system font when available so Chinese labels render as
/// glyphs instead of replacement boxes. Falls back to egui's bundled fonts.
pub fn install_fonts(ctx: &Context) {
    let candidates = [
        // Prefer lightweight full-CJK fonts on Linux (~3.9–5 MB) before the
        // ~19 MB Noto CJK collection to reduce first-frame parsing time and RSS.
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        "/usr/share/fonts/truetype/arphic/uming.ttc",
        "/System/Library/Fonts/PingFang.ttc",
        "C:\\Windows\\Fonts\\msyh.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            if bytes.is_empty() {
                continue;
            }
            let mut fonts = FontDefinitions::default();
            fonts
                .font_data
                .insert("hg-cjk".to_string(), Arc::new(FontData::from_owned(bytes)));
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .push("hg-cjk".to_string());
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
}

pub fn apply_style(
    ctx: &Context,
    preference: ThemePreference,
    system_dark: bool,
    zoom: f32,
    reduced_motion: bool,
) -> Palette {
    let palette = palette_for(preference, system_dark);
    let zoom = zoom.clamp(0.5, 2.0);
    if (ctx.zoom_factor() - zoom).abs() > 0.001 {
        ctx.set_zoom_factor(zoom);
    }
    ctx.style_mut(|style| {
        style.visuals.dark_mode = palette.dark;
        style.visuals.override_text_color = Some(palette.text);
        style.visuals.panel_fill = palette.canvas;
        style.visuals.window_fill = palette.surface;
        style.visuals.window_stroke = egui::Stroke::new(1.0_f32, palette.border);
        style.visuals.window_corner_radius = egui::CornerRadius::same(16);
        style.visuals.menu_corner_radius = egui::CornerRadius::same(9);
        style.visuals.faint_bg_color = palette.inset;
        style.visuals.extreme_bg_color = palette.input;
        style.visuals.code_bg_color = palette.inset;
        style.visuals.hyperlink_color = palette.accent;
        style.visuals.warn_fg_color = palette.warning;
        style.visuals.error_fg_color = palette.danger;
        style.visuals.selection.bg_fill = palette.selection;
        style.visuals.selection.stroke = egui::Stroke::new(1.0_f32, palette.accent);
        style.visuals.window_shadow = egui::epaint::Shadow {
            offset: [0, 12],
            blur: 32,
            spread: 0,
            color: Color32::from_black_alpha(if palette.dark { 0x40 } else { 0x18 }),
        };
        let w = &mut style.visuals.widgets;
        w.noninteractive.bg_fill = palette.surface;
        w.noninteractive.weak_bg_fill = palette.surface;
        w.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, palette.border);
        w.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, palette.text);
        w.noninteractive.corner_radius = egui::CornerRadius::same(9);
        w.inactive.bg_fill = palette.inset;
        w.inactive.weak_bg_fill = palette.surface;
        w.inactive.bg_stroke = egui::Stroke::new(1.0_f32, palette.border);
        w.inactive.fg_stroke = egui::Stroke::new(1.0_f32, palette.text);
        w.inactive.corner_radius = egui::CornerRadius::same(7);
        w.hovered.bg_fill = palette.hover;
        w.hovered.weak_bg_fill = palette.inset;
        w.hovered.bg_stroke = egui::Stroke::new(1.0_f32, palette.border_strong);
        w.hovered.fg_stroke = egui::Stroke::new(1.0_f32, palette.text);
        w.hovered.corner_radius = egui::CornerRadius::same(7);
        w.active.bg_fill = palette.accent_soft;
        w.active.weak_bg_fill = palette.accent_soft;
        w.active.bg_stroke = egui::Stroke::new(1.0_f32, palette.accent);
        w.active.fg_stroke = egui::Stroke::new(1.0_f32, palette.accent_text);
        w.active.corner_radius = egui::CornerRadius::same(7);
        w.open.bg_fill = palette.inset;
        w.open.weak_bg_fill = palette.inset;
        w.open.bg_stroke = egui::Stroke::new(1.0_f32, palette.border);
        w.open.fg_stroke = egui::Stroke::new(1.0_f32, palette.text);
        w.open.corner_radius = egui::CornerRadius::same(7);
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(10.0, 6.0);
        style.spacing.interact_size = egui::vec2(0.0, 32.0);
        style.spacing.window_margin = egui::Margin::same(16);
        style.spacing.menu_margin = egui::Margin::same(8);
        style.spacing.icon_width = 14.0;
        style.spacing.scroll.bar_width = 8.0;
        style.text_styles.insert(
            TextStyle::Heading,
            FontId::new(FONT_HEADING, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Body,
            FontId::new(FONT_BODY, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Button,
            FontId::new(FONT_LABEL, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Small,
            FontId::new(FONT_CAPTION, FontFamily::Proportional),
        );
        style.animation_time = if reduced_motion { 0.0 } else { 0.15 };
    });
    palette
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn design_tokens_match_design_md() {
        let light = light_palette();
        assert_eq!(light.canvas, Color32::from_rgb(0xfa, 0xf9, 0xf7));
        assert_eq!(light.sidebar, Color32::from_rgb(0xf0, 0xee, 0xeb));
        assert_eq!(light.surface, Color32::from_rgb(0xff, 0xff, 0xff));
        assert_eq!(light.accent, Color32::from_rgb(0xc8, 0x38, 0x3d));
        assert_eq!(light.text, Color32::from_rgb(0x25, 0x25, 0x23));
        assert_eq!(light.border, Color32::from_rgb(0xe4, 0xe1, 0xdc));
        let dark = dark_palette();
        assert_eq!(dark.canvas, Color32::from_rgb(0x22, 0x22, 0x20));
        assert_eq!(dark.sidebar, Color32::from_rgb(0x29, 0x28, 0x26));
        assert_eq!(dark.accent, Color32::from_rgb(0xed, 0x92, 0x95));
        assert!(dark.dark && !light.dark);
    }

    #[test]
    fn theme_preference_resolution_and_parsing() {
        assert!(ThemePreference::Dark.is_dark(false));
        assert!(!ThemePreference::Light.is_dark(true));
        assert!(ThemePreference::System.is_dark(true));
        assert!(!ThemePreference::System.is_dark(false));
        assert_eq!(ThemePreference::parse("dark"), ThemePreference::Dark);
        assert_eq!(ThemePreference::parse("bad"), ThemePreference::System);
        assert_eq!(ThemePreference::Dark.toggled(), ThemePreference::Light);
        assert_eq!(ThemePreference::System.toggled(), ThemePreference::Dark);
    }

    #[test]
    fn poster_size_tiers_scale() {
        assert_eq!(PosterSize::parse("extra-large"), PosterSize::ExtraLarge);
        assert_eq!(PosterSize::parse("unknown"), PosterSize::Standard);
        assert_eq!(PosterSize::Small.scale(), 0.8);
        assert_eq!(PosterSize::Standard.scale(), 1.0);
        assert_eq!(PosterSize::Large.scale(), 1.3);
        assert_eq!(PosterSize::ExtraLarge.scale(), 1.6);
        assert!(PosterSize::ExtraLarge.card_min_width() > PosterSize::Large.card_min_width());
        assert!(PosterSize::Small.card_min_width() < PosterSize::Standard.card_min_width());
    }

    #[test]
    fn apply_style_sets_visuals_zoom_and_reduced_motion() {
        let ctx = Context::default();
        apply_style(&ctx, ThemePreference::Dark, false, 1.25, true);
        let _ = ctx.run(Default::default(), |_| {});
        assert!((ctx.zoom_factor() - 1.25).abs() < 0.001);
        let time = ctx.style().animation_time;
        assert_eq!(time, 0.0);
        assert!(ctx.style().visuals.dark_mode);
        apply_style(&ctx, ThemePreference::Light, true, 1.0, false);
        assert!(!ctx.style().visuals.dark_mode);
        assert!(ctx.style().animation_time > 0.0);
    }
}
