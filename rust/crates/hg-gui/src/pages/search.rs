//! SearchPanel and HongguoDownload pages: keyword/search links, source switch,
//! episode range selection, quality/source export options, NAS export, season
//! switcher and series picker modals.

use crate::app::{Cmd, HgGuiApp};
use crate::models::{download_quality_label, parse_episode_range, DOWNLOAD_QUALITY_OPTIONS};
use crate::pages::translate;
use crate::pages::{
    badge, caption, card_frame, chip, muted, poster_card, primary_button, progress_bar,
    section_title, text_field,
};
use crate::theme::Palette;
use crate::util::{as_i64_value, jarr, jbool, ji64, jstr, jstr_list, now_ms, truncate_chars};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub const SEARCH_HISTORY_KEY: &str = "hongguo:search-history:v1";

static SEARCH_REQUEST_COUNTER: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_search_request_id(prefix: &str) -> String {
    let tick = SEARCH_REQUEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{tick}", now_ms())
}

pub(crate) fn is_hongguo_numeric_series_id(series_id: &str) -> bool {
    let trimmed = series_id.trim();
    (6..=30).contains(&trimmed.len()) && trimmed.bytes().all(|byte| byte.is_ascii_digit())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchExportProgress {
    pub request_id: String,
    pub series_id: String,
    pub status: String,
    pub kind_label: String,
    pub done: i64,
    pub total: i64,
    pub percent: i64,
    pub vid_index: Option<i64>,
    pub items: i64,
    pub directory: String,
    pub message: String,
    pub last_poll_ms: i64,
}

impl SearchExportProgress {
    pub fn new(
        request_id: impl Into<String>,
        series_id: impl Into<String>,
        kind_label: impl Into<String>,
        total: i64,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            series_id: series_id.into(),
            status: "running".into(),
            kind_label: kind_label.into(),
            done: 0,
            total: total.max(0),
            percent: 0,
            vid_index: None,
            items: 0,
            directory: String::new(),
            message: String::new(),
            last_poll_ms: 0,
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self.status.as_str(), "running" | "paused")
    }

    pub fn apply_status(&mut self, status: &Value) {
        let success = status
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !success {
            self.status = "error".into();
            let err = jstr(status, "error");
            if !err.is_empty() {
                self.message = err;
            } else if self.message.is_empty() {
                self.message = "导出失败".into();
            }
            return;
        }
        let raw = jstr(status, "status");
        let active = jbool(
            status,
            "active",
            matches!(raw.as_str(), "running" | "paused"),
        );
        let paused = jbool(status, "paused", false) || raw == "paused";
        let cancelled = jbool(status, "cancelled", false) || raw == "cancelled";
        let failed = jbool(status, "failed", false) || raw == "error";
        let next_status = if failed {
            "error"
        } else if cancelled {
            "cancelled"
        } else if paused && active {
            "paused"
        } else if active {
            "running"
        } else {
            "done"
        };
        self.status = next_status.into();
        self.done = ji64(status, "done", self.done);
        self.total = ji64(status, "total", self.total);
        let percent = ji64(
            status,
            "percent",
            if self.total > 0 {
                self.done.saturating_mul(100) / self.total
            } else {
                0
            },
        );
        self.percent = percent.clamp(0, 100);
        self.vid_index = status.get("vidIndex").and_then(|value| {
            let index = as_i64_value(value);
            (index > 0).then_some(index)
        });
        self.items = ji64(status, "items", self.items);
        let directory = jstr(status, "directory");
        if !directory.is_empty() {
            self.directory = directory;
        }
        let error = jstr(status, "error");
        if !error.is_empty() {
            self.message = error;
        }
        if self.status == "done" {
            if self.percent < 100 && self.total > 0 {
                self.percent = 100;
            }
            if self.message.is_empty() {
                self.message = "导出完成".into();
            }
        } else if self.status == "cancelled" {
            if self.message.is_empty() {
                self.message = "已取消弹幕下载".into();
            }
        } else if self.status == "error" && self.message.is_empty() {
            self.message = "导出失败".into();
        }
    }

    pub fn status_label(&self) -> String {
        match self.status.as_str() {
            "running" => translate("下载中"),
            "paused" => translate("已暂停"),
            "done" => translate("已完成"),
            "cancelled" => translate("已取消"),
            _ => translate("失败"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SearchState {
    pub loaded: bool,
    pub tab: String,
    pub keyword: String,
    pub link_input: String,
    pub source: String,
    pub page: i64,
    pub result: Value,
    pub suggestions: Vec<Value>,
    pub suggestion_for: String,
    pub history: Vec<String>,
    pub loading: bool,
    pub error: String,
    pub detail: Option<Value>,
    pub detail_title: String,
    pub selected_episodes: Vec<i64>,
    pub range_input: String,
    pub range_error: String,
    pub quality: String,
    pub export: Value,
    pub nas_open: bool,
    pub nas_quality: String,
    pub nas_folder: bool,
    pub nas_result: Option<Value>,
    pub nas_error: String,
    pub season_open: bool,
    pub season_id: String,
    pub season_rows: Vec<Value>,
    pub season_error: String,
    pub picker_open: bool,
    pub picker_query: String,
    pub picker_list: Vec<Value>,
    pub picker_error: String,
    pub query_placeholder_links: bool,
    pub notice: String,
    pub export_progress: Option<SearchExportProgress>,
}

impl Default for SearchState {
    fn default() -> Self {
        Self {
            loaded: false,
            tab: "search".into(),
            keyword: String::new(),
            link_input: String::new(),
            source: "hongguo".into(),
            page: 1,
            result: json!({}),
            suggestions: Vec::new(),
            suggestion_for: String::new(),
            history: Vec::new(),
            loading: false,
            error: String::new(),
            detail: None,
            detail_title: String::new(),
            selected_episodes: Vec::new(),
            range_input: String::new(),
            range_error: String::new(),
            quality: "auto".into(),
            export: json!({"danmaku": false, "comments": false, "reviews": false}),
            nas_open: false,
            nas_quality: "auto".into(),
            nas_folder: true,
            nas_result: None,
            nas_error: String::new(),
            season_open: false,
            season_id: String::new(),
            season_rows: Vec::new(),
            season_error: String::new(),
            picker_open: false,
            picker_query: String::new(),
            picker_list: Vec::new(),
            picker_error: String::new(),
            query_placeholder_links: false,
            notice: String::new(),
            export_progress: None,
        }
    }
}

impl SearchState {
    pub fn clear_text_export(&mut self) {
        self.export_progress = None;
    }
    pub fn reset_selection(&mut self, focus_episode: i64) {
        self.export_progress = None;
        let Some(detail) = self.detail.as_ref() else {
            return;
        };
        let total = ji64(detail, "total", jarr(detail, "episodes").len() as i64);
        self.selected_episodes = if focus_episode > 0 && focus_episode <= total {
            vec![focus_episode]
        } else if total > 0 {
            vec![1]
        } else {
            Vec::new()
        };
        self.range_input = self
            .selected_episodes
            .first()
            .map(|n| n.to_string())
            .unwrap_or_default();
        self.range_error.clear();
        self.notice.clear();
    }
    pub fn export_value(&self) -> Value {
        self.export.clone()
    }
}

/// Reusable series picker modal driven by either the Search or Player page.
pub(crate) fn series_picker_modal(
    ctx: &egui::Context,
    p: &Palette,
    query: &mut String,
    list: &[Value],
    open: &mut bool,
) -> Option<(String, String)> {
    let mut chosen = None;
    if !*open {
        return None;
    }
    let needle = query.trim().to_lowercase();
    let filtered: Vec<Value> = list
        .iter()
        .filter(|s| needle.is_empty() || jstr(s, "series_title").to_lowercase().contains(&needle))
        .cloned()
        .collect();
    egui::Window::new(translate("系列选择"))
        .id(egui::Id::new("hg-series-picker"))
        .collapsible(false)
        .resizable(true)
        .default_width(480.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(
                egui::RichText::new(translate("选择要切换的系列 / 剧集"))
                    .size(13.0)
                    .strong(),
            );
            ui.add(
                egui::TextEdit::singleline(query)
                    .hint_text(translate("搜索剧名…"))
                    .desired_width(400.0),
            );
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    if filtered.is_empty() {
                        muted(ui, p, "没有匹配的剧集。");
                    }
                    for item in filtered.iter() {
                        let sid = jstr(item, "series_id");
                        let title = jstr(item, "series_title");
                        let total = ji64(item, "total", 0);
                        ui.horizontal(|ui| {
                            if chip(ui, p, &truncate_chars(&title, 24), false).clicked() {
                                chosen = Some((sid.clone(), title.clone()));
                                *open = false;
                            }
                            caption(ui, p, format!("{total} 集 · {sid}"));
                        });
                    }
                });
            ui.separator();
            if chip(ui, p, "关闭", false).clicked() {
                *open = false;
            }
        });
    chosen
}

fn search_export_kind_label(export: &Value) -> String {
    let danmaku = export.get("danmaku").and_then(Value::as_bool) == Some(true);
    let comments = export.get("comments").and_then(Value::as_bool) == Some(true);
    let reviews = export.get("reviews").and_then(Value::as_bool) == Some(true);
    if danmaku && comments {
        translate("弹幕与评论")
    } else if comments && !danmaku {
        translate("评论")
    } else if reviews && !danmaku && !comments {
        translate("剧评")
    } else {
        translate("弹幕")
    }
}

fn search_export_default_message(status: &str) -> String {
    match status {
        "cancelled" => translate("已取消弹幕下载"),
        "error" => translate("导出失败"),
        _ => translate("导出完成"),
    }
}

fn render_search_export_card(
    ui: &mut egui::Ui,
    p: &Palette,
    progress: &SearchExportProgress,
    action: &mut Option<String>,
    open_folder: &mut Option<String>,
) {
    let (fg, bg) = match progress.status.as_str() {
        "running" => (p.accent_text, p.accent_soft),
        "paused" => (p.warning, p.warning_bg()),
        "done" => (p.success, p.success_bg),
        "error" => (p.danger, p.danger_bg),
        _ => (p.text_secondary, p.inset),
    };
    crate::pages::inset_frame(p).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            badge(ui, p, &progress.status_label(), fg, bg);
            let summary = if progress.is_active() {
                let mut text = format!(
                    "{} · {} / {} {}",
                    translate(&progress.kind_label),
                    progress.done,
                    progress.total,
                    translate("集")
                );
                if let Some(vid_index) = progress.vid_index.filter(|value| *value > 0) {
                    text.push_str(&format!(" · {}", translate(&format!("第 {vid_index} 集"))));
                }
                if progress.items > 0 {
                    text.push_str(&format!(
                        " · {} {} {}",
                        translate("已获取"),
                        progress.items,
                        translate("条")
                    ));
                }
                text
            } else if !progress.message.is_empty() {
                translate(&progress.message)
            } else {
                search_export_default_message(&progress.status)
            };
            caption(ui, p, summary);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if progress.is_active() {
                    if chip(ui, p, &translate("取消"), false).clicked() {
                        *action = Some("cancel".into());
                    }
                    if chip(
                        ui,
                        p,
                        &translate(if progress.status == "paused" {
                            "继续"
                        } else {
                            "暂停"
                        }),
                        progress.status == "paused",
                    )
                    .clicked()
                    {
                        *action = Some(if progress.status == "paused" {
                            "resume".into()
                        } else {
                            "pause".into()
                        });
                    }
                } else if chip(ui, p, &translate("关闭"), false).clicked() {
                    *action = Some("close".into());
                }
            });
        });
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 52.0).max(100.0);
            progress_bar(ui, p, progress.percent as f32 / 100.0, width);
            ui.label(
                egui::RichText::new(format!("{}%", progress.percent.clamp(0, 100)))
                    .size(11.0)
                    .color(p.text_secondary),
            );
        });
        if !progress.directory.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if chip(
                    ui,
                    p,
                    &translate(&format!("保存到：{}", progress.directory)),
                    false,
                )
                .on_hover_text(translate("点击打开保存文件夹"))
                .clicked()
                {
                    *open_folder = Some(progress.directory.clone());
                }
                if chip(ui, p, &translate("打开文件夹"), false).clicked() {
                    *open_folder = Some(progress.directory.clone());
                }
            });
        }
    });
}

