//! Calendar, RandomDrama, SequelFinder and global Announcement / Update modals.

use crate::app::{Cmd, HgGuiApp, Page};
use crate::models::pick_random_drama;
use crate::pages::translate;
use crate::pages::{
    badge, caption, card_frame, chip, danger_button, muted, page_header, poster_card,
    primary_button, section_title, text_field,
};
use crate::theme::Palette;
use crate::util::{format_date_ms, jarr, jbool, ji64, jstr, jstr_list, now_ms, truncate_chars};
use chrono::{Datelike, Local, TimeZone};
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct CalendarState {
    pub loaded: bool,
    pub month_offset: i32,
    pub items: Vec<Value>,
    pub selected_day: String,
    pub error: String,
}

impl Default for CalendarState {
    fn default() -> Self {
        Self {
            loaded: false,
            month_offset: 0,
            items: Vec::new(),
            selected_day: String::new(),
            error: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RandomState {
    pub category: String,
    pub source: String,
    pub candidates: Vec<Value>,
    pub history: Vec<Value>,
    pub current: Option<Value>,
    pub last_error: String,
    pub notice: String,
    pub loaded: bool,
}

impl Default for RandomState {
    fn default() -> Self {
        Self {
            category: "real-drama".into(),
            source: "hongguo".into(),
            candidates: Vec::new(),
            history: Vec::new(),
            current: None,
            last_error: String::new(),
            notice: String::new(),
            loaded: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SequelState {
    pub query: String,
    pub series_id: String,
    pub direction: String,
    pub result: Value,
    pub error: String,
    pub loading: bool,
    pub source_title: String,
    pub notice: String,
}

impl Default for SequelState {
    fn default() -> Self {
        Self {
            query: String::new(),
            series_id: String::new(),
            direction: "next".into(),
            result: json!({}),
            error: String::new(),
            loading: false,
            source_title: String::new(),
            notice: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AnnouncementUiState {
    pub loaded: bool,
    pub prefs: Value,
    pub current: Option<Value>,
    pub visible: bool,
    pub error: String,
    pub notice: String,
}

impl Default for AnnouncementUiState {
    fn default() -> Self {
        Self {
            loaded: false,
            prefs: json!({"normalEnabled": true, "emergencyEnabled": true}),
            current: None,
            visible: false,
            error: String::new(),
            notice: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct UpdateUiState {
    pub status: Value,
    pub notice_visible: bool,
    pub error: String,
    pub notice: String,
    pub last_action: String,
}

impl Default for UpdateUiState {
    fn default() -> Self {
        Self {
            status: json!({}),
            notice_visible: false,
            error: String::new(),
            notice: String::new(),
            last_action: String::new(),
        }
    }
}

fn add_months(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let total = year * 12 + (month as i32 - 1) + delta;
    let ny = total.div_euclid(12);
    let nm = total.rem_euclid(12) as u32 + 1;
    (ny, nm)
}

impl HgGuiApp {
    fn reload_calendar(&mut self) {
        let mut res = self
            .backend
            .browse_list("hongguo", "app", "real-drama", "", 1, false);
        let mut items = jarr(&res, "results");
        if items.is_empty() {
            res = self
                .backend
                .browse_list("hongguo", "app", "hot-drama", "", 1, false);
            items = jarr(&res, "results");
        }
        // Also include released comic/AI dramas when available.
        for cat in ["comic-drama", "ai-drama"] {
            let extra = self
                .backend
                .browse_list("hongguo", "app", cat, "", 1, false);
            for item in jarr(&extra, "results") {
                let sid = jstr(&item, "series_id");
                if !items.iter().any(|i| jstr(i, "series_id") == sid) {
                    items.push(item);
                }
            }
        }
        items.sort_by_key(|i| -ji64(i, "published_at", 0));
        self.calendar.items = items;
        self.calendar.loaded = true;
        self.calendar.error.clear();
    }

    pub(crate) fn calendar_page(&mut self, ui: &mut egui::Ui, p: &Palette, cmds: &mut Vec<Cmd>) {
        if !self.calendar.loaded {
            self.reload_calendar();
        }
        let mut open_detail: Option<(String, String)> = None;
        let mut play: Option<(String, String)> = None;
        let mut reload = false;
        crate::pages::page_header(
            ui,
            p,
            "上新日历",
            "按月查看短剧上线日期，点击日期筛选当日上新。",
        );
        let today = Local::now().date_naive();
        let (year, month) = add_months(today.year(), today.month(), self.calendar.month_offset);
        let month_label = format!("{year} 年 {month} 月");
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if chip(ui, p, "‹ 上个月", false).clicked() {
                    self.calendar.month_offset -= 1;
                    self.calendar.selected_day.clear();
                }
                ui.label(
                    egui::RichText::new(translate(&month_label))
                        .size(17.0)
                        .strong()
                        .color(p.text),
                );
                if chip(ui, p, "下个月 ›", false).clicked() {
                    self.calendar.month_offset += 1;
                    self.calendar.selected_day.clear();
                }
                if chip(ui, p, "回到本月", self.calendar.month_offset == 0).clicked() {
                    self.calendar.month_offset = 0;
                    self.calendar.selected_day.clear();
                }
                if chip(ui, p, "↻ 刷新", false).clicked() {
                    reload = true;
                }
                ui.separator();
                if chip(ui, p, "全部日期", self.calendar.selected_day.is_empty()).clicked() {
                    self.calendar.selected_day.clear();
                }
                caption(
                    ui,
                    p,
                    format!(
                        "共 {} 部 · 已选 {}",
                        self.calendar.items.len(),
                        if self.calendar.selected_day.is_empty() {
                            "全部".into()
                        } else {
                            self.calendar.selected_day.clone()
                        }
                    ),
                );
            });
            let first = chrono::NaiveDate::from_ymd_opt(year, month, 1);
            let Some(first) = first else {
                muted(ui, p, "日期无效");
                return;
            };
            let days_in_month = add_months(year, month, 1).1;
            let next_first = chrono::NaiveDate::from_ymd_opt(
                add_months(year, month, 1).0,
                add_months(year, month, 1).1,
                1,
            )
            .unwrap_or(first);
            let count_days = (next_first - first).num_days() as u32;
            let lead = first.weekday().num_days_from_monday() as usize;
            let cell_w = ((ui.available_width() - 6.0 * 6.0) / 7.0).clamp(44.0, 120.0);
            let mut day_counts: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            for item in &self.calendar.items {
                let ts = ji64(item, "published_at", 0);
                if ts > 0 {
                    if let Some(dt) = Local.timestamp_millis_opt(ts).single() {
                        *day_counts
                            .entry(dt.format("%Y-%m-%d").to_string())
                            .or_insert(0) += 1;
                    }
                }
            }
            ui.horizontal(|ui| {
                for wd in ["一", "二", "三", "四", "五", "六", "日"] {
                    ui.add_sized(
                        [cell_w, 18.0],
                        egui::Label::new(
                            egui::RichText::new(translate(wd))
                                .size(11.0)
                                .color(p.text_tertiary),
                        ),
                    );
                }
            });
            let mut day_click: Option<String> = None;
            let mut ymd = format!("{year:04}-{month:02}-");
            let _ = days_in_month;
            let mut idx = 0usize;
            while idx < lead + count_days as usize {
                ui.horizontal(|ui| {
                    for col in 0..7 {
                        if idx >= lead + count_days as usize {
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(cell_w, 46.0),
                                egui::Sense::hover(),
                            );
                            let _ = rect;
                        } else if idx < lead {
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(cell_w, 46.0),
                                egui::Sense::hover(),
                            );
                            let _ = rect;
                        } else {
                            let day_num = (idx - lead + 1) as u32;
                            let date_key = format!("{year:04}-{month:02}-{day_num:02}");
                            let is_today = today.year() == year
                                && today.month() == month
                                && today.day() == day_num;
                            let selected = self.calendar.selected_day == date_key;
                            let count = *day_counts.get(&date_key).unwrap_or(&0);
                            let (rect, resp) = ui.allocate_exact_size(
                                egui::vec2(cell_w, 46.0),
                                egui::Sense::click(),
                            );
                            let fill = if selected {
                                p.accent_soft
                            } else if is_today {
                                p.inset
                            } else if resp.hovered() {
                                p.hover
                            } else {
                                p.surface
                            };
                            ui.painter()
                                .rect_filled(rect, egui::CornerRadius::same(7), fill);
                            ui.painter().rect_stroke(
                                rect,
                                egui::CornerRadius::same(7),
                                egui::Stroke::new(
                                    1.0_f32,
                                    if selected {
                                        p.accent_border
                                    } else {
                                        p.border_muted
                                    },
                                ),
                                egui::StrokeKind::Inside,
                            );
                            ui.painter().text(
                                rect.min + egui::vec2(6.0, 6.0),
                                egui::Align2::LEFT_TOP,
                                format!("{day_num}"),
                                egui::FontId::proportional(12.0),
                                if selected { p.accent_text } else { p.text },
                            );
                            if count > 0 {
                                ui.painter().circle_filled(
                                    rect.max - egui::vec2(12.0, 12.0),
                                    8.0,
                                    p.accent,
                                );
                                ui.painter().text(
                                    rect.max - egui::vec2(12.0, 12.0),
                                    egui::Align2::CENTER_CENTER,
                                    format!("{count}"),
                                    egui::FontId::proportional(10.0),
                                    egui::Color32::WHITE,
                                );
                            }
                            if resp.clicked() {
                                day_click = Some(date_key.clone());
                            }
                            if resp.hovered() && count > 0 {
                                resp.on_hover_text(translate(&format!(
                                    "{date_key} 上新 {count} 部"
                                )));
                            }
                        }
                        idx += 1;
                    }
                });
            }
            if let Some(day) = day_click {
                if self.calendar.selected_day == day {
                    self.calendar.selected_day.clear();
                } else {
                    self.calendar.selected_day = day;
                }
            }
            if !self.calendar.selected_day.is_empty() {
                caption(
                    ui,
                    p,
                    format!(
                        "已选择日期：{}（再次点击取消筛选）",
                        self.calendar.selected_day
                    ),
                );
            }
            let _ = ymd;
        });
        if reload {
            self.reload_calendar();
        }
        ui.add_space(6.0);
        let filtered: Vec<Value> = self
            .calendar
            .items
            .iter()
            .filter(|item| {
                if self.calendar.selected_day.is_empty() {
                    return true;
                }
                let ts = ji64(item, "published_at", 0);
                Local
                    .timestamp_millis_opt(ts)
                    .single()
                    .map(|d| d.format("%Y-%m-%d").to_string() == self.calendar.selected_day)
                    .unwrap_or(false)
            })
            .cloned()
            .collect();
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                section_title(
                    ui,
                    p,
                    if self.calendar.selected_day.is_empty() {
                        "全部上新"
                    } else {
                        "当日上新"
                    },
                );
                caption(ui, p, format!("{} 部", filtered.len()));
                if chip(ui, p, "随机观剧", false)
                    .on_hover_text(translate("随机选一部"))
                    .clicked()
                {
                    cmds.push(Cmd::Navigate(Page::Random));
                }
            });
            if filtered.is_empty() {
                muted(ui, p, "没有符合条件的上新短剧。");
            }
            for item in filtered {
                let sid = jstr(&item, "series_id");
                let title = jstr(&item, "series_title");
                let ts = ji64(&item, "published_at", 0);
                let date = Local
                    .timestamp_millis_opt(ts)
                    .single()
                    .map(|d| d.format("%Y-%m-%d").to_string())
                    .unwrap_or_default();
                ui.horizontal_wrapped(|ui| {
                    poster_card(ui, p, &title, &jstr(&item, "cover"), 66.0, &date, "");
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(&title)
                                .size(14.0)
                                .strong()
                                .color(p.text),
                        );
                        muted(
                            ui,
                            p,
                            format!(
                                "{} · {} 集 · {} · {}",
                                date,
                                ji64(&item, "total", 0),
                                jstr(&item, "completion_status"),
                                jstr(&item, "heat")
                            ),
                        );
                        caption(ui, p, truncate_chars(&jstr(&item, "intro"), 46));
                        ui.horizontal(|ui| {
                            if chip(ui, p, "详情", false).clicked() {
                                open_detail = Some((sid.clone(), title.clone()));
                            }
                            if chip(ui, p, "播放", false).clicked() {
                                play = Some((sid.clone(), title.clone()));
                            }
                        });
                    });
                });
                ui.add_space(3.0);
            }
        });
        if let Some((sid, title)) = open_detail {
            cmds.push(Cmd::OpenSeriesDetail {
                series_id: sid,
                title,
                episode: None,
            });
        }
        if let Some((sid, title)) = play {
            cmds.push(Cmd::PlaySeries {
                series_id: sid,
                title,
                vid_index: 0,
                resume: true,
            });
        }
    }

    fn reload_random_candidates(&mut self) {
        let res = self.backend.browse_list(
            &self.random.source,
            "app",
            &self.random.category,
            "",
            1,
            false,
        );
        self.random.candidates = jarr(&res, "results");
        self.random.loaded = true;
        if self.random.candidates.is_empty() {
            self.random.last_error = translate("当前分类没有可抽取的短剧，请切换分类");
        } else {
            self.random.last_error.clear();
        }
    }

    pub(crate) fn random_page(&mut self, ui: &mut egui::Ui, p: &Palette, cmds: &mut Vec<Cmd>) {
        if !self.random.loaded {
            self.reload_random_candidates();
        }
        let mut reload = false;
        let mut draw_now = false;
        let mut open_detail: Option<(String, String)> = None;
        let mut play: Option<(String, String)> = None;
        let mut dislike: Option<(String, String)> = None;
        crate::pages::page_header(
            ui,
            p,
            "随机观剧",
            "从当前分类候选池随机抽取一部短剧，记录抽剧历史并支持不感兴趣过滤。",
        );
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(translate("分类"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                let cats_raw = self.backend.browse_categories();
                let cats: Vec<Value> = if cats_raw.is_array() {
                    cats_raw.as_array().cloned().unwrap_or_default()
                } else {
                    jarr(&cats_raw, "categories")
                };
                let mut candidates: Vec<(String, String)> = cats
                    .iter()
                    .filter(|c| !jbool(c, "ranking", false))
                    .map(|c| (jstr(c, "slug"), jstr(c, "label")))
                    .collect();
                if candidates.is_empty() {
                    candidates = vec![
                        ("real-drama".into(), "真人剧".into()),
                        ("comic-drama".into(), "漫剧".into()),
                        ("ai-drama".into(), "AI 短剧".into()),
                    ];
                }
                for (slug, label) in candidates {
                    let selected = self.random.category == slug;
                    if chip(ui, p, &label, selected).clicked() && !selected {
                        self.random.category = slug;
                        reload = true;
                    }
                }
                ui.separator();
                ui.label(
                    egui::RichText::new(translate("来源"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                for (id, label) in hg_sources::models::get_media_sources(&self.settings_value)
                    .iter()
                    .map(|s| (jstr(s, "id"), jstr(s, "label")))
                {
                    let selected = self.random.source == id;
                    if chip(ui, p, &label, selected).clicked() && !selected {
                        self.random.source = id;
                        reload = true;
                    }
                }
                if primary_button(ui, p, "✦ 随机抽一部").clicked() {
                    draw_now = true;
                }
                if chip(ui, p, "↻ 刷新候选", false).clicked() {
                    reload = true;
                }
                caption(ui, p, format!("候选 {} 部", self.random.candidates.len()));
            });
            if !self.random.last_error.is_empty() {
                ui.label(
                    egui::RichText::new(&self.random.last_error)
                        .size(12.0)
                        .color(p.warning),
                );
            }
            if !self.random.notice.is_empty() {
                ui.label(
                    egui::RichText::new(&self.random.notice)
                        .size(12.0)
                        .color(p.success),
                );
            }
        });
        if reload {
            self.reload_random_candidates();
        }
        if draw_now {
            let previous_id = self.random.current.as_ref().map(|i| jstr(i, "series_id"));
            let previous_title = self
                .random
                .current
                .as_ref()
                .map(|i| jstr(i, "series_title"));
            let seed = (now_ms() as f64 / 933.0).fract().abs();
            let candidate = pick_random_drama(
                &self.random.candidates,
                previous_id.as_deref(),
                previous_title.as_deref(),
                seed,
            )
            .or_else(|| pick_random_drama(&self.random.candidates, None, None, seed));
            if let Some(item) = candidate {
                self.random.current = Some(item.clone());
                self.random.history.insert(0, item);
                self.random.history.truncate(12);
                self.random.notice = translate("已抽取一部新短剧");
                self.random.last_error.clear();
            } else {
                self.random.last_error = translate("候选池为空，无法抽取");
            }
        }
        ui.add_space(6.0);
        card_frame(p).show(ui, |ui| {
            if let Some(item) = self.random.current.clone() {
                let sid = jstr(&item, "series_id");
                let title = jstr(&item, "series_title");
                ui.horizontal_wrapped(|ui| {
                    poster_card(
                        ui,
                        p,
                        &title,
                        &jstr(&item, "cover"),
                        160.0,
                        &format!("{} 集", ji64(&item, "total", 0)),
                        &jstr(&item, "heat"),
                    );
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(&title)
                                .size(21.0)
                                .strong()
                                .color(p.text),
                        );
                        muted(
                            ui,
                            p,
                            format!(
                                "{} · {} · {} 分",
                                jstr_list(&item, "tags").join(" / "),
                                if jstr(&item, "completion_status") == "completed" {
                                    "已完结"
                                } else {
                                    "连载中"
                                },
                                item.get("rating").and_then(Value::as_f64).unwrap_or(0.0)
                            ),
                        );
                        ui.label(
                            egui::RichText::new(jstr(&item, "intro"))
                                .size(12.5)
                                .color(p.text_secondary),
                        );
                        caption(ui, p, format!("剧集 ID {}", sid));
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if primary_button(ui, p, "播放这一部").clicked() {
                                play = Some((sid.clone(), title.clone()));
                            }
                            if chip(ui, p, "查看详情", false).clicked() {
                                open_detail = Some((sid.clone(), title.clone()));
                            }
                            if chip(ui, p, "再抽一部", false).clicked() {
                                draw_now = true;
                            }
                            if danger_button(ui, p, "不感兴趣").clicked() {
                                dislike = Some((sid.clone(), title.clone()));
                            }
                        });
                    });
                });
            } else {
                muted(
                    ui,
                    p,
                    "点击「随机抽一部」开始。候选池来自当前分类与来源的发现列表。",
                );
            }
        });
        if draw_now {
            // Re-run draw when triggered from the card button.
            let previous_id = self.random.current.as_ref().map(|i| jstr(i, "series_id"));
            let previous_title = self
                .random
                .current
                .as_ref()
                .map(|i| jstr(i, "series_title"));
            let seed = (now_ms() as f64 / 977.0).fract().abs();
            if let Some(item) = pick_random_drama(
                &self.random.candidates,
                previous_id.as_deref(),
                previous_title.as_deref(),
                seed,
            )
            .or_else(|| pick_random_drama(&self.random.candidates, None, None, seed))
            {
                self.random.current = Some(item.clone());
                self.random.history.insert(0, item);
                self.random.history.truncate(12);
            }
        }
        if let Some((sid, title)) = dislike {
            let mut disliked = jstr_list(&self.settings_value, "disliked_series_ids");
            if !disliked.contains(&sid) {
                disliked.push(sid.clone());
            }
            match self
                .backend
                .save_settings(&json!({"disliked_series_ids": disliked}))
            {
                Ok(saved) => {
                    self.settings_value = saved.clone();
                    self.settings.draft = saved.clone();
                    self.random.notice = translate(&format!("已将《{title}》加入不感兴趣并保存"));
                    let sid_clone = sid.clone();
                    self.random
                        .candidates
                        .retain(|i| jstr(i, "series_id") != sid_clone);
                    self.random.current = None;
                    cmds.push(Cmd::SettingsChanged(saved));
                }
                Err(err) => self.random.last_error = translate(&err),
            }
        }
        if !self.random.history.is_empty() {
            ui.add_space(6.0);
            card_frame(p).show(ui, |ui| {
                section_title(ui, p, "抽剧历史");
                for (idx, item) in self.random.history.clone().iter().enumerate() {
                    let sid = jstr(item, "series_id");
                    let title = jstr(item, "series_title");
                    ui.horizontal_wrapped(|ui| {
                        caption(ui, p, format!("#{}", idx + 1));
                        ui.label(egui::RichText::new(&title).strong());
                        caption(ui, p, jstr_list(item, "tags").join(" / "));
                        if chip(ui, p, "详情", false).clicked() {
                            open_detail = Some((sid.clone(), title.clone()));
                        }
                        if chip(ui, p, "播放", false).clicked() {
                            play = Some((sid.clone(), title.clone()));
                        }
                    });
                }
            });
        }
        if let Some((sid, title)) = open_detail {
            cmds.push(Cmd::OpenSeriesDetail {
                series_id: sid,
                title,
                episode: None,
            });
        }
        if let Some((sid, title)) = play {
            cmds.push(Cmd::PlaySeries {
                series_id: sid,
                title,
                vid_index: 0,
                resume: true,
            });
        }
    }

    fn run_sequel_finder(&mut self, input: &str, direction: &str) {
        let text = input.trim();
        if text.is_empty() {
            self.sequel.error = translate("请输入剧名、分享链接或剧集 ID");
            return;
        }
        let mut sid = text.to_string();
        let mut source_title = String::new();
        if let Ok(detail) = self.backend.resolve_series(text) {
            sid = jstr(&detail, "series_id");
            source_title = jstr(&detail, "series_title");
        } else if let Some(stripped) = text.split(':').last() {
            if stripped.len() >= 6 {
                sid = stripped.to_string();
            } else {
                self.sequel.error = translate("未找到该剧，请检查剧名、链接或剧集 ID");
                self.sequel.result = json!({});
                return;
            }
        }
        self.sequel.series_id = sid.clone();
        self.sequel.source_title = source_title;
        self.sequel.direction = direction.to_string();
        match self.backend.find_seasons(&sid, direction) {
            Ok(result) => {
                self.sequel.result = result;
                self.sequel.error.clear();
                self.sequel.notice = translate(&format!(
                    "查找完成（{}）",
                    translate(direction_label(direction))
                ));
            }
            Err(err) => {
                self.sequel.result = json!({});
                self.sequel.error = translate(&err);
            }
        }
    }

    pub(crate) fn sequel_page(
        &mut self,
        ui: &mut egui::Ui,
        _ctx: &egui::Context,
        p: &Palette,
        cmds: &mut Vec<Cmd>,
    ) {
        crate::pages::page_header(
            ui,
            p,
            "续作查找",
            "按剧名/链接/ID 查找下一季、上一季或全部季；使用 hg-core 续作与季标题模型。",
        );
        let mut run: Option<(String, String)> = None;
        let mut open_detail: Option<(String, String)> = None;
        let mut play: Option<(String, String)> = None;
        let mut seed_from_history = false;
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let resp = text_field(
                    ui,
                    &mut self.sequel.query,
                    "剧名、分享链接或 19 位剧集 ID",
                    320.0,
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    run = Some((self.sequel.query.clone(), self.sequel.direction.clone()));
                }
                if primary_button(ui, p, "查找下一季").clicked() {
                    run = Some((self.sequel.query.clone(), "next".into()));
                }
                if chip(ui, p, "查找上一季", false).clicked() {
                    run = Some((self.sequel.query.clone(), "prev".into()));
                }
                if chip(ui, p, "查看全部季", false).clicked() {
                    run = Some((self.sequel.query.clone(), "all".into()));
                }
                if chip(ui, p, "从观看记录选一部", false).clicked() {
                    seed_from_history = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                for (id, label) in [("next", "下一季"), ("prev", "上一季"), ("all", "全部季")]
                {
                    if chip(ui, p, label, self.sequel.direction == id).clicked() {
                        self.sequel.direction = id.into();
                    }
                }
                if !self.sequel.series_id.is_empty() {
                    caption(
                        ui,
                        p,
                        format!(
                            "当前目标：{} · {}",
                            if self.sequel.source_title.is_empty() {
                                self.sequel.series_id.clone()
                            } else {
                                self.sequel.source_title.clone()
                            },
                            self.sequel.series_id
                        ),
                    );
                }
                if !self.sequel.notice.is_empty() {
                    caption(ui, p, &self.sequel.notice);
                }
                if !self.sequel.error.is_empty() {
                    ui.label(
                        egui::RichText::new(&self.sequel.error)
                            .size(12.0)
                            .color(p.danger),
                    );
                }
            });
        });
        if seed_from_history {
            let rows = self.backend.history_rows();
            if let Some(row) = rows.first() {
                let title = jstr(row, "series_title");
                self.sequel.query = title;
                self.sequel.notice = translate("已从观看记录填入最近剧目，请选择查找方向");
            } else {
                self.sequel.error = translate("观看记录为空");
            }
        }
        if let Some((input, direction)) = run {
            self.run_sequel_finder(&input, &direction);
        }
        ui.add_space(6.0);
        let result = self.sequel.result.clone();
        let rows = jarr(&result, "results");
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                section_title(ui, p, &format!("查找结果 · {} 部", rows.len()));
                if jbool(&result, "atFirstSeason", false) {
                    badge(ui, p, "已经是第一季", p.text_secondary, p.inset);
                }
                if jbool(&result, "partial", false) {
                    badge(ui, p, "结果可能不完整", p.warning, p.warning_bg());
                }
                if jbool(&result, "localOnly", false) {
                    badge(ui, p, "仅本地匹配", p.text_secondary, p.inset);
                }
                if !jstr(&result, "error").is_empty() {
                    ui.label(
                        egui::RichText::new(translate(&jstr(&result, "error")))
                            .size(12.0)
                            .color(p.warning),
                    );
                }
            });
            if rows.is_empty() {
                muted(ui, p, "尚未查找或没有匹配结果。输入剧名或 ID 后点击查找。");
            }
            for row in rows {
                let sid = jstr(&row, "series_id");
                let title = jstr(&row, "series_title");
                let season = ji64(&row, "season", 1);
                ui.horizontal_wrapped(|ui| {
                    poster_card(ui, p, &title, &jstr(&row, "cover"), 70.0, &format!("第 {season} 季"), &format!("S{season}"));
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(&title).size(14.0).strong().color(p.text));
                        caption(ui, p, format!("第 {season} 季 · {}", sid));
                        ui.horizontal(|ui| {
                            if primary_button(ui, p, "播放本季").clicked() { play = Some((sid.clone(), title.clone())); }
                            if chip(ui, p, "查看详情", false).clicked() { open_detail = Some((sid.clone(), title.clone())); }
                        });
                    });
                });
                ui.add_space(3.0);
            }
            caption(ui, p, "说明：续作与季标题由 hg-sources 规则匹配并结合来源网络检索，结果可能受来源可用性影响。");
        });
        if let Some((sid, title)) = open_detail {
            cmds.push(Cmd::OpenSeriesDetail {
                series_id: sid,
                title,
                episode: None,
            });
        }
        if let Some((sid, title)) = play {
            cmds.push(Cmd::PlaySeries {
                series_id: sid,
                title,
                vid_index: 1,
                resume: false,
            });
        }
    }

    fn render_announcement_modal(&mut self, ctx: &egui::Context, p: &Palette, cmds: &mut Vec<Cmd>) {
        if !self.announcement.visible {
            return;
        }
        let Some(ann) = self.announcement.current.clone() else {
            self.announcement.visible = false;
            return;
        };
        let title = jstr(&ann, "title");
        let body = jstr(&ann, "body");
        let urgent = jbool(&ann, "urgent", false);
        let id = jstr(&ann, "id");
        let mut close = false;
        let mut dismiss_version = false;
        let mut dismiss_day = false;
        let mut copy_body = false;
        let mut open_feedback = false;
        let mut open_update = false;
        egui::Window::new(if title.is_empty() {
            translate("公告")
        } else {
            title.clone()
        })
        .id(egui::Id::new("hg-announcement-modal"))
        .collapsible(false)
        .resizable(true)
        .default_width(520.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if urgent {
                    badge(ui, p, "紧急公告", p.danger, p.danger_bg);
                } else {
                    badge(ui, p, "红果短剧公告", p.accent_text, p.accent_soft);
                }
                caption(ui, p, format!("ID {}", id));
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for line in body.lines() {
                        let trimmed = line.trim();
                        if trimmed.starts_with("【") && trimmed.ends_with("】") {
                            ui.label(egui::RichText::new(trimmed).strong().color(p.text));
                        } else if trimmed.starts_with("http://") || trimmed.starts_with("https://")
                        {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(egui::RichText::new(trimmed).color(p.accent));
                                if chip(ui, p, "复制链接", false).clicked() {
                                    ctx.copy_text(trimmed.to_string());
                                }
                            });
                        } else {
                            ui.label(
                                egui::RichText::new(trimmed)
                                    .size(12.5)
                                    .color(p.text_secondary),
                            );
                        }
                    }
                });
            if !self.announcement.error.is_empty() {
                ui.label(
                    egui::RichText::new(&self.announcement.error)
                        .size(12.0)
                        .color(p.danger),
                );
            }
            if !self.announcement.notice.is_empty() {
                caption(ui, p, &self.announcement.notice);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if primary_button(ui, p, "我知道了").clicked() {
                    close = true;
                }
                if !urgent {
                    if chip(ui, p, "本版本免提醒", false).clicked() {
                        dismiss_version = true;
                    }
                    if chip(ui, p, "今天免提醒", false).clicked() {
                        dismiss_day = true;
                    }
                }
                if chip(ui, p, "复制公告正文", false).clicked() {
                    copy_body = true;
                }
                if chip(ui, p, "反馈问题", false).clicked() {
                    open_feedback = true;
                }
                if chip(ui, p, "检查更新", false).clicked() {
                    open_update = true;
                }
            });
            caption(
                ui,
                p,
                "公告不可达不会影响正常播放；紧急公告不受普通公告免提醒约束。",
            );
        });
        if copy_body {
            ctx.copy_text(body.clone());
            self.announcement.notice = translate("公告正文已复制");
        }
        if open_feedback {
            ctx.copy_text("https://github.com/ShuaiLeiLu/honguo-desktop/issues".to_string());
            self.announcement.notice =
                translate("反馈链接已复制：https://github.com/ShuaiLeiLu/honguo-desktop/issues");
        }
        if open_update {
            self.announcement.visible = false;
            cmds.push(Cmd::OpenSettings(
                crate::pages::settings::SettingsSection::Update,
            ));
        }
        if dismiss_version || dismiss_day {
            let mode = if dismiss_version { "version" } else { "day" };
            let res = self
                .backend
                .announcement_action("dismiss", &json!({"mode": mode}));
            if res.get("success") == Some(&Value::Bool(true)) {
                self.announcement.visible = false;
                self.announcement.notice = translate(&format!(
                    "已设置{}免提醒",
                    translate(if dismiss_version {
                        "本版本"
                    } else {
                        "今天"
                    })
                ));
                self.toast(self.announcement.notice.clone());
            } else {
                self.announcement.error = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("免提醒设置失败"),
                );
            }
        }
        if close {
            let res = self
                .backend
                .announcement_action("acknowledge", &json!({"id": id}));
            let _ = res;
            self.announcement.visible = false;
            self.announcement.notice.clear();
        }
    }

    fn render_update_modal(&mut self, ctx: &egui::Context, p: &Palette, cmds: &mut Vec<Cmd>) {
        if !self.update.notice_visible {
            return;
        }
        let status = self.update.status.clone();
        let current_version = self.current_version();
        let version = jstr(&status, "version");
        let url = jstr(&status, "url");
        let message = jstr(&status, "message");
        let state_error = jstr(&status, "error");
        let checking = jbool(&status, "checking", false);
        let downloading = jbool(&status, "downloading", false);
        let downloaded = jbool(&status, "downloaded", false);
        let installing = jbool(&status, "installing", false);
        let supported = jbool(&status, "supported", false);
        let percent = ji64(&status, "percent", 0).clamp(0, 100);
        let busy = checking || downloading || installing;
        let update_error = if !self.update.error.is_empty() {
            self.update.error.clone()
        } else {
            state_error.clone()
        };
        let has_version = !version.is_empty() || downloaded;

        let title = if checking {
            translate("正在检查更新…")
        } else if installing {
            translate("正在重启安装…")
        } else if downloaded {
            if version.is_empty() {
                translate("新版已下载")
            } else {
                translate(&format!("新版 v{version} 已下载"))
            }
        } else if downloading {
            if version.is_empty() {
                translate("正在下载更新")
            } else {
                translate(&format!("正在下载 v{version}"))
            }
        } else if !version.is_empty() {
            translate(&format!("发现新版本 v{version}"))
        } else {
            translate("检查更新")
        };
        let description = if checking {
            translate("正在查询正式新版，请稍候。")
        } else if installing {
            translate("应用即将退出并安装新版。")
        } else if downloaded {
            translate("点击后退出应用并安装新版。请先完成视频下载、合并或转码；稍后也可在设置中找回此提醒。")
        } else if downloading {
            translate("关闭提醒后继续下载。下载完成不会自动安装，可在设置中找回进度。")
        } else if !version.is_empty() {
            if supported {
                translate(
                    "在应用内下载新版，完成后由你决定何时重启安装。关闭提醒可继续使用当前版本。",
                )
            } else if !message.is_empty() {
                translate(&message)
            } else {
                translate("可前往官网或 GitHub 手动下载。")
            }
        } else if !update_error.is_empty() {
            translate("可稍后重新检查。")
        } else {
            translate(&format!("当前 v{current_version}，已是最新版本"))
        };

        let mut close = false;
        let mut dismiss_version = false;
        let mut open_settings = false;
        let mut copy_url = false;
        let mut action: Option<(&'static str, Value)> = None;
        egui::Window::new(translate("软件更新"))
            .id(egui::Id::new("hg-update-notice"))
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(&title)
                        .size(17.0)
                        .strong()
                        .color(p.text),
                );
                ui.horizontal_wrapped(|ui| {
                    if !version.is_empty() {
                        badge(ui, p, &format!("v{version}"), p.accent_text, p.accent_soft);
                    }
                    caption(ui, p, format!("当前版本 v{current_version}"));
                });
                ui.label(
                    egui::RichText::new(&description)
                        .size(12.5)
                        .color(p.text_secondary),
                );
                if downloading {
                    crate::pages::progress_bar(
                        ui,
                        p,
                        percent as f32 / 100.0,
                        ui.available_width().min(360.0),
                    );
                    caption(ui, p, format!("{percent}%"));
                }
                if !url.is_empty() {
                    caption(ui, p, url.clone());
                }
                if !self.update.notice.is_empty() {
                    caption(ui, p, self.update.notice.clone());
                }
                if !update_error.is_empty() {
                    ui.label(
                        egui::RichText::new(&update_error)
                            .size(12.0)
                            .color(p.danger),
                    );
                }
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if has_version && !busy {
                        let primary_label = if downloaded {
                            "重启并安装"
                        } else if supported {
                            "下载更新"
                        } else {
                            "前往 GitHub 下载"
                        };
                        if primary_button(ui, p, primary_label).clicked() {
                            let op = if downloaded {
                                "install"
                            } else if supported {
                                "download"
                            } else {
                                "open"
                            };
                            action = Some((op, json!({})));
                        }
                    }
                    let official_label = translate("官网下载 · 镜像加速");
                    let official_clicked = if has_version && !busy {
                        chip(ui, p, &official_label, false).clicked()
                    } else {
                        primary_button(ui, p, &official_label).clicked()
                    };
                    if official_clicked {
                        action = Some(("open_download_page", json!({})));
                    }
                    if (!has_version || !update_error.is_empty())
                        && !busy
                        && chip(ui, p, "重新检查", false).clicked()
                    {
                        action = Some(("check", json!({})));
                    }
                    if (downloading || checking || installing)
                        && chip(ui, p, "取消下载", false).clicked()
                    {
                        action = Some(("cancel", json!({})));
                    }
                    if (supported || version.is_empty())
                        && chip(ui, p, "GitHub 下载", false).clicked()
                    {
                        action = Some(("open", json!({})));
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if chip(ui, p, "查看更新详情", false).clicked() {
                        open_settings = true;
                    }
                    if chip(ui, p, "稍后提醒", false).clicked() {
                        close = true;
                    }
                    if !version.is_empty() && chip(ui, p, "忽略此版本", false).clicked() {
                        dismiss_version = true;
                    }
                    if !url.is_empty() && chip(ui, p, "复制发布页链接", false).clicked() {
                        copy_url = true;
                    }
                });
            });

        if let Some((op, args)) = action {
            let res = self.backend.update_action(op, &args);
            self.update.last_action = op.to_string();
            self.update.notice.clear();
            let failed = res.get("success") == Some(&Value::Bool(false));
            let err_text = jstr(&res, "error");
            if failed || !err_text.is_empty() {
                let fallback = match op {
                    "open_download_page" | "open" => "无法打开下载页，请稍后重试。",
                    "check" => "检查更新失败，请稍后重试",
                    _ => "更新操作失败，请稍后重试",
                };
                let error_text = if err_text.is_empty() {
                    fallback.to_string()
                } else {
                    err_text
                };
                self.update.error = translate(&error_text);
            } else {
                self.update.error.clear();
                let res_message = jstr(&res, "message");
                if !res_message.is_empty() {
                    self.update.notice = translate(&res_message);
                }
            }
            if !failed {
                match op {
                    "check" => {
                        if let Some(next) = res.get("status") {
                            self.update.status = next.clone();
                        } else if res.get("hasUpdate").is_some() || res.get("checked").is_some() {
                            self.update.status = res.clone();
                        } else {
                            self.update.status = self.backend.update_action("status", &json!({}));
                        }
                    }
                    "download" | "cancel" | "install" => {
                        self.update.status = if let Some(next) = res.get("status") {
                            next.clone()
                        } else {
                            self.backend.update_action("status", &json!({}))
                        };
                    }
                    _ => {}
                }
            } else if op != "open_download_page" && op != "open" {
                self.update.status = self.backend.update_action("status", &json!({}));
            }
            self.settings.update_status = self.update.status.clone();
        }
        if copy_url {
            ctx.copy_text(url.clone());
            self.update.notice = translate("发布页链接已复制");
            self.toast("发布页链接已复制");
        }
        if open_settings {
            self.update.notice_visible = false;
            cmds.push(Cmd::OpenSettings(
                crate::pages::settings::SettingsSection::Update,
            ));
        }
        if dismiss_version {
            self.update.notice_visible = false;
            self.backend
                .kv_set("hongguo:update-dismissed:v1", Some(&version));
            self.toast(translate(&format!("已忽略 v{version} 更新提醒")));
        }
        if close {
            self.update.notice_visible = false;
        }
    }

    pub(crate) fn render_global_modals(
        &mut self,
        ctx: &egui::Context,
        p: &Palette,
        cmds: &mut Vec<Cmd>,
    ) {
        self.render_announcement_modal(ctx, p, cmds);
        self.render_update_modal(ctx, p, cmds);
        self.render_search_modals(ctx, p);
    }
}

fn direction_label(direction: &str) -> &'static str {
    match direction {
        "prev" => "查找上一季",
        "all" => "查看全部季",
        _ => "查找下一季",
    }
}
