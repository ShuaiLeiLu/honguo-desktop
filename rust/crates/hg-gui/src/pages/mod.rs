//! Shared widgets and page modules for the egui desktop shell.

pub(crate) mod account;
pub(crate) mod browse;
pub(crate) mod extras;
pub(crate) mod library;
pub(crate) mod player;
pub(crate) mod search;
pub(crate) mod settings;

use crate::theme::Palette;
use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Margin, Response, RichText, Sense, Stroke, Ui,
    Vec2,
};
use std::sync::{OnceLock, RwLock};

static UI_LANGUAGE: OnceLock<RwLock<&'static str>> = OnceLock::new();
static UI_PROXY: OnceLock<std::sync::Mutex<hg_net::http::ProxyMode>> = OnceLock::new();

/// Record the configured proxy route for UI-level network widgets such as
/// poster covers fetched outside the LiveBackend.
pub(crate) fn set_ui_proxy(mode: hg_net::http::ProxyMode) {
    let lock = UI_PROXY.get_or_init(|| std::sync::Mutex::new(hg_net::http::ProxyMode::System));
    *lock.lock().unwrap_or_else(|e| e.into_inner()) = mode;
}

fn ui_proxy() -> hg_net::http::ProxyMode {
    UI_PROXY
        .get_or_init(|| std::sync::Mutex::new(hg_net::http::ProxyMode::System))
        .lock()
        .map(|m| m.clone())
        .unwrap_or(hg_net::http::ProxyMode::System)
}

/// Resolve and cache the active interface language for shared widgets.
pub(crate) fn set_language(preference: &str) {
    let env: std::collections::HashMap<String, String> = std::env::vars().collect();
    let locale = hg_core::i18n::system_locale(&env, "", crate::util::platform());
    let resolved = hg_core::i18n::resolve_language(preference, &locale);
    let lock = UI_LANGUAGE.get_or_init(|| RwLock::new("zh-CN"));
    *lock.write().unwrap_or_else(|e| e.into_inner()) = resolved;
    hg_core::i18n::set_current_language(resolved);
}

pub(crate) fn current_language() -> &'static str {
    *UI_LANGUAGE
        .get_or_init(|| RwLock::new("zh-CN"))
        .read()
        .unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn translate(text: &str) -> String {
    hg_core::i18n::translate_dynamic(current_language(), text)
}

pub(crate) fn card_frame(p: &Palette) -> Frame {
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(14))
}

pub(crate) fn inset_frame(p: &Palette) -> Frame {
    Frame::new()
        .fill(p.inset)
        .stroke(Stroke::new(1.0_f32, p.border_muted))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::same(10))
}

pub(crate) fn page_header(ui: &mut Ui, p: &Palette, title: &str, subtitle: &str) {
    ui.add_space(4.0);
    ui.label(
        RichText::new(translate(title))
            .size(28.0)
            .strong()
            .color(p.text),
    );
    if !subtitle.is_empty() {
        ui.add_space(2.0);
        ui.label(
            RichText::new(translate(subtitle))
                .size(12.0)
                .color(p.text_secondary),
        );
    }
    ui.add_space(10.0);
}

pub(crate) fn section_title(ui: &mut Ui, p: &Palette, title: &str) {
    ui.label(
        RichText::new(translate(title))
            .size(15.0)
            .strong()
            .color(p.text),
    );
}

pub(crate) fn muted(ui: &mut Ui, p: &Palette, text: impl Into<String>) {
    ui.label(
        RichText::new(translate(&text.into()))
            .size(12.0)
            .color(p.text_secondary),
    );
}

pub(crate) fn caption(ui: &mut Ui, p: &Palette, text: impl Into<String>) {
    ui.label(
        RichText::new(translate(&text.into()))
            .size(11.0)
            .color(p.text_tertiary),
    );
}

pub(crate) fn primary_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    let btn = egui::Button::new(RichText::new(translate(label)).color(if p.dark {
        Color32::from_rgb(0x2a, 0x15, 0x16)
    } else {
        Color32::WHITE
    }))
    .fill(p.accent);
    ui.add(btn)
}

pub(crate) fn danger_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    let btn = egui::Button::new(RichText::new(translate(label)).color(p.danger)).fill(p.danger_bg);
    ui.add(btn)
}

pub(crate) fn chip(ui: &mut Ui, p: &Palette, label: &str, selected: bool) -> Response {
    let text = RichText::new(translate(label))
        .size(12.0)
        .color(if selected {
            p.accent_text
        } else {
            p.text_secondary
        });
    let fill = if selected { p.accent_soft } else { p.surface };
    let stroke = if selected {
        Stroke::new(1.0_f32, p.accent_border)
    } else {
        Stroke::new(1.0_f32, p.border)
    };
    ui.add(
        egui::Button::new(text)
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(99)),
    )
}