impl HgGuiApp {
    fn load_search_history(&mut self) {
        if self.search.history.is_empty() {
            self.search.history = self
                .backend
                .kv_get(SEARCH_HISTORY_KEY)
                .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
                .unwrap_or_default();
        }
    }

    fn push_search_history(&mut self, keyword: &str) {
        let kw = keyword.trim().to_string();
        if kw.is_empty() {
            return;
        }
        self.search.history.retain(|h| h != &kw);
        self.search.history.insert(0, kw);
        self.search.history.truncate(12);
        if let Ok(raw) = serde_json::to_string(&self.search.history) {
            self.backend.kv_set(SEARCH_HISTORY_KEY, Some(&raw));
        }
    }

    pub(crate) fn run_search(&mut self, keyword: &str) {
        self.search.loading = false;
        self.search.error.clear();
        self.push_search_history(keyword);
        let result = self
            .backend
            .search(keyword, &self.search.source, self.search.page);
        if result.get("success") == Some(&Value::Bool(false)) {
            self.search.error = translate(
                result
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("搜索失败"),
            );
        }
        // Populate suggestions alongside the result.
        let sug = self.backend.search_suggestions(keyword);
        self.search.suggestions = sug;
        self.search.suggestion_for = keyword.trim().to_string();
        self.search.result = result;
        self.search.loaded = true;
    }

    fn resolve_search_input(&mut self, input: &str) -> bool {
        match self.backend.resolve_series(input) {
            Ok(detail) => {
                let title = jstr(&detail, "series_title");
                self.search.detail_title = title;
                self.search.detail = Some(detail);
                self.search.reset_selection(1);
                self.search.error.clear();
                self.search.notice = translate("已解析剧集，可选择集数与清晰度后提交下载或播放。");
                true
            }
            Err(err) => {
                self.search.error = translate(&err);
                false
            }
        }
    }

    fn load_search_detail(&mut self, series_id: &str) -> bool {
        match self.backend.series_episodes(series_id) {
            Ok(detail) => {
                self.search.detail_title = jstr(&detail, "series_title");
                self.search.detail = Some(detail);
                self.search.reset_selection(1);
                self.search.error.clear();
                true
            }
            Err(err) => {
                self.search.error = translate(&err);
                false
            }
        }
    }

    fn open_season_switcher(&mut self, series_id: &str) {
        self.search.season_id = series_id.to_string();
        match self.backend.find_seasons(series_id, "all") {
            Ok(result) => {
                self.search.season_rows = jarr(&result, "results");
                if self.search.season_rows.is_empty() {
                    self.search.season_error = translate("未找到同系列的其他季");
                } else {
                    self.search.season_error.clear();
                }
            }
            Err(err) => {
                self.search.season_rows.clear();
                self.search.season_error = translate(&err);
            }
        }
        self.search.season_open = true;
    }

    fn open_series_picker(&mut self) {
        self.search.picker_list = self.backend.series_list();
        if self.search.picker_list.is_empty() {
            self.search.picker_error = translate("剧库为空：先观看或下载短剧后再选择。");
        } else {
            self.search.picker_error.clear();
        }
        self.search.picker_query.clear();
        self.search.picker_open = true;
    }

    fn submit_search_detail(
        &mut self,
        episodes: &[i64],
        quality: &str,
        export: &Value,
        cmds: &mut Vec<Cmd>,
    ) {
        let Some(detail) = self.search.detail.clone() else {
            return;
        };
        if episodes.is_empty() {
            self.search.range_error = translate("请先选择至少一集");
            return;
        }
        let sid = jstr(&detail, "series_id");
        let title = jstr(&detail, "series_title");
        let cover = jstr(&detail, "cover");
        let want_export = is_hongguo_numeric_series_id(&sid)
            && ["danmaku", "comments", "reviews"]
                .iter()
                .any(|key| export.get(*key).and_then(Value::as_bool) == Some(true));
        if want_export {
            let detail_eps = jarr(&detail, "episodes");
            let selected_eps: Vec<Value> = episodes
                .iter()
                .filter_map(|index| {
                    detail_eps
                        .iter()
                        .find(|episode| {
                            ji64(episode, "vid_index", 0) == *index
                                && !jbool(episode, "locked", false)
                        })
                        .cloned()
                        .or_else(|| {
                            (*index > 0).then(|| {
                                json!({
                                    "vid": format!("{sid}-{index}"),
                                    "vid_index": index,
                                    "title": "",
                                })
                            })
                        })
                })
                .collect();
            if selected_eps.is_empty() {
                self.search.range_error = translate("没有可下载弹幕的分集");
                return;
            }
            let request_id = next_search_request_id("batch");
            let kind_label = search_export_kind_label(export);
            self.search.export_progress = Some(SearchExportProgress::new(
                request_id.clone(),
                &sid,
                kind_label,
                episodes.len() as i64,
            ));
            let res = self.backend.download_action(
                "download_batch",
                &json!({
                    "seriesId": sid,
                    "seriesTitle": title,
                    "cover": cover,
                    "episodes": selected_eps,
                    "quality": quality,
                    "export": export,
                    "requestId": request_id,
                }),
            );
            if res.get("success") == Some(&Value::Bool(true)) {
                self.search.error.clear();
                let export_requested = jbool(&res, "exportRequested", false);
                if export_requested {
                    let returned_id = jstr(&res, "requestId");
                    if let Some(progress) = self.search.export_progress.as_mut() {
                        if progress.request_id == request_id && !returned_id.is_empty() {
                            progress.request_id = returned_id;
                        }
                    }
                    self.search.notice = translate(&format!(
                        "已提交 {} 集下载任务（同步导出文字数据）",
                        episodes.len()
                    ));
                } else {
                    self.search.export_progress = None;
                    self.search.notice =
                        translate(&format!("已提交 {} 集下载任务", episodes.len()));
                }
                return;
            }
            self.search.export_progress = None;
            let err = jstr(&res, "error");
            self.search.error = translate(if err.is_empty() {
                "提交下载失败"
            } else {
                &err
            });
            return;
        }
        cmds.push(Cmd::QueueEpisodes {
            series_id: sid,
            series_title: title,
            cover,
            episodes: episodes.to_vec(),
            quality: quality.to_string(),
            export: export.clone(),
        });
        self.search.notice = translate(&format!("已提交 {} 集下载任务", episodes.len()));
    }

    pub(crate) fn poll_search_text_export(&mut self, ctx: &egui::Context) {
        self.poll_search_text_export_inner(ctx, false);
    }

    pub(crate) fn poll_search_text_export_inner(&mut self, ctx: &egui::Context, force: bool) {
        let Some(progress) = self.search.export_progress.as_ref() else {
            return;
        };
        if !progress.is_active() {
            return;
        }
        let now = now_ms();
        if !force && progress.last_poll_ms != 0 && now - progress.last_poll_ms < 300 {
            ctx.request_repaint_after(Duration::from_millis(300));
            return;
        }
        let request_id = progress.request_id.clone();
        let series_id = progress.series_id.clone();
        let was_active = progress.is_active();
        let res = self
            .backend
            .download_action("text_export_status", &json!({"requestId": request_id}));
        let mut final_notice: Option<String> = None;
        if let Some(progress) = self.search.export_progress.as_mut() {
            if progress.request_id != request_id {
                return;
            }
            progress.apply_status(&res);
            progress.last_poll_ms = now;
            if progress.series_id.is_empty() {
                progress.series_id = series_id;
            }
            if was_active && !progress.is_active() {
                let message = if progress.message.is_empty() {
                    search_export_default_message(&progress.status)
                } else {
                    translate(&progress.message)
                };
                final_notice = Some(message);
            }
        }
        if let Some(message) = final_notice {
            self.search.notice = message;
        }
        if self
            .search
            .export_progress
            .as_ref()
            .map(|progress| progress.is_active())
            .unwrap_or(false)
        {
            ctx.request_repaint_after(Duration::from_millis(300));
        } else {
            ctx.request_repaint();
        }
    }