pub(crate) fn badge(ui: &mut Ui, p: &Palette, text: &str, fg: Color32, bg: Color32) {
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(99))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(translate(text)).size(11.0).color(fg));
        });
}

pub(crate) fn status_badge(ui: &mut Ui, p: &Palette, status: &str) {
    let label = match status {
        "completed" => "已完成",
        "downloading" => "下载中",
        "queued" => "排队中",
        "failed" => "失败",
        "stopped" => "已暂停",
        "retrying" => "重试中",
        "running" => "合并中",
        "ok" => "正常",
        "warning" => "警告",
        _ => status,
    };
    let (fg, bg) = match status {
        "completed" | "ok" => (p.success, p.success_bg),
        "failed" => (p.danger, p.danger_bg),
        "downloading" | "retrying" | "running" => (p.accent_text, p.accent_soft),
        "warning" => (p.warning, p.warning_bg()),
        _ => (p.text_secondary, p.inset),
    };
    badge(ui, p, label, fg, bg);
}

impl Palette {
    pub(crate) fn warning_bg(&self) -> Color32 {
        if self.dark {
            Color32::from_rgb(0x3d, 0x35, 0x27)
        } else {
            Color32::from_rgb(0xf7, 0xef, 0xe0)
        }
    }
}

static POSTER_CACHE: OnceLock<std::sync::Mutex<std::collections::HashMap<String, PosterEntry>>> =
    OnceLock::new();

struct PosterEntry {
    loading: bool,
    failed: bool,
    frame: Option<crate::media::Frame>,
    texture: Option<egui::TextureHandle>,
}