    pub(crate) fn toggle_search_text_export_pause(&mut self) {
        let Some(progress) = self.search.export_progress.as_ref() else {
            return;
        };
        if !progress.is_active() {
            return;
        }
        let paused = progress.status == "paused";
        let request_id = progress.request_id.clone();
        let op = if paused {
            "resume_text_export"
        } else {
            "pause_text_export"
        };
        let res = self
            .backend
            .download_action(op, &json!({"requestId": request_id}));
        if res.get("success") == Some(&Value::Bool(true)) {
            if let Some(progress) = self.search.export_progress.as_mut() {
                if progress.request_id == request_id {
                    progress.status = if paused { "running" } else { "paused" }.into();
                }
            }
        } else {
            let err = jstr(&res, "error");
            self.search.error = translate(if err.is_empty() { "操作失败" } else { &err });
        }
    }

    pub(crate) fn cancel_search_text_export(&mut self) {
        let Some(progress) = self.search.export_progress.as_ref() else {
            return;
        };
        if !progress.is_active() {
            return;
        }
        let request_id = progress.request_id.clone();
        let res = self
            .backend
            .download_action("cancel_text_export", &json!({"requestId": request_id}));
        if res.get("success") == Some(&Value::Bool(true)) {
            if let Some(progress) = self.search.export_progress.as_mut() {
                if progress.request_id == request_id {
                    progress.status = "cancelled".into();
                    progress.message = "已取消弹幕下载".into();
                    progress.last_poll_ms = 0;
                }
            }
        } else {
            let err = jstr(&res, "error");
            self.search.error = translate(if err.is_empty() { "取消失败" } else { &err });
        }
    }

    pub(crate) fn open_search_export_folder(&mut self, dir: impl Into<String>) {
        let dir = dir.into();
        if dir.trim().is_empty() {
            return;
        }
        let res = self
            .backend
            .download_action("open_export_folder", &json!({"dirPath": dir}));
        if res.get("success") != Some(&Value::Bool(true)) {
            let err = jstr(&res, "error");
            self.search.error = translate(if err.is_empty() {
                "无法打开文件夹"
            } else {
                &err
            });
        }
    }

    pub(crate) fn start_search_danmaku_only(
        &mut self,
        sid: &str,
        title: &str,
        episodes: Vec<Value>,
    ) {
        if !is_hongguo_numeric_series_id(sid) || episodes.is_empty() {
            self.search.error = translate("没有可下载弹幕的分集");
            return;
        }
        let request_id = next_search_request_id("dm");
        let total = episodes.len() as i64;
        self.search.export_progress = Some(SearchExportProgress::new(
            request_id.clone(),
            sid,
            translate("弹幕"),
            total,
        ));
        let res = self.backend.download_action(
            "export_danmaku_only",
            &json!({
                "seriesId": sid,
                "seriesTitle": title,
                "episodes": episodes,
                "requestId": request_id,
            }),
        );
        if res.get("success") == Some(&Value::Bool(true)) {
            let count = ji64(&res, "count", total);
            let returned_id = jstr(&res, "requestId");
            if let Some(progress) = self.search.export_progress.as_mut() {
                if progress.request_id == request_id {
                    progress.total = count;
                    if !returned_id.is_empty() {
                        progress.request_id = returned_id;
                    }
                }
            }
            self.search.error.clear();
            self.search.notice = translate(&format!(
                "已开始后台导出 {count} 集弹幕（不下载视频），完成后自动保存到剧集下载目录。"
            ));
        } else {
            self.search.export_progress = None;
            let err = jstr(&res, "error");
            self.search.error = translate(if err.is_empty() {
                "弹幕导出提交失败"
            } else {
                &err
            });
        }
    }

    pub(crate) fn search_page(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &Palette,
        cmds: &mut Vec<Cmd>,
    ) {
        self.load_search_history();
        self.poll_search_text_export(ctx);
        if !self.search.loaded && !self.search.keyword.trim().is_empty() {
            let kw = self.search.keyword.clone();
            self.run_search(&kw);
        } else if !self.search.loaded {
            self.search.loaded = true;
        }
        if self.search.loaded
            && !self.search.keyword.trim().is_empty()
            && self.search.suggestion_for != self.search.keyword.trim()
        {
            let kw = self.search.keyword.trim().to_string();
            self.search.suggestions = self.backend.search_suggestions(&kw);
            self.search.suggestion_for = kw;
        }

        let mut run_search_now = false;
        let mut reload = false;
        let mut resolve_input: Option<String> = None;
        let mut open_detail: Option<String> = None;
        let mut play_result: Option<(String, String)> = None;
        let mut page_delta: Option<i64> = None;
        let mut use_history: Option<String> = None;
        let mut change_source: Option<String> = None;
        let mut tab_switch: Option<String> = None;
        let mut submit_episodes: Option<(Vec<i64>, String, Value)> = None;
        let mut play_detail_now = false;
        let mut clear_detail = false;
        let mut open_nas = false;
        let mut nas_export_now = false;
        let mut open_seasons: Option<String> = None;
        let mut open_picker = false;
        let mut download_result_now: Option<(String, String)> = None;
        let mut danmaku_only: Option<(String, String, Vec<Value>)> = None;
        let mut export_action: Option<String> = None;
        let mut export_open_dir: Option<String> = None;

        crate::pages::page_header(
            ui,
            p,
            "搜索与下载",
            "支持关键词/链接/剧集 ID、来源切换、选集范围（如 1-30）、清晰度与导出选项。",
        );
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (id, label) in [("search", "搜索短剧"), ("download", "下载解析")] {
                    let selected = self.search.tab == id;
                    if chip(ui, p, label, selected).clicked() && !selected {
                        tab_switch = Some(id.into());
                    }
                }
                ui.separator();
                ui.label(
                    egui::RichText::new(translate("来源"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                let mut sources: Vec<(String, String)> = vec![("all".into(), "全部来源".into())];
                for s in hg_sources::models::get_media_sources(&self.settings_value) {
                    sources.push((jstr(&s, "id"), jstr(&s, "label")));
                }
                if sources.len() == 1 {
                    sources.push(("hongguo".into(), "红果".into()));
                }
                for (id, label) in sources {
                    let selected = self.search.source == id;
                    if chip(ui, p, &label, selected).clicked() && !selected {
                        change_source = Some(id);
                    }
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let resp = text_field(
                    ui,
                    &mut self.search.keyword,
                    "搜索剧名、题材或关键词；输入链接/ID 请用右侧解析框",
                    360.0,
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    run_search_now = true;
                }
                if primary_button(ui, p, "搜索").clicked() {
                    run_search_now = true;
                }
                ui.separator();
                let link_resp = text_field(
                    ui,
                    &mut self.search.link_input,
                    "粘贴分享链接、19 位剧集 ID 或剧名",
                    320.0,
                );
                if link_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    resolve_input = Some(self.search.link_input.clone());
                }
                if chip(ui, p, "解析链接 / ID", false).clicked() {
                    resolve_input = Some(self.search.link_input.clone());
                }
                if chip(ui, p, "从剧库选系列", false).clicked() {
                    open_picker = true;
                }
            });
            if !self.search.suggestions.is_empty() && self.search.tab == "search" {
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    caption(ui, p, "联想：");
                    let sugg = self.search.suggestions.clone();
                    for s in sugg {
                        let text = jstr(&s, "text");
                        if chip(ui, p, &text, false).clicked() {
                            self.search.keyword = text.clone();
                            use_history = Some(text);
                        }
                    }
                });
            }
            if !self.search.history.is_empty() && self.search.tab == "search" {
                ui.horizontal_wrapped(|ui| {
                    caption(ui, p, "最近搜索：");
                    let hist = self.search.history.clone();
                    for h in hist {
                        if chip(ui, p, &h, false).clicked() {
                            use_history = Some(h);
                        }
                    }
                    if chip(ui, p, "清除历史", false).clicked() {
                        self.search.history.clear();
                        self.backend.kv_set(SEARCH_HISTORY_KEY, None);
                    }
                });
            }
            if !self.search.error.is_empty() {
                ui.label(
                    egui::RichText::new(&self.search.error)
                        .size(12.0)
                        .color(p.danger),
                );
            }
            if !self.search.notice.is_empty() {
                ui.label(
                    egui::RichText::new(&self.search.notice)
                        .size(12.0)
                        .color(p.success),
                );
            }
        });

        if let Some(tab) = tab_switch {
            self.search.tab = tab;
        }
        if let Some(src) = change_source {
            self.search.source = src;
            if !self.search.keyword.trim().is_empty() || self.search.tab == "download" {
                reload = true;
            }
        }
        if run_search_now {
            let kw = self.search.keyword.trim().to_string();
            if kw.is_empty() {
                self.search.error = translate("请输入搜索关键词");
            } else {
                self.search.page = 1;
                self.run_search(&kw);
            }
        }
        if let Some(kw) = use_history {
            self.search.keyword = kw.clone();
            self.search.page = 1;
            self.run_search(&kw);
        }
        if let Some(input) = resolve_input {
            if input.trim().is_empty() {
                self.search.error = translate("请输入分享链接或剧集 ID");
            } else {
                self.resolve_search_input(input.trim());
            }
        }
        if reload {
            let kw = self.search.keyword.clone();
            self.run_search(&kw);
        }
        if let Some(delta) = page_delta {
            let cur = ji64(&self.search.result, "page", self.search.page);
            let pages = ji64(&self.search.result, "totalPages", 1).max(1);
            let next = (cur + delta).clamp(1, pages);
            self.search.page = next;
            let kw = if self.search.keyword.trim().is_empty() {
                "短剧".to_string()
            } else {
                self.search.keyword.clone()
            };
            self.run_search(&kw);
        }

        // Results
        let results = jarr(&self.search.result, "results");
        let page_no = ji64(&self.search.result, "page", self.search.page);
        let pages = ji64(&self.search.result, "totalPages", 1).max(1);
        let total = ji64(&self.search.result, "total", results.len() as i64);
        if !results.is_empty() {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                section_title(
                    ui,
                    p,
                    if self.search.keyword.trim().is_empty() {
                        "搜索结果"
                    } else {
                        "关键词结果"
                    },
                );
                caption(
                    ui,
                    p,
                    format!(
                        "共 {total} 部 · 第 {page_no}/{pages} 页 · 来源 {}",
                        self.search.source
                    ),
                );
                if chip(ui, p, "← 上一页", false).clicked() && page_no > 1 {
                    page_delta = Some(-1);
                }
                if chip(ui, p, "下一页 →", false).clicked() && page_no < pages {
                    page_delta = Some(1);
                }
            });
            ui.add_space(4.0);
            let available = ui.available_width();
            let card_w = self.poster_size.card_min_width().max(132.0);
            let cols = ((available + 8.0) / (card_w + 8.0)).floor().max(1.0) as usize;
            let cell_w = ((available - 8.0 * (cols as f32 - 1.0)) / cols as f32).max(100.0);
            let mut row: Vec<Value> = Vec::new();
            let mut flush = |ui: &mut egui::Ui, row: &mut Vec<Value>| {
                ui.horizontal_top(|ui| {
                    for item in row.iter() {
                        let sid = jstr(item, "series_id");
                        let title = jstr(item, "series_title");
                        let source = jstr(item, "source");
                        ui.allocate_ui_with_layout(
                            egui::vec2(cell_w, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                let resp = poster_card(
                                    ui,
                                    p,
                                    &title,
                                    &jstr(item, "cover"),
                                    cell_w,
                                    &format!("{} · {}集", source, ji64(item, "total", 0)),
                                    if jbool(item, "new_release", false) {
                                        "新"
                                    } else {
                                        ""
                                    },
                                );
                                if resp.clicked() {
                                    open_detail = Some(sid.clone());
                                }
                                ui.label(
                                    egui::RichText::new(truncate_chars(&title, 18))
                                        .size(12.5)
                                        .strong(),
                                );
                                caption(
                                    ui,
                                    p,
                                    format!(
                                        "{} · {} · {} 分",
                                        jstr_list(item, "tags").join("/"),
                                        jstr(item, "heat"),
                                        item.get("rating").and_then(Value::as_f64).unwrap_or(0.0)
                                    ),
                                );
                                ui.horizontal(|ui| {
                                    if chip(ui, p, "选集", false).clicked() {
                                        open_detail = Some(sid.clone());
                                    }
                                    if chip(ui, p, "播放", false).clicked() {
                                        play_result = Some((sid.clone(), title.clone()));
                                    }
                                    if chip(ui, p, "下载", false).clicked() {
                                        download_result_now = Some((sid.clone(), title.clone()));
                                    }
                                });
                            },
                        );
                    }
                });
                ui.add_space(6.0);
                row.clear();
            };
            for item in results.iter() {
                row.push(item.clone());
                if row.len() >= cols {
                    flush(ui, &mut row);
                }
            }
            flush(ui, &mut row);
        } else if self.search.tab == "search"
            && !self.search.keyword.trim().is_empty()
            && self.search.suggestions.is_empty()
        {
            ui.add_space(6.0);
            card_frame(p).show(ui, |ui| {
                muted(
                    ui,
                    p,
                    "没有找到匹配短剧，试试更短的关键词、切换来源，或直接粘贴分享链接/ID。",
                );
            });
        }

        // Detail and range selection (shared by search/download tabs)
        if let Some(detail) = self.search.detail.clone() {
            let title = jstr(&detail, "series_title");
            let sid = jstr(&detail, "series_id");
            let total_eps = ji64(&detail, "total", jarr(&detail, "episodes").len() as i64);
            let tags = jstr_list(&detail, "tags");
            let intro = jstr(&detail, "intro");
            let mut sel = self.search.selected_episodes.clone();
            let mut range_text = self.search.range_input.clone();
            let mut range_error = self.search.range_error.clone();
            let mut quality = self.search.quality.clone();
            let mut export = self.search.export.clone();
            let detail_is_hongguo = is_hongguo_numeric_series_id(&sid);
            let export_active = self
                .search
                .export_progress
                .as_ref()
                .map(|progress| progress.is_active())
                .unwrap_or(false);
            ui.add_space(10.0);
            card_frame(p).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    section_title(ui, p, &format!("选集与下载 · {}", title));
                    badge(
                        ui,
                        p,
                        &format!("共 {total_eps} 集"),
                        p.text_secondary,
                        p.inset,
                    );
                    if !tags.is_empty() {
                        muted(ui, p, tags.join(" / "));
                    }
                    if chip(ui, p, "季切换", false).clicked() {
                        open_seasons = Some(sid.clone());
                    }
                    if chip(
                        ui,
                        p,
                        if self.search.nas_open {
                            "收起 NAS"
                        } else {
                            "导出到 NAS"
                        },
                        self.search.nas_open,
                    )
                    .clicked()
                    {
                        open_nas = true;
                    }
                });
                if !intro.is_empty() {
                    ui.label(
                        egui::RichText::new(intro)
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                }
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(translate("集数范围"))
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut range_text)
                            .hint_text(translate("1-30 或 1,5,10"))
                            .desired_width(170.0),
                    );
                    if chip(ui, p, "解析", false).clicked() {
                        match parse_episode_range(&range_text, total_eps) {
                            Ok(v) => {
                                sel = v;
                                range_error.clear();
                            }
                            Err(e) => range_error = translate(&e),
                        }
                    }
                    for (label, expr) in [
                        ("全选", format!("1-{total_eps}")),
                        ("1-10", "1-10".into()),
                        ("11-20", "11-20".into()),
                        ("1-5", "1-5".into()),
                    ] {
                        if chip(ui, p, label, false).clicked() {
                            match parse_episode_range(&expr, total_eps) {
                                Ok(v) => {
                                    sel = v;
                                    range_text = expr;
                                    range_error.clear();
                                }
                                Err(e) => range_error = translate(&e),
                            }
                        }
                    }
                    if chip(ui, p, "清空", false).clicked() {
                        sel.clear();
                        range_text.clear();
                        range_error.clear();
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(translate("清晰度"))
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                    egui::ComboBox::from_id_salt("search-download-quality")
                        .selected_text(translate(&download_quality_label(&quality)))
                        .show_ui(ui, |ui| {
                            for q in DOWNLOAD_QUALITY_OPTIONS {
                                if ui
                                    .selectable_label(
                                        quality == q,
                                        translate(&download_quality_label(q)),
                                    )
                                    .clicked()
                                {
                                    quality = q.to_string();
                                }
                            }
                        });
                    ui.separator();
                    let mut dm = export
                        .get("danmaku")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let mut cm = export
                        .get("comments")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let mut rv = export
                        .get("reviews")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if ui.checkbox(&mut dm, translate("弹幕 sidecar")).changed() {
                        export["danmaku"] = json!(dm);
                    }
                    if ui.checkbox(&mut cm, translate("评论 sidecar")).changed() {
                        export["comments"] = json!(cm);
                    }
                    if ui.checkbox(&mut rv, translate("剧评 sidecar")).changed() {
                        export["reviews"] = json!(rv);
                    }
                    caption(ui, p, format!("已选 {} 集", sel.len()));
                });
                if !range_error.is_empty() {
                    ui.label(egui::RichText::new(&range_error).size(12.0).color(p.danger));
                }
                egui::ScrollArea::vertical()
                    .id_salt("search-ep-grid")
                    .max_height(140.0)
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let mut toggle: Option<i64> = None;
                            for n in 1..=total_eps.max(0) {
                                let chosen = sel.contains(&n);
                                let btn = egui::Button::new(
                                    egui::RichText::new(format!("{n}")).size(11.5).color(
                                        if chosen {
                                            p.accent_text
                                        } else {
                                            p.text_secondary
                                        },
                                    ),
                                )
                                .fill(if chosen { p.accent_soft } else { p.inset })
                                .stroke(egui::Stroke::new(
                                    1.0_f32,
                                    if chosen {
                                        p.accent_border
                                    } else {
                                        p.border_muted
                                    },
                                ));
                                if ui.add_sized([34.0, 24.0], btn).clicked() {
                                    toggle = Some(n);
                                }
                            }
                            if let Some(n) = toggle {
                                if let Some(pos) = sel.iter().position(|x| *x == n) {
                                    sel.remove(pos);
                                } else {
                                    sel.push(n);
                                    sel.sort_unstable();
                                }
                            }
                        });
                    });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if primary_button(ui, p, &format!("提交下载（{} 集）", sel.len())).clicked()
                    {
                        // Validate immediately before applying.
                        if let Err(e) = parse_episode_range(&range_text, total_eps) {
                            let _ = e;
                        }
                        submit_episodes = Some((sel.clone(), quality.clone(), export.clone()));
                    }
                    if chip(ui, p, "播放所选首集", false).clicked() {
                        play_detail_now = true;
                    }
                    if chip(ui, p, "继续播放", false).clicked() {
                        play_detail_now = true;
                    }
                    if detail_is_hongguo {
                        let label = translate(&format!("仅下载弹幕 ({}/{})", sel.len(), total_eps));
                        let resp = ui
                            .add_enabled_ui(!sel.is_empty() && !export_active, |ui| {
                                chip(ui, p, &label, false)
                            })
                            .inner;
                        if resp
                            .on_hover_text(translate("只下载选中集数的弹幕文件，不下载视频"))
                            .clicked()
                        {
                            let detail_eps = jarr(&detail, "episodes");
                            let selected_eps: Vec<Value> = sel
                                .iter()
                                .filter_map(|index| {
                                    detail_eps
                                        .iter()
                                        .find(|episode| {
                                            ji64(episode, "vid_index", 0) == *index
                                                && !jbool(episode, "locked", false)
                                        })
                                        .cloned()
                                        .or_else(|| {
                                            (*index > 0).then(|| {
                                                json!({
                                                    "vid": format!("{sid}-{index}"),
                                                    "vid_index": index,
                                                    "title": "",
                                                })
                                            })
                                        })
                                })
                                .collect();
                            danmaku_only = Some((sid.clone(), title.clone(), selected_eps));
                        }
                    }
                    if chip(ui, p, "复制分享链接", false).clicked() {
                        let link = crate::models::official_share_url(&sid);
                        ctx.copy_text(link.clone());
                        self.search.notice = translate(&format!("已复制：{link}"));
                    }
                    if chip(ui, p, "关闭详情", false).clicked() {
                        clear_detail = true;
                    }
                });
            });
            self.search.selected_episodes = sel;
            self.search.range_input = range_text;
            self.search.range_error = range_error;
            self.search.quality = quality;
            self.search.export = export;
            if let Some(progress) = self.search.export_progress.clone() {
                if progress.series_id == sid || progress.series_id.is_empty() {
                    ui.add_space(6.0);
                    card_frame(p).show(ui, |ui| {
                        render_search_export_card(
                            ui,
                            p,
                            &progress,
                            &mut export_action,
                            &mut export_open_dir,
                        );
                    });
                }
            }

            if self.search.nas_open {
                ui.add_space(6.0);
                card_frame(p).show(ui, |ui| {
                    section_title(ui, p, "NAS 导出");
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(translate("目标剧集"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        ui.label(egui::RichText::new(&title).strong());
                        ui.label(
                            egui::RichText::new(translate("清晰度"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        egui::ComboBox::from_id_salt("nas-quality")
                            .selected_text(translate(&download_quality_label(
                                &self.search.nas_quality,
                            )))
                            .show_ui(ui, |ui| {
                                for q in DOWNLOAD_QUALITY_OPTIONS {
                                    if ui
                                        .selectable_label(
                                            self.search.nas_quality == q,
                                            translate(&download_quality_label(q)),
                                        )
                                        .clicked()
                                    {
                                        self.search.nas_quality = q.to_string();
                                    }
                                }
                            });
                        ui.checkbox(&mut self.search.nas_folder, translate("按剧名创建目录"));
                        if primary_button(ui, p, "导出到 NAS").clicked() {
                            nas_export_now = true;
                        }
                        if chip(ui, p, "收起 NAS", false).clicked() {
                            open_nas = true;
                        }
                    });
                    if let Some(result) = &self.search.nas_result {
                        muted(
                            ui,
                            p,
                            format!(
                                "已处理 {} 个文件 · 复制 {} · 目录 {}",
                                ji64(result, "count", 0),
                                ji64(result, "copied", 0),
                                jstr(result, "directory")
                            ),
                        );
                        for w in jstr_list(result, "warnings") {
                            caption(ui, p, format!("提示：{w}"));
                        }
                    }
                    if !self.search.nas_error.is_empty() {
                        ui.label(egui::RichText::new(&self.search.nas_error).color(p.danger));
                    }
                });
            }

            if open_nas {
                self.search.nas_open = !self.search.nas_open;
            }
            if nas_export_now {
                match self.backend.nas_export(
                    &sid,
                    &self.search.nas_quality,
                    self.search.nas_folder,
                ) {
                    Ok(result) => {
                        self.search.nas_result = Some(result);
                        self.search.nas_error.clear();
                    }
                    Err(err) => {
                        self.search.nas_result = None;
                        self.search.nas_error = translate(&err);
                    }
                }
            }
            if submit_episodes.is_some() {
                let (sel, quality, export) = submit_episodes.clone().unwrap();
                if sel.is_empty() {
                    self.search.range_error = translate("请先选择至少一集");
                } else {
                    self.submit_search_detail(&sel, &quality, &export, cmds);
                }
            }
            if play_detail_now {
                let target = self.search.selected_episodes.first().copied().unwrap_or(1);
                cmds.push(Cmd::OpenPlayerDetail {
                    detail: detail.clone(),
                    vid_index: target,
                    resume: true,
                    auto_play: true,
                });
            }
            if clear_detail {
                self.search.detail = None;
                self.search.clear_text_export();
            }
            if let Some(sid) = open_seasons {
                self.open_season_switcher(&sid);
            }
        }

        if let Some((sid, title, episodes)) = danmaku_only.take() {
            self.start_search_danmaku_only(&sid, &title, episodes);
        }
        if let Some(action) = export_action.take() {
            match action.as_str() {
                "pause" | "resume" => self.toggle_search_text_export_pause(),
                "cancel" => self.cancel_search_text_export(),
                "close" => self.search.clear_text_export(),
                _ => {}
            }
        }
        if let Some(dir) = export_open_dir.take() {
            self.open_search_export_folder(dir);
        }
        if open_picker {
            self.open_series_picker();
        }
        if let Some(sid) = open_detail {
            self.browse.source = "hongguo".into();
            if !self.load_search_detail(&sid) {
                let title = self.search.detail_title.clone();
                cmds.push(Cmd::OpenSeriesDetail {
                    series_id: sid,
                    title,
                    episode: None,
                });
            }
        }
        if let Some((sid, title)) = play_result {
            cmds.push(Cmd::PlaySeries {
                series_id: sid,
                title,
                vid_index: 0,
                resume: true,
            });
        }
        if let Some((sid, title)) = download_result_now {
            if self.load_search_detail(&sid) {
                self.search.tab = "download".into();
            } else {
                cmds.push(Cmd::OpenSeriesDetail {
                    series_id: sid,
                    title,
                    episode: None,
                });
            }
        }

        // Season switcher modal is rendered once by render_global_modals.
        if self.search.picker_open {
            let mut query = std::mem::take(&mut self.search.picker_query);
            let mut open = true;
            let chosen = series_picker_modal(
                ctx,
                p,
                &mut query,
                &self.search.picker_list.clone(),
                &mut open,
            );
            self.search.picker_query = query;
            self.search.picker_open = open;
            if let Some((sid, _title)) = chosen {
                if self.load_search_detail(&sid) {
                    self.search.notice = translate("已从剧库载入系列");
                }
            }
        }
    }

    pub(crate) fn render_search_modals(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.search.season_open {
            return;
        }
        let mut chosen: Option<String> = None;
        let mut close = false;
        egui::Window::new(translate("季切换"))
            .id(egui::Id::new("hg-season-switcher-global"))
            .collapsible(false)
            .resizable(true)
            .default_width(460.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                muted(ui, p, "同一系列的不同季；选择后切换当前详情与剧集列表。");
                if !self.search.season_error.is_empty() {
                    ui.label(egui::RichText::new(&self.search.season_error).color(p.warning));
                }
                egui::ScrollArea::vertical()
                    .max_height(300.0)
                    .show(ui, |ui| {
                        for row in self.search.season_rows.clone() {
                            let sid = jstr(&row, "series_id");
                            let title = jstr(&row, "series_title");
                            let season = ji64(&row, "season", 1);
                            ui.horizontal(|ui| {
                                badge(
                                    ui,
                                    p,
                                    &format!("第 {season} 季"),
                                    p.accent_text,
                                    p.accent_soft,
                                );
                                ui.label(egui::RichText::new(&title).strong());
                                if chip(ui, p, "切换", false).clicked() {
                                    chosen = Some(sid);
                                }
                            });
                        }
                    });
                ui.separator();
                if chip(ui, p, "关闭", false).clicked() {
                    close = true;
                }
            });
        if let Some(sid) = chosen {
            if self.load_search_detail(&sid) {
                self.search.notice = translate("已切换季");
            }
            self.search.season_open = false;
        }
        if close {
            self.search.season_open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::DemoBackend;
    use crate::media::MockEngine;

    fn demo_app() -> HgGuiApp {
        let mut app = HgGuiApp::new(
            Box::new(DemoBackend::new()),
            Box::new(MockEngine::default()),
        );
        app.announcement.visible = false;
        app.update.notice_visible = false;
        app.smoke_frames = None;
        app
    }

    #[test]
    fn search_danmaku_export_transitions_against_demo_backend() {
        let mut app = demo_app();
        let dir = std::env::temp_dir().join(format!(
            "hg-gui-search-export-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        app.backend
            .save_settings(&json!({"root": dir.display().to_string()}))
            .unwrap();
        let sid = "7503745441910017049";
        let episodes = vec![
            json!({"vid": "7503780574541122622", "vid_index": 1, "title": ""}),
            json!({"vid": "7503780574541122623", "vid_index": 2, "title": ""}),
        ];
        app.search.detail = Some(json!({
            "series_id": sid,
            "series_title": "演示剧",
            "total": 2,
            "episodes": episodes,
        }));
        app.search.detail_title = "演示剧".into();
        app.search.reset_selection(1);
        assert!(app.search.selected_episodes.contains(&1));

        app.start_search_danmaku_only(sid, "演示剧", episodes.clone());
        let progress = app.search.export_progress.as_ref().unwrap();
        assert_eq!(progress.status, "running");
        assert_eq!(progress.total, 2);
        let ctx = egui::Context::default();
        app.poll_search_text_export_inner(&ctx, true);
        let progress = app.search.export_progress.as_ref().unwrap();
        assert_eq!(progress.status, "running");
        assert_eq!(progress.done, 1);
        assert_eq!(progress.percent, 50);
        assert!(progress.vid_index.is_some());
        assert!(!progress.directory.is_empty());
        app.toggle_search_text_export_pause();
        assert_eq!(
            app.search.export_progress.as_ref().unwrap().status,
            "paused"
        );
        app.poll_search_text_export_inner(&ctx, true);
        let progress = app.search.export_progress.as_ref().unwrap();
        assert_eq!(progress.status, "paused");
        assert_eq!(progress.done, 1);
        app.toggle_search_text_export_pause();
        assert_eq!(
            app.search.export_progress.as_ref().unwrap().status,
            "running"
        );
        app.poll_search_text_export_inner(&ctx, true);
        let progress = app.search.export_progress.as_ref().unwrap();
        assert_eq!(progress.status, "done");
        assert_eq!(progress.percent, 100);
        assert_eq!(progress.done, 2);

        app.start_search_danmaku_only(sid, "演示剧", episodes);
        app.poll_search_text_export_inner(&ctx, true);
        app.cancel_search_text_export();
        let progress = app.search.export_progress.as_ref().unwrap();
        assert_eq!(progress.status, "cancelled");
        assert!(!progress.is_active());
        app.poll_search_text_export_inner(&ctx, true);
        assert_eq!(
            app.search.export_progress.as_ref().unwrap().status,
            "cancelled"
        );
        app.search.reset_selection(1);
        assert!(app.search.export_progress.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_batch_download_passes_request_id_and_tracks_export_progress() {
        let mut app = demo_app();
        let dir = std::env::temp_dir().join(format!(
            "hg-gui-search-batch-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        app.backend
            .save_settings(&json!({"root": dir.display().to_string()}))
            .unwrap();
        let sid = "7503745441910017049";
        let episodes = vec![
            json!({"vid": "7503780574541122622", "vid_index": 1, "title": ""}),
            json!({"vid": "7503780574541122623", "vid_index": 2, "title": ""}),
        ];
        app.search.detail = Some(json!({
            "series_id": sid,
            "series_title": "演示剧",
            "total": 2,
            "episodes": episodes,
        }));
        app.search.detail_title = "演示剧".into();
        app.search.reset_selection(1);
        let mut cmds = Vec::new();
        app.submit_search_detail(
            &[1, 2],
            "auto",
            &json!({"danmaku": true, "comments": false, "reviews": false}),
            &mut cmds,
        );
        assert!(cmds.is_empty(), "batch export goes through download_action");
        let progress = app.search.export_progress.as_ref().unwrap();
        assert_eq!(progress.status, "running");
        assert_eq!(progress.total, 2);
        assert!(!progress.request_id.is_empty());
        assert_eq!(progress.series_id, sid);
        let ctx = egui::Context::default();
        app.poll_search_text_export_inner(&ctx, true);
        app.poll_search_text_export_inner(&ctx, true);
        let progress = app.search.export_progress.as_ref().unwrap();
        assert_eq!(progress.status, "done");
        assert_eq!(progress.percent, 100);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