fn poster_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, PosterEntry>> {
    POSTER_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn decode_poster_bytes(bytes: &[u8]) -> Option<crate::media::Frame> {
    let image = image::load_from_memory(bytes).ok()?;
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some(crate::media::Frame {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

/// Fetch/decode a remote cover asynchronously and return its cached texture.
pub(crate) fn poster_texture(ctx: &egui::Context, cover: &str) -> Option<egui::TextureHandle> {
    let url = hg_sources::cover::normalize_cover_url(cover.trim());
    if url.is_empty() {
        return None;
    }
    {
        let mut cache = poster_cache().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = cache.get_mut(&url) {
            if let Some(tex) = entry.texture.clone() {
                return Some(tex);
            }
            if let Some(frame) = entry.frame.take() {
                let tex = ctx.load_texture(
                    format!("hg-poster-{}", url.len()),
                    frame.color_image(),
                    egui::TextureOptions::LINEAR,
                );
                entry.texture = Some(tex.clone());
                return Some(tex);
            }
            if entry.loading {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
                return None;
            }
            if entry.failed {
                return None;
            }
        }
        cache.insert(
            url.clone(),
            PosterEntry {
                loading: true,
                failed: false,
                frame: None,
                texture: None,
            },
        );
    }
    let ctx_clone = ctx.clone();
    let url_clone = url.clone();
    let proxy = ui_proxy();
    let _ = std::thread::Builder::new()
        .name("hg-poster-fetch".into())
        .spawn(move || {
            let result = (|| -> Option<crate::media::Frame> {
                let req = hg_net::http::HttpRequest::get(&url_clone)
                    .header("User-Agent", "Mozilla/5.0 HongguoDrama")
                    .header("Accept", "image/*")
                    .timeout_ms(15_000)
                    .max_redirects(5)
                    .max_bytes(8 * 1024 * 1024);
                let response = hg_net::http::request(&proxy, &req).ok()?;
                if !(200..300).contains(&response.status) {
                    return None;
                }
                decode_poster_bytes(&response.body)
            })();
            if let Ok(mut cache) = poster_cache().lock() {
                if let Some(entry) = cache.get_mut(&url_clone) {
                    entry.loading = false;
                    match result {
                        Some(frame) => entry.frame = Some(frame),
                        None => entry.failed = true,
                    }
                }
            }
            ctx_clone.request_repaint();
        });
    ctx.request_repaint_after(std::time::Duration::from_millis(120));
    None
}

/// Draws a poster card, using the decoded remote cover when available and a
/// deterministic title card fallback while loading or when no cover exists.
pub(crate) fn poster_card(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    cover: &str,
    width: f32,
    subtitle: &str,
    badge_text: &str,
) -> Response {
    let width = width.max(100.0);
    let height = width * 1.34;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let painter = ui.painter_at(rect);
    let seed = title
        .bytes()
        .fold(17u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    let base = if p.dark {
        Color32::from_rgb(
            58 + (seed % 30) as u8,
            46 + ((seed >> 3) % 28) as u8,
            44 + ((seed >> 6) % 26) as u8,
        )
    } else {
        Color32::from_rgb(
            214 + (seed % 28) as u8,
            180 + ((seed >> 3) % 34) as u8,
            170 + ((seed >> 6) % 36) as u8,
        )
    };
    let accent = if p.dark {
        p.accent
    } else {
        Color32::from_rgb(255, 245, 240)
    };
    painter.rect_filled(rect, CornerRadius::same(10), base);
    let cover_texture = poster_texture(ui.ctx(), cover);
    if let Some(texture) = cover_texture.as_ref() {
        painter.image(
            texture.id(),
            rect,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        let shade = egui::Rect::from_min_max(egui::pos2(rect.min.x, rect.max.y - 34.0), rect.max);
        painter.rect_filled(shade, CornerRadius::same(6), Color32::from_black_alpha(120));
    } else {
        let stripe = rect.split_left_right_at_fraction(0.58).1;
        painter.rect_filled(
            stripe,
            CornerRadius::same(10),
            Color32::from_rgba_unmultiplied(
                accent.r(),
                accent.g(),
                accent.b(),
                if p.dark { 38 } else { 54 },
            ),
        );
    }
    if response.hovered() {
        painter.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.5_f32, p.accent),
            egui::StrokeKind::Inside,
        );
    }
    if cover_texture.is_none() {
        let initial: String = title.chars().take(2).collect();
        painter.text(
            rect.center() - Vec2::new(0.0, height * 0.08),
            Align2::CENTER_CENTER,
            initial,
            FontId::proportional((width * 0.30).clamp(26.0, 64.0)),
            if p.dark {
                p.text
            } else {
                Color32::from_rgb(0x6e, 0x3b, 0x39)
            },
        );
        painter.text(
            rect.center() + Vec2::new(0.0, height * 0.26),
            Align2::CENTER_CENTER,
            crate::util::truncate_chars(title, 10),
            FontId::proportional(12.0),
            if p.dark {
                p.text_secondary
            } else {
                Color32::from_rgb(0x49, 0x31, 0x2e)
            },
        );
    }
    if !badge_text.is_empty() {
        let br = egui::Rect::from_min_size(rect.min + Vec2::new(6.0, 6.0), Vec2::new(56.0, 20.0));
        painter.rect_filled(br, CornerRadius::same(6), Color32::from_black_alpha(150));
        painter.text(
            br.center(),
            Align2::CENTER_CENTER,
            translate(badge_text),
            FontId::proportional(10.0),
            Color32::WHITE,
        );
    }
    painter.text(
        egui::pos2(rect.min.x + 6.0, rect.max.y - 8.0),
        Align2::LEFT_BOTTOM,
        crate::util::truncate_chars(
            &if subtitle.is_empty() {
                title.to_string()
            } else {
                translate(subtitle)
            },
            12,
        ),
        FontId::proportional(10.5),
        if cover_texture.is_some() {
            Color32::WHITE
        } else if p.dark {
            p.text
        } else {
            Color32::from_rgb(0x3d, 0x2b, 0x28)
        },
    );
    response
}

pub(crate) fn progress_bar(ui: &mut Ui, p: &Palette, fraction: f32, width: f32) {
    let fraction = fraction.clamp(0.0, 1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 6.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(99), p.inset);
    if fraction > 0.0 {
        let fill =
            egui::Rect::from_min_size(rect.min, Vec2::new(rect.width() * fraction, rect.height()));
        ui.painter()
            .rect_filled(fill, CornerRadius::same(99), p.accent);
    }
}

pub(crate) fn centered_modal<R>(
    ctx: &egui::Context,
    p: &Palette,
    title: &str,
    max_width: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let mut out = None;
    egui::Window::new(translate(title))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .max_width(max_width)
        .frame(
            Frame::window(&ctx.style())
                .fill(p.surface)
                .stroke(Stroke::new(1.0_f32, p.border))
                .corner_radius(CornerRadius::same(14)),
        )
        .show(ctx, |ui| {
            out = Some(add(ui));
        });
    out
}

pub(crate) fn kv_row(ui: &mut Ui, p: &Palette, key: &str, value: impl Into<String>) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(translate(key))
                .size(12.0)
                .color(p.text_secondary),
        );
        ui.label(
            RichText::new(translate(&value.into()))
                .size(12.0)
                .color(p.text),
        );
    });
}

pub(crate) fn text_field(ui: &mut Ui, value: &mut String, hint: &str, width: f32) -> Response {
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(translate(hint))
            .desired_width(width),
    )
}

pub(crate) fn multiline_field(
    ui: &mut Ui,
    value: &mut String,
    hint: &str,
    width: f32,
    rows: usize,
) -> Response {
    ui.add(
        egui::TextEdit::multiline(value)
            .hint_text(translate(hint))
            .desired_width(width)
            .desired_rows(rows),
    )
}
