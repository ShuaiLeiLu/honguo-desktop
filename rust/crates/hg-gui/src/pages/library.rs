//! WatchHistory and DownloadManager pages.

use crate::app::{Cmd, HgGuiApp};
use crate::models::{download_quality_label, DOWNLOAD_QUALITY_OPTIONS};
use crate::pages::translate;
use crate::pages::{
    badge, caption, card_frame, chip, danger_button, muted, page_header, progress_bar,
    section_title, status_badge,
};
use crate::theme::Palette;
use crate::util::{
    format_bytes, format_date_ms, format_time, jarr, jbool, ji64, jstr, jstr_list, now_ms,
    truncate_chars,
};
use egui::Frame;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct HistoryState {
    pub loaded: bool,
    pub rows: Vec<Value>,
    pub decisions: Value,
    pub prefs: Value,
    pub grouping: bool,
    pub hide_low: bool,
    pub filter: String,
    pub search_query: String,
    pub scope: String,
    pub expanded: Vec<String>,
    pub group_modal: Option<String>,
    pub group_target: String,
    pub refresh_result: String,
    pub cleanup_open: bool,
    pub cleanup_mode: String,
    pub check_error: String,
    pub notice: String,
    pub remove_cloud_confirm: Option<(String, String)>,
}

impl HistoryState {
    pub fn new() -> Self {
        Self {
            loaded: false,
            rows: Vec::new(),
            decisions: json!({}),
            prefs: json!({"hideLowSeasons": false, "grouping": true}),
            grouping: true,
            hide_low: false,
            filter: "all".into(),
            search_query: String::new(),
            scope: "all".into(),
            expanded: Vec::new(),
            group_modal: None,
            group_target: String::new(),
            refresh_result: String::new(),
            cleanup_open: false,
            cleanup_mode: "completed".into(),
            check_error: String::new(),
            notice: String::new(),
            remove_cloud_confirm: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DownloadState {
    pub loaded: bool,
    pub tasks: Vec<Value>,
    pub merge_tasks: Vec<Value>,
    pub page: i64,
    pub per_page: i64,
    pub selected: Vec<String>,
    pub series_filter: String,
    pub status_filter: String,
    pub queue_status: Value,
    pub storage: Value,
    pub merge_dialog: bool,
    pub merge_series: String,
    pub merge_quality: String,
    pub merge_delete_sources: bool,
    pub merge_danmaku: bool,
    pub merge_preview: Option<Value>,
    pub merge_preview_for: String,
    pub scan_result: String,
    pub notice: String,
    pub error: String,
    pub nas_open: bool,
    pub nas_series: String,
    pub nas_quality: String,
    pub nas_folder: bool,
    pub nas_result: Option<Value>,
    pub nas_error: String,
    pub delete_selected_open: bool,
    pub delete_files: bool,
    pub delete_all_open: bool,
    pub clear_completed_open: bool,
    pub merge_error: String,
    pub last_unified_codec: String,
    pub last_gpu_encoder: String,
}

/// Returns whether a GPU encoder option should be shown for `platform`.
/// The currently saved encoder stays visible even when it is not native to the
/// running platform (mirrors DM_GPU_CHOICES / downloadGpuOptionsForPlatform).
pub(crate) fn gpu_encoder_visible(id: &str, platform: &str, current: &str) -> bool {
    if id == current || id == "auto" {
        return true;
    }
    match id {
        "nvenc" | "qsv" => matches!(platform, "win32" | "linux"),
        "amf" | "mf" => platform == "win32",
        "videotoolbox" => platform == "darwin",
        "vaapi" => platform == "linux",
        _ => false,
    }
}

pub(crate) fn normalize_download_encoder(value: &str) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "nvenc" | "amf" | "qsv" | "mf" | "videotoolbox" | "vaapi" | "cpu" | "auto" => {
            value.trim().to_ascii_lowercase()
        }
        _ => "auto".to_string(),
    }
}

const DM_GPU_CHOICES: [(&str, &str); 7] = [
    ("auto", "自动显卡"),
    ("nvenc", "NVIDIA NVENC"),
    ("amf", "AMD AMF"),
    ("qsv", "Intel QSV"),
    ("mf", "MediaFoundation"),
    ("videotoolbox", "VideoToolbox"),
    ("vaapi", "VAAPI"),
];

fn dm_gpu_label(id: &str) -> &'static str {
    DM_GPU_CHOICES
        .iter()
        .find(|(value, _)| *value == id)
        .map(|(_, label)| *label)
        .unwrap_or("自动显卡")
}

fn dm_gpu_choices(platform: &str, current: &str) -> Vec<(&'static str, &'static str)> {
    DM_GPU_CHOICES
        .iter()
        .filter(|(id, _)| gpu_encoder_visible(id, platform, current))
        .copied()
        .collect()
}

impl Default for DownloadState {
    fn default() -> Self {
        Self {
            loaded: false,
            tasks: Vec::new(),
            merge_tasks: Vec::new(),
            page: 1,
            per_page: 8,
            selected: Vec::new(),
            series_filter: String::new(),
            status_filter: "all".into(),
            queue_status: json!({}),
            storage: json!({}),
            merge_dialog: false,
            merge_series: String::new(),
            merge_quality: "auto".into(),
            merge_delete_sources: false,
            merge_danmaku: false,
            merge_preview: None,
            merge_preview_for: String::new(),
            scan_result: String::new(),
            notice: String::new(),
            error: String::new(),
            nas_open: false,
            nas_series: String::new(),
            nas_quality: "auto".into(),
            nas_folder: true,
            nas_result: None,
            nas_error: String::new(),
            delete_selected_open: false,
            delete_files: false,
            delete_all_open: false,
            clear_completed_open: false,
            merge_error: String::new(),
            last_unified_codec: "h264".into(),
            last_gpu_encoder: "auto".into(),
        }
    }
}

fn history_groups_meta(history: &HistoryState) -> (HashSet<String>, HashMap<String, Value>) {
    let watched_ids: HashSet<String> = history.rows.iter().map(|r| jstr(r, "series_id")).collect();
    let groups: Vec<Vec<Value>> = if history.grouping {
        let mut grouped =
            hg_core::history_view_model::group_history(&history.rows, &history.decisions);
        if grouped.is_empty() && !history.rows.is_empty() {
            grouped = vec![history.rows.clone()];
        }
        grouped
    } else {
        history.rows.iter().map(|r| vec![r.clone()]).collect()
    };
    let head_suggestions: HashMap<String, Value> = groups
        .iter()
        .filter_map(|group| {
            group.first().map(|head| {
                (
                    jstr(head, "series_id"),
                    hg_core::history_view_model::history_group_suggestions(group),
                )
            })
        })
        .collect();
    (watched_ids, head_suggestions)
}

fn history_is_pending(
    row: &Value,
    head_suggestions: &HashMap<String, Value>,
    watched_ids: &HashSet<String>,
) -> bool {
    if ji64(row, "unreadEpisodes", 0) > 0 {
        return true;
    }
    let sid = jstr(row, "series_id");
    head_suggestions
        .get(&sid)
        .map(|suggestions| {
            jarr(suggestions, "sequels")
                .iter()
                .any(|sequel| !watched_ids.contains(&jstr(sequel, "series_id")))
        })
        .unwrap_or(false)
}

fn history_row_matches_search(
    row: &Value,
    normalized_query: &str,
    head_suggestions: &HashMap<String, Value>,
) -> bool {
    if normalized_query.is_empty() {
        return true;
    }
    if jstr(row, "series_title")
        .to_lowercase()
        .contains(normalized_query)
    {
        return true;
    }
    let sid = jstr(row, "series_id");
    if let Some(suggestions) = head_suggestions.get(&sid) {
        if jarr(suggestions, "sequels").iter().any(|item| {
            jstr(item, "series_title")
                .to_lowercase()
                .contains(normalized_query)
        }) {
            return true;
        }
        if jarr(suggestions, "similarSeries").iter().any(|item| {
            jstr(item, "series_title")
                .to_lowercase()
                .contains(normalized_query)
        }) {
            return true;
        }
    }
    false
}

fn history_series_is_numeric(series_id: &str) -> bool {
    (6..=30).contains(&series_id.len()) && series_id.chars().all(|ch| ch.is_ascii_digit())
}

/// Fill `{0}`, `{1}` ... placeholders on a translated template string.
fn fill_placeholders(mut text: String, values: &[&str]) -> String {
    for (idx, value) in values.iter().enumerate() {
        text = text.replace(&format!("{{{idx}}}"), value);
    }
    text
}

fn history_pending_count(history: &HistoryState) -> usize {
    let (watched_ids, head_suggestions) = history_groups_meta(history);
    history
        .rows
        .iter()
        .filter(|r| {
            if history.hide_low {
                !jbool(r, "hasHigherSeason", false) || jbool(r, "isLatestSeason", false)
            } else {
                true
            }
        })
        .filter(|r| history_is_pending(r, &head_suggestions, &watched_ids))
        .count()
}

impl HgGuiApp {
    fn reload_history(&mut self) {
        self.history.rows = self.backend.history_rows();
        self.history.loaded = true;
    }

    fn persist_history_prefs(&mut self) {
        let prefs =
            json!({"grouping": self.history.grouping, "hideLowSeasons": self.history.hide_low});
        self.history.prefs = prefs.clone();
        self.backend
            .kv_set(crate::backend::HISTORY_PREFS_KEY, Some(&prefs.to_string()));
    }

    fn persist_history_decisions(&mut self) {
        let decisions = self.history.decisions.clone();
        self.backend.kv_set(
            crate::backend::HISTORY_DECISIONS_KEY,
            Some(&decisions.to_string()),
        );
    }

    pub(crate) fn history_page(
        &mut self,
        ui: &mut egui::Ui,
        _ctx: &egui::Context,
        p: &Palette,
        cmds: &mut Vec<Cmd>,
    ) {
        if !self.history.loaded {
            self.reload_history();
        }
        let mut reload = false;
        let mut refresh_scope: Option<String> = None;
        let mut check_item: Option<String> = None;
        let mut ack_item: Option<(String, Value)> = None;
        let mut remove_item: Option<(String, String)> = None;
        let mut open_group: Option<String> = None;
        let mut cleanup_now: Option<String> = None;
        let mut play: Option<(String, String, i64, bool)> = None;
        let mut open_detail: Option<(String, String)> = None;

        let pending_count = history_pending_count(&self.history);
        crate::pages::page_header(
            ui,
            p,
            "观看记录",
            "分组、更新检查、续作与相似推荐、手动归组与清理。记录由 hg-core 观看模型生成。",
        );
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (id, label) in [
                    ("all", "全部"),
                    ("updates", "有更新"),
                    ("unfinished", "未看完"),
                    ("completed", "已播完"),
                ] {
                    let selected = self.history.filter == id;
                    if chip(ui, p, label, selected).clicked() && !selected {
                        self.history.filter = id.into();
                    }
                }
                let pending_label = format!("{} {}", translate("待观看"), pending_count);
                if chip(ui, p, &pending_label, self.history.filter == "pending").clicked()
                    && self.history.filter != "pending"
                {
                    self.history.filter = "pending".into();
                }
                ui.separator();
                if chip(
                    ui,
                    p,
                    if self.history.grouping {
                        "按系列分组"
                    } else {
                        "不分组"
                    },
                    self.history.grouping,
                )
                .clicked()
                {
                    self.history.grouping = !self.history.grouping;
                    self.persist_history_prefs();
                }
                if chip(ui, p, "隐藏低季旧记录", self.history.hide_low).clicked() {
                    self.history.hide_low = !self.history.hide_low;
                    self.persist_history_prefs();
                }
                ui.separator();
                ui.label(
                    egui::RichText::new(translate("检查范围"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                egui::ComboBox::from_id_salt("history-scope")
                    .selected_text(translate(match self.history.scope.as_str() {
                        "latest" => "仅最新季",
                        "unfinished" => "仅未看完",
                        _ => "全部",
                    }))
                    .show_ui(ui, |ui| {
                        for (id, label) in [
                            ("all", "全部"),
                            ("latest", "仅最新季"),
                            ("unfinished", "仅未看完"),
                        ] {
                            if ui
                                .selectable_label(self.history.scope == id, translate(label))
                                .clicked()
                            {
                                self.history.scope = id.into();
                            }
                        }
                    });
                if crate::pages::primary_button(ui, p, "检查全部更新").clicked() {
                    refresh_scope = Some(self.history.scope.clone());
                }
                if chip(ui, p, "清理记录", false).clicked() {
                    self.history.cleanup_open = true;
                }
                if chip(ui, p, "刷新", false).clicked() {
                    reload = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                crate::pages::text_field(
                    ui,
                    &mut self.history.search_query,
                    "搜索剧名或续作…",
                    220.0,
                );
                if !self.history.search_query.trim().is_empty()
                    && chip(ui, p, "清空搜索", false).clicked()
                {
                    self.history.search_query.clear();
                }
            });
            ui.horizontal_wrapped(|ui| {
                let updates = self
                    .history
                    .rows
                    .iter()
                    .filter(|r| jbool(r, "hasUpdates", false))
                    .count();
                caption(
                    ui,
                    p,
                    format!(
                        "共 {} 部 · 有更新 {} 部 · 已选范围 {}",
                        self.history.rows.len(),
                        updates,
                        self.history.scope
                    ),
                );
                if !self.history.refresh_result.is_empty() {
                    ui.label(
                        egui::RichText::new(&self.history.refresh_result)
                            .size(11.5)
                            .color(p.success),
                    );
                }
                if !self.history.check_error.is_empty() {
                    ui.label(
                        egui::RichText::new(&self.history.check_error)
                            .size(11.5)
                            .color(p.danger),
                    );
                }
                if !self.history.notice.is_empty() {
                    ui.label(
                        egui::RichText::new(&self.history.notice)
                            .size(11.5)
                            .color(p.success),
                    );
                }
            });
        });
        ui.add_space(6.0);

        if reload {
            self.reload_history();
        }
        if let Some(scope) = refresh_scope {
            let result = self
                .backend
                .history_action("refresh", &json!({"scope": scope}));
            if result.get("success") == Some(&Value::Bool(true)) {
                let checked = ji64(&result, "checked", 0);
                let failed = ji64(&result, "failed", 0);
                self.history.refresh_result =
                    translate(&format!("已检查 {checked} 部，失败 {failed} 部"));
                self.history.check_error.clear();
            } else {
                self.history.check_error = translate(
                    result
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("检查失败"),
                );
            }
            self.reload_history();
        }
        if let Some(sid) = check_item.clone() {
            let result = self
                .backend
                .history_action("check_item", &json!({"series_id": sid}));
            if result.get("success") == Some(&Value::Bool(true)) {
                let row = result.get("row").cloned().unwrap_or(Value::Null);
                self.history.refresh_result = translate(&format!(
                    "已检查《{}》：{}",
                    jstr(&row, "series_title"),
                    translate(if jarr(&row, "sequels").is_empty() {
                        "无新增续作"
                    } else {
                        "发现续作"
                    })
                ));
                self.history.check_error = translate(&jstr(&result, "error"));
            } else {
                self.history.check_error = translate(
                    result
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("检查失败"),
                );
            }
            self.reload_history();
        }
        if let Some((sid, snapshot)) = ack_item.clone() {
            let result = self.backend.history_action(
                "acknowledge",
                &json!({"series_id": sid, "snapshot": snapshot}),
            );
            if result.get("success") == Some(&Value::Bool(true)) {
                self.history.notice = translate("已确认更新，未读计数已刷新");
            } else {
                self.history.check_error = translate(
                    result
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("确认失败"),
                );
            }
            self.reload_history();
        }
        if let Some((sid, title)) = remove_item.clone() {
            let numeric_id = history_series_is_numeric(&sid);
            let mut ask_cloud = false;
            if numeric_id && jbool(&self.backend.account_status(), "signedIn", false) {
                let cloud = self
                    .backend
                    .account_action("history", &json!({"refresh": false}));
                let in_cloud = jarr(&cloud, "results")
                    .iter()
                    .any(|row| jstr(row, "series_id") == sid);
                if in_cloud {
                    self.history.remove_cloud_confirm = Some((sid.clone(), title));
                    ask_cloud = true;
                }
            }
            if !ask_cloud {
                let result = self
                    .backend
                    .history_action("remove", &json!({"series_id": sid}));
                if result.get("success") == Some(&Value::Bool(true)) {
                    self.history.notice = translate("已移除该条观看记录");
                }
                self.reload_history();
            }
        }
        if let Some(mode) = cleanup_now.clone() {
            let result = self
                .backend
                .history_action("cleanup", &json!({"mode": mode}));
            if result.get("success") == Some(&Value::Bool(true)) {
                self.history.notice = translate(&format!(
                    "清理完成，共移除 {} 条",
                    ji64(&result, "removed", 0)
                ));
            } else {
                self.history.check_error = translate(
                    result
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("清理失败"),
                );
            }
            self.history.cleanup_open = false;
            self.reload_history();
        }

        // Filter + search + grouping
        let (watched_ids, head_suggestions) = history_groups_meta(&self.history);
        let normalized_query = self.history.search_query.trim().to_lowercase();
        let rows: Vec<Value> = self
            .history
            .rows
            .iter()
            .filter(|r| match self.history.filter.as_str() {
                "updates" => jbool(r, "hasUpdates", false),
                "completed" => jbool(r, "completed", false),
                "unfinished" => !jbool(r, "completed", false),
                "pending" => history_is_pending(r, &head_suggestions, &watched_ids),
                _ => true,
            })
            .filter(|r| {
                if self.history.hide_low {
                    !jbool(r, "hasHigherSeason", false) || jbool(r, "isLatestSeason", false)
                } else {
                    true
                }
            })
            .filter(|r| history_row_matches_search(r, &normalized_query, &head_suggestions))
            .cloned()
            .collect();
        let groups: Vec<Vec<Value>> = if self.history.grouping {
            let mut g = hg_core::history_view_model::group_history(&rows, &self.history.decisions);
            if g.is_empty() && !rows.is_empty() {
                g = vec![rows.clone()];
            }
            g
        } else {
            rows.iter().map(|r| vec![r.clone()]).collect()
        };

        if rows.is_empty() {
            card_frame(p).show(ui, |ui| {
                if !self.history.search_query.trim().is_empty() {
                    muted(ui, p, "没有找到匹配的观看记录");
                    if chip(ui, p, "清空搜索", false).clicked() {
                        self.history.search_query.clear();
                    }
                } else if self.history.filter == "pending" {
                    muted(ui, p, "暂无待观看的续作或新集");
                    if chip(ui, p, "查看全部", false).clicked() {
                        self.history.filter = "all".into();
                    }
                } else {
                    muted(ui, p, "没有符合当前筛选的观看记录。");
                }
            });
        }
        let mut rendered_groups = 0usize;
        for group in groups {
            if group.is_empty() {
                continue;
            }
            rendered_groups += 1;
            let group_title = jstr(&group[0], "series_title");
            card_frame(p).show(ui, |ui| {
                if self.history.grouping && group.len() > 1 {
                    ui.horizontal(|ui| {
                        section_title(
                            ui,
                            p,
                            &format!("系列分组 · {}", truncate_chars(&group_title, 20)),
                        );
                        badge(
                            ui,
                            p,
                            &format!("{} 条记录", group.len()),
                            p.accent_text,
                            p.accent_soft,
                        );
                    });
                }
                for (idx, row) in group.iter().enumerate() {
                    let sid = jstr(row, "series_id");
                    let title = jstr(row, "series_title");
                    let total = ji64(row, "total", 0);
                    let ep = ji64(row, "vid_index", 0);
                    let unread = ji64(row, "unreadEpisodes", 0);
                    let completed = jbool(row, "completed", false);
                    let updates = jbool(row, "hasUpdates", false);
                    let season = ji64(row, "season", 1);
                    let updated = ji64(row, "updatedAt", 0);
                    let cur_time = row
                        .get("currentTime")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let sequels = jarr(row, "sequels");
                    let similar = jarr(row, "similarSeries");
                    let last_checked = ji64(row, "lastCheckedAt", 0);
                    let check_err = jstr(row, "lastCheckError");
                    let expanded = self.history.expanded.contains(&sid);
                    Frame::new()
                        .fill(p.inset)
                        .corner_radius(egui::CornerRadius::same(9))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                if self.history.grouping && group.len() > 1 {
                                    caption(
                                        ui,
                                        p,
                                        if idx == 0 {
                                            "主记录"
                                        } else {
                                            "归属记录"
                                        },
                                    );
                                }
                                ui.label(
                                    egui::RichText::new(&title)
                                        .size(14.0)
                                        .strong()
                                        .color(p.text),
                                );
                                badge(ui, p, &format!("第 {season} 季"), p.text_secondary, p.inset);
                                if updates {
                                    let update_label = if unread > 0 {
                                        format!("未看 {unread} 集")
                                    } else {
                                        "有更新".to_string()
                                    };
                                    badge(ui, p, &update_label, p.accent_text, p.accent_soft);
                                }
                                if completed {
                                    badge(ui, p, "已播完", p.success, p.success_bg);
                                }
                                caption(
                                    ui,
                                    p,
                                    format!(
                                        "第 {ep}/{total} 集 · {} · 更新于 {}",
                                        format_time(cur_time as f32),
                                        format_date_ms(updated, true)
                                    ),
                                );
                            });
                            ui.horizontal_wrapped(|ui| {
                                let resume_ep = if ep > 0 { ep } else { 1 };
                                if crate::pages::primary_button(
                                    ui,
                                    p,
                                    &format!("继续播放 · 第{resume_ep}集"),
                                )
                                .clicked()
                                {
                                    play = Some((sid.clone(), title.clone(), resume_ep, true));
                                }
                                if chip(ui, p, "从头播放", false).clicked() {
                                    play = Some((sid.clone(), title.clone(), 1, false));
                                }
                                if chip(ui, p, "详情", false).clicked() {
                                    open_detail = Some((sid.clone(), title.clone()));
                                }
                                if chip(ui, p, "检查本剧", false).clicked() {
                                    check_item = Some(sid.clone());
                                }
                                if updates && chip(ui, p, "确认已读", false).clicked() {
                                    let sequel_ids: Vec<String> =
                                        sequels.iter().map(|s| jstr(s, "series_id")).collect();
                                    ack_item = Some((
                                        sid.clone(),
                                        json!({"total": total, "sequelIds": sequel_ids}),
                                    ));
                                }
                                if chip(
                                    ui,
                                    p,
                                    &format!("续作 {}", sequels.len()),
                                    expanded && !sequels.is_empty(),
                                )
                                .clicked()
                                {
                                    if let Some(pos) =
                                        self.history.expanded.iter().position(|x| x == &sid)
                                    {
                                        self.history.expanded.remove(pos);
                                    } else {
                                        self.history.expanded.push(sid.clone());
                                    }
                                }
                                if chip(ui, p, &format!("相似 {}", similar.len()), false).clicked()
                                {
                                    self.history.notice = if similar.is_empty() {
                                        translate("暂无相似推荐")
                                    } else {
                                        similar
                                            .iter()
                                            .map(|s| jstr(s, "series_title"))
                                            .collect::<Vec<_>>()
                                            .join("、")
                                    };
                                }
                                if chip(ui, p, "归组", false).clicked() {
                                    open_group = Some(sid.clone());
                                }
                                if self
                                    .history
                                    .decisions
                                    .get(&sid)
                                    .and_then(Value::as_str)
                                    .is_some()
                                    && chip(ui, p, "拆分", false).clicked()
                                {
                                    if let Some(obj) = self.history.decisions.as_object_mut() {
                                        obj.insert(sid.clone(), Value::Null);
                                    }
                                    self.persist_history_decisions();
                                    reload = true;
                                }
                                if danger_button(ui, p, "移除").clicked() {
                                    remove_item = Some((sid.clone(), title.clone()));
                                }
                            });
                            if let Some(obj) = self.history.decisions.as_object() {
                                if let Some(Value::String(target)) = obj.get(&sid) {
                                    caption(ui, p, format!("手动归入分组：{target}"));
                                }
                            }
                            if expanded && !sequels.is_empty() {
                                ui.separator();
                                caption(ui, p, "续作（可继续追）：");
                                for seq in sequels {
                                    ui.horizontal_wrapped(|ui| {
                                        let ssid = jstr(&seq, "series_id");
                                        let stitle = jstr(&seq, "series_title");
                                        badge(ui, p, "续作", p.success, p.success_bg);
                                        ui.label(egui::RichText::new(&stitle).strong());
                                        if chip(ui, p, "播放续作", false).clicked() {
                                            play = Some((ssid.clone(), stitle.clone(), 1, true));
                                        }
                                        if chip(ui, p, "详情", false).clicked() {
                                            open_detail = Some((ssid, stitle));
                                        }
                                    });
                                }
                            }
                            if !check_err.is_empty() {
                                caption(ui, p, format!("检查提示：{check_err}"));
                            }
                            if last_checked > 0 {
                                caption(
                                    ui,
                                    p,
                                    format!("上次检查：{}", format_date_ms(last_checked, true)),
                                );
                            }
                        });
                    ui.add_space(4.0);
                }
                if self.history.grouping && group.len() > 1 {
                    // Suggest merging/unmerging like hg-core history suggestions.
                    let mut suggestion_rows = rows.clone();
                    suggestion_rows.truncate(12);
                    let suggestions =
                        hg_core::history_view_model::history_group_suggestions(&suggestion_rows);
                    let count = jarr(&suggestions, "suggestedGroups").len();
                    if count > 0 {
                        caption(
                            ui,
                            p,
                            format!("分组建议：{} 组可合并（使用「归组」手动确认）", count),
                        );
                    }
                }
            });
            ui.add_space(6.0);
        }
        if rendered_groups == 0 && !rows.is_empty() {
            muted(ui, p, "筛选后没有记录。");
        }

        // Group modal
        if let Some(sid) = open_group.clone() {
            let mut close = false;
            let mut save_target: Option<String> = None;
            let candidates: Vec<Value> = self
                .history
                .rows
                .iter()
                .filter(|r| jstr(r, "series_id") != sid)
                .cloned()
                .collect();
            egui::Window::new(translate("手动归组"))
                .id(egui::Id::new("history-group-modal"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ui.ctx(), |ui| {
                    muted(
                        ui,
                        p,
                        "选择要把这条记录归入的主记录（同一来源的系列记录才能归并）。",
                    );
                    for cand in candidates {
                        let cid = jstr(&cand, "series_id");
                        let ctitle = jstr(&cand, "series_title");
                        let selected = self.history.group_target == cid;
                        if chip(ui, p, &truncate_chars(&ctitle, 26), selected).clicked() {
                            self.history.group_target = cid;
                        }
                    }
                    ui.horizontal(|ui| {
                        if crate::pages::primary_button(ui, p, "确认归组").clicked() {
                            if self.history.group_target.is_empty() {
                                self.history.check_error = translate("请选择目标主记录");
                            } else {
                                save_target = Some(self.history.group_target.clone());
                            }
                        }
                        if chip(ui, p, "取消", false).clicked() {
                            close = true;
                        }
                    });
                    if !self.history.check_error.is_empty() {
                        ui.label(egui::RichText::new(&self.history.check_error).color(p.danger));
                    }
                });
            if let Some(target) = save_target {
                if let Some(obj) = self.history.decisions.as_object_mut() {
                    obj.insert(sid.clone(), json!(target));
                }
                self.persist_history_decisions();
                self.history.group_modal = None;
                self.history.notice = translate("已归组");
                reload = true;
            }
            if close {
                self.history.group_modal = None;
            }
        }
        if let Some(sid) = open_group {
            self.history.group_modal = Some(sid);
            self.history.group_target.clear();
            self.history.check_error.clear();
        }

        // Cleanup modal
        if self.history.cleanup_open {
            let mut open = true;
            let mut mode_pick = self.history.cleanup_mode.clone();
            let mut do_clean: Option<String> = None;
            egui::Window::new(translate("清理观看记录"))
                .id(egui::Id::new("history-cleanup-modal"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ui.ctx(), |ui| {
                    muted(ui, p, "清理操作不可撤销，将移除对应观看记录与进度。");
                    for (id, label) in [
                        ("completed", "仅清理已播完记录"),
                        ("low", "清理有更高季的旧季记录"),
                        ("all", "清空全部观看记录"),
                    ] {
                        if chip(ui, p, label, mode_pick == id).clicked() {
                            mode_pick = id.into();
                        }
                    }
                    ui.horizontal(|ui| {
                        if danger_button(ui, p, "确认清理").clicked() {
                            do_clean = Some(mode_pick.clone());
                        }
                        if chip(ui, p, "取消", false).clicked() {
                            open = false;
                        }
                    });
                });
            self.history.cleanup_mode = mode_pick;
            if let Some(mode) = do_clean {
                cleanup_now = Some(mode);
            } else if !open {
                self.history.cleanup_open = false;
            }
        }

        if let Some(mode) = cleanup_now.clone() {
            let result = self
                .backend
                .history_action("cleanup", &json!({"mode": mode}));
            if result.get("success") == Some(&Value::Bool(true)) {
                self.history.notice = translate(&format!(
                    "清理完成，共移除 {} 条",
                    ji64(&result, "removed", 0)
                ));
            } else {
                self.history.check_error = translate(
                    result
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("清理失败"),
                );
            }
            self.history.cleanup_open = false;
            self.reload_history();
        }
        if let Some((sid, title)) = self.history.remove_cloud_confirm.clone() {
            let mut choice: Option<bool> = None;
            egui::Window::new(translate("云端观看记录确认"))
                .id(egui::Id::new("history-remove-cloud-confirm"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ui.ctx(), |ui| {
                    let prompt = fill_placeholders(
                        translate("《{0}》在红果账号云端也有观看记录，是否同时删除云端记录？（点“取消”仅移除本机记录）"),
                        &[&title],
                    );
                    muted(ui, p, prompt);
                    ui.horizontal(|ui| {
                        if danger_button(ui, p, "同时删除云端记录").clicked() {
                            choice = Some(true);
                        }
                        if chip(ui, p, "仅移除本机记录", false).clicked() {
                            choice = Some(false);
                        }
                    });
                });
            if let Some(delete_cloud) = choice {
                self.history.remove_cloud_confirm = None;
                let local = self
                    .backend
                    .history_action("remove", &json!({"series_id": sid}));
                if local.get("success") == Some(&Value::Bool(true)) {
                    if delete_cloud {
                        let cloud = self
                            .backend
                            .account_action("delete_history", &json!({"series_ids": [sid]}));
                        if cloud.get("success") == Some(&Value::Bool(true)) {
                            self.history.notice = fill_placeholders(
                                translate(
                                    "已移除《{0}》的本机与红果云端观看记录，视频文件不受影响。",
                                ),
                                &[&title],
                            );
                        } else {
                            let raw = jstr(&cloud, "error");
                            let reason = if raw.is_empty() {
                                translate("请稍后在红果账号页重试")
                            } else {
                                translate(&raw)
                            };
                            self.history.notice = fill_placeholders(
                                translate("已移除《{0}》的本机观看记录；云端记录未确认删除：{1}"),
                                &[&title, &reason],
                            );
                        }
                    } else {
                        self.history.notice = translate("已移除该条观看记录");
                    }
                }
                self.reload_history();
            }
        }
        if reload {
            self.reload_history();
        }
        if let Some((sid, title, vid_index, resume)) = play {
            cmds.push(Cmd::PlaySeries {
                series_id: sid,
                title,
                vid_index,
                resume,
            });
        }
        if let Some((sid, title)) = open_detail {
            cmds.push(Cmd::OpenSeriesDetail {
                series_id: sid,
                title,
                episode: None,
            });
        }
    }

    fn close_merge_dialog(&mut self) {
        self.downloads.merge_dialog = false;
        self.downloads.merge_danmaku = false;
        self.downloads.merge_preview = None;
        self.downloads.merge_preview_for.clear();
    }

    fn reload_downloads(&mut self) {
        self.downloads.tasks = self.backend.download_tasks();
        self.downloads.merge_tasks = self.backend.merge_tasks();
        self.downloads.queue_status = self.backend.download_action("queue_status", &json!({}));
        self.downloads.storage = self.backend.storage_usage();
        self.downloads.loaded = true;
    }

    fn download_filtered(&self) -> Vec<Value> {
        let mut list: Vec<Value> = self
            .downloads
            .tasks
            .iter()
            .filter(|t| {
                (self.downloads.series_filter.is_empty()
                    || jstr(t, "series_id") == self.downloads.series_filter)
                    && match self.downloads.status_filter.as_str() {
                        "active" => matches!(
                            jstr(t, "status").as_str(),
                            "downloading" | "queued" | "retrying"
                        ),
                        "completed" => jstr(t, "status") == "completed",
                        "failed" => matches!(jstr(t, "status").as_str(), "failed" | "stopped"),
                        "all" => true,
                        other => jstr(t, "status") == other,
                    }
            })
            .cloned()
            .collect();
        list.sort_by_key(|t| -ji64(t, "created_at", 0));
        list
    }

    pub(crate) fn downloads_page(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &Palette,
        _cmds: &mut Vec<Cmd>,
    ) {
        if !self.downloads.loaded {
            self.reload_downloads();
        }
        let codec_setting = self
            .settings_value
            .get("download_codec")
            .and_then(Value::as_str)
            .unwrap_or("h264");
        let normalized_codec = match codec_setting {
            "hevc" => "hevc",
            "auto" => "auto",
            _ => "h264",
        }
        .to_string();
        if normalized_codec != "auto" {
            self.downloads.last_unified_codec = normalized_codec.clone();
        }
        let unified_on = normalized_codec != "auto";
        let normalized_encoder = normalize_download_encoder(
            self.settings_value
                .get("download_encoder")
                .and_then(Value::as_str)
                .unwrap_or("auto"),
        );
        if normalized_encoder != "cpu" {
            self.downloads.last_gpu_encoder = normalized_encoder.clone();
        }
        let gpu_on = normalized_encoder != "cpu";
        let info_platform = jstr(&self.app_info, "platform");
        let gui_platform = if info_platform.is_empty() {
            crate::util::platform().to_string()
        } else {
            info_platform
        };
        let mut toggle_codec = false;
        let mut encoder_change: Option<String> = None;
        let mut reload = false;
        let mut action: Option<(&'static str, Value)> = None;
        let mut delete_one: Option<(String, bool)> = None;
        let mut open_nas = false;
        let mut nas_export_now = false;
        let mut open_merge = false;
        let mut merge_start_now = false;
        let mut merge_cancel: Option<String> = None;
        let mut merge_delete: Option<String> = None;

        crate::pages::page_header(
            ui,
            p,
            "下载管理",
            "分页、跨页选择、批量操作、合并任务、磁盘占用、扫描与 NAS 导出。",
        );
        let qs = self.downloads.queue_status.clone();
        let storage = self.downloads.storage.clone();
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                badge(
                    ui,
                    p,
                    &format!("下载中 {}", ji64(&qs, "active", 0)),
                    p.accent_text,
                    p.accent_soft,
                );
                badge(
                    ui,
                    p,
                    &format!("排队 {}", ji64(&qs, "queued", 0)),
                    p.text_secondary,
                    p.inset,
                );
                badge(
                    ui,
                    p,
                    &format!("已完成 {}", ji64(&qs, "completed", 0)),
                    p.success,
                    p.success_bg,
                );
                badge(
                    ui,
                    p,
                    &format!("失败/暂停 {}", ji64(&qs, "failed", 0)),
                    p.danger,
                    p.danger_bg,
                );
                caption(
                    ui,
                    p,
                    format!(
                        "并发上限 {} · 后处理 {} · 已占用 {}（{} 个文件）",
                        ji64(&qs, "maxConcurrent", 3),
                        ji64(&qs, "postProcessing", 0),
                        format_bytes(storage.get("bytes").and_then(Value::as_f64).unwrap_or(0.0)),
                        ji64(&storage, "files", 0)
                    ),
                );
            });
            let active = ji64(&qs, "active", 0) + ji64(&qs, "queued", 0);
            let fraction = if ji64(&qs, "maxConcurrent", 1) > 0 {
                (ji64(&qs, "active", 0) as f32 / ji64(&qs, "maxConcurrent", 1) as f32)
                    .clamp(0.0, 1.0)
            } else {
                0.0
            };
            progress_bar(ui, p, fraction, ui.available_width().min(560.0));
            if active > 0 {
                ctx.request_repaint_after(std::time::Duration::from_millis(600));
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if chip(ui, p, "暂停全部", false).clicked() {
                    action = Some(("pause_all", json!({})));
                }
                if chip(ui, p, "继续全部", false).clicked() {
                    action = Some(("resume_all", json!({})));
                }
                if chip(ui, p, "重试所选", false).clicked() {
                    action = Some(("retry", json!({"ids": self.downloads.selected.clone()})));
                }
                if chip(ui, p, "重试全部失败", false).clicked() {
                    action = Some(("retry_all_failed", json!({})));
                }
                if chip(ui, p, "选择全部失败", false).clicked() {
                    action = Some(("select_all_failed", json!({})));
                }
                if chip(ui, p, "停止所选", false).clicked() {
                    if let Some(id) = self.downloads.selected.first().cloned() {
                        action = Some(("stop", json!({"id": id})));
                    }
                }
                if chip(
                    ui,
                    p,
                    &format!("删除所选（{}）", self.downloads.selected.len()),
                    false,
                )
                .clicked()
                {
                    self.downloads.delete_selected_open = true;
                }
                if chip(ui, p, "清除已完成", false).clicked() {
                    self.downloads.clear_completed_open = true;
                }
                if chip(ui, p, "清除全部已下载", false).clicked() {
                    self.downloads.delete_all_open = true;
                }
                if chip(ui, p, "扫描下载目录", false).clicked() {
                    action = Some(("scan", json!({})));
                }
                if chip(ui, p, "新建合并", false).clicked() {
                    open_merge = true;
                }
                if chip(ui, p, "NAS 导出", false).clicked() {
                    open_nas = true;
                }
                let codec_resp = chip(ui, p, "编码统一", unified_on).on_hover_text(translate(
                    if unified_on {
                        "已开启下载编码统一：个别编码不一致的分集会自动补转，便于无损合并；关闭后直接下载原编码不转码"
                    } else {
                        "已关闭下载编码统一：直接下载片源原编码，不额外转码（下载更快）；如需全集无损合并可重新开启"
                    },
                ));
                if codec_resp.clicked() {
                    toggle_codec = true;
                }
                if gui_platform != "android" {
                    let gpu_resp = chip(ui, p, &translate("显卡加速"), gpu_on).on_hover_text(translate(
                        if gpu_on {
                            "已开启下载显卡加速：编码统一时优先使用 GPU 硬件编码，不可用时自动回退 CPU；点击可关闭并改用 CPU"
                        } else {
                            "已关闭下载显卡加速：编码统一时仅使用 CPU 软件编码；点击可开启显卡硬件编码加速"
                        },
                    ));
                    if gpu_resp.clicked() {
                        let next = if gpu_on {
                            "cpu".to_string()
                        } else if self.downloads.last_gpu_encoder != "cpu"
                            && !self.downloads.last_gpu_encoder.is_empty()
                        {
                            self.downloads.last_gpu_encoder.clone()
                        } else {
                            "auto".to_string()
                        };
                        encoder_change = Some(next);
                    }
                    if gpu_on {
                        let choices = dm_gpu_choices(&gui_platform, &normalized_encoder);
                        let selected_label = choices
                            .iter()
                            .find(|(id, _)| *id == normalized_encoder)
                            .map(|(_, label)| translate(label))
                            .unwrap_or_else(|| translate("自动显卡"));
                        egui::ComboBox::from_id_salt("download-gpu-encoder")
                            .selected_text(selected_label)
                            .show_ui(ui, |ui| {
                                for (id, label) in choices {
                                    if ui
                                        .selectable_label(
                                            normalized_encoder == id,
                                            translate(label),
                                        )
                                        .clicked()
                                        && normalized_encoder != id
                                    {
                                        encoder_change = Some(id.to_string());
                                    }
                                }
                            });
                    }
                }
                if chip(ui, p, "刷新", false).clicked() {
                    reload = true;
                }
                if chip(ui, p, "清空选择", false).clicked() {
                    self.downloads.selected.clear();
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(translate("按剧筛选"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                let mut titles: Vec<(String, String)> = Vec::new();
                for t in &self.downloads.tasks {
                    let sid = jstr(t, "series_id");
                    if !titles.iter().any(|(id, _)| id == &sid) {
                        titles.push((sid, jstr(t, "series_title")));
                    }
                }
                egui::ComboBox::from_id_salt("download-series-filter")
                    .selected_text(if self.downloads.series_filter.is_empty() {
                        translate("全部剧集")
                    } else {
                        titles
                            .iter()
                            .find(|(id, _)| id == &self.downloads.series_filter)
                            .map(|(_, t)| t.clone())
                            .unwrap_or_default()
                    })
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(
                                self.downloads.series_filter.is_empty(),
                                translate("全部剧集"),
                            )
                            .clicked()
                        {
                            self.downloads.series_filter.clear();
                            self.downloads.page = 1;
                        }
                        for (sid, title) in &titles {
                            if ui
                                .selectable_label(&self.downloads.series_filter == sid, title)
                                .clicked()
                            {
                                self.downloads.series_filter = sid.clone();
                                self.downloads.page = 1;
                            }
                        }
                    });
                ui.label(
                    egui::RichText::new(translate("状态"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                for (id, label) in [
                    ("all", "全部"),
                    ("active", "进行中"),
                    ("completed", "已完成"),
                    ("failed", "失败/暂停"),
                    ("queued", "排队"),
                    ("downloading", "下载中"),
                ] {
                    if chip(ui, p, label, self.downloads.status_filter == id).clicked() {
                        self.downloads.status_filter = id.into();
                        self.downloads.page = 1;
                    }
                }
                ui.label(
                    egui::RichText::new(translate("每页"))
                        .size(12.0)
                        .color(p.text_secondary),
                );
                egui::ComboBox::from_id_salt("download-per-page")
                    .selected_text(translate(&format!("{} 条", self.downloads.per_page)))
                    .show_ui(ui, |ui| {
                        for n in [8_i64, 12, 20] {
                            if ui
                                .selectable_label(
                                    self.downloads.per_page == n,
                                    translate(&format!("{n} 条")),
                                )
                                .clicked()
                            {
                                self.downloads.per_page = n;
                                self.downloads.page = 1;
                            }
                        }
                    });
            });
            if !self.downloads.notice.is_empty() {
                ui.label(
                    egui::RichText::new(&self.downloads.notice)
                        .size(11.5)
                        .color(p.success),
                );
            }
            if !self.downloads.error.is_empty() {
                ui.label(
                    egui::RichText::new(&self.downloads.error)
                        .size(11.5)
                        .color(p.danger),
                );
            }
            if !self.downloads.scan_result.is_empty() {
                caption(ui, p, &self.downloads.scan_result);
            }
        });

        if toggle_codec {
            let next = if unified_on {
                "auto"
            } else if self.downloads.last_unified_codec == "hevc" {
                "hevc"
            } else {
                "h264"
            };
            match self.backend.save_settings(&json!({"download_codec": next})) {
                Ok(saved) => {
                    let saved_codec = jstr(&saved, "download_codec");
                    let saved_codec = if saved_codec.is_empty() {
                        next.to_string()
                    } else {
                        saved_codec
                    };
                    if let Some(obj) = self.settings_value.as_object_mut() {
                        obj.insert("download_codec".into(), json!(saved_codec));
                    }
                    if let Some(obj) = self.settings.draft.as_object_mut() {
                        obj.insert("download_codec".into(), json!(saved_codec));
                    }
                    let toast_text = if next == "auto" {
                        "已关闭编码统一：直接下载片源原编码，不再转码".to_string()
                    } else if saved_codec == "hevc" {
                        "已开启编码统一（HEVC）：便于全集无损合并".to_string()
                    } else {
                        "已开启编码统一（H.264）：便于全集无损合并".to_string()
                    };
                    let translated = translate(&toast_text);
                    self.downloads.notice = translated.clone();
                    self.downloads.error.clear();
                    self.toast(translated);
                }
                Err(err) => {
                    self.downloads.error = translate(if err.is_empty() {
                        "编码统一设置保存失败"
                    } else {
                        err.as_str()
                    });
                    self.toast(translate("编码统一设置保存失败"));
                }
            }
        }

        if let Some(next) = encoder_change {
            let previous = normalized_encoder.clone();
            match self
                .backend
                .save_settings(&json!({"download_encoder": next}))
            {
                Ok(saved) => {
                    let saved_raw = jstr(&saved, "download_encoder");
                    let saved_encoder = if saved_raw.is_empty() {
                        next.clone()
                    } else {
                        normalize_download_encoder(&saved_raw)
                    };
                    if saved_encoder != "cpu" {
                        self.downloads.last_gpu_encoder = saved_encoder.clone();
                    }
                    if let Some(obj) = self.settings_value.as_object_mut() {
                        obj.insert("download_encoder".into(), json!(saved_encoder));
                    }
                    if let Some(obj) = self.settings.draft.as_object_mut() {
                        obj.insert("download_encoder".into(), json!(saved_encoder));
                    }
                    let label = translate(dm_gpu_label(&saved_encoder));
                    let toast_text = if next == "cpu" {
                        translate("已关闭显卡加速：下载编码改用 CPU 软件编码")
                    } else {
                        translate(&format!("已开启显卡加速（{label}）：不支持时自动回退 CPU"))
                    };
                    self.downloads.notice = toast_text.clone();
                    self.downloads.error.clear();
                    self.toast(toast_text);
                }
                Err(err) => {
                    if let Some(obj) = self.settings_value.as_object_mut() {
                        obj.insert("download_encoder".into(), json!(previous));
                    }
                    if let Some(obj) = self.settings.draft.as_object_mut() {
                        obj.insert("download_encoder".into(), json!(previous));
                    }
                    self.downloads.error = translate(if err.is_empty() {
                        "编码器设置保存失败"
                    } else {
                        err.as_str()
                    });
                    self.toast(translate("编码器设置保存失败"));
                }
            }
        }

        // Execute toolbar actions.
        if let Some((op, mut args)) = action.take() {
            match op {
                "retry_all_failed" => {
                    let sel = self
                        .backend
                        .download_action("select_all_failed", &json!({}));
                    let ids = jstr_list(&sel, "ids");
                    let res = self.backend.download_action("retry", &json!({"ids": ids}));
                    self.downloads.notice = translate(&format!(
                        "已重试 {} 个失败/暂停任务",
                        ji64(&res, "count", 0)
                    ));
                    self.downloads.error.clear();
                }
                "select_all_failed" => {
                    let sel = self
                        .backend
                        .download_action("select_all_failed", &json!({}));
                    self.downloads.selected = jstr_list(&sel, "ids");
                    self.downloads.notice = translate(&format!(
                        "已跨页选择 {} 个失败/暂停任务",
                        self.downloads.selected.len()
                    ));
                }
                "scan" => {
                    let res = self.backend.download_action("scan", &json!({}));
                    self.downloads.scan_result = translate(&format!(
                        "扫描目录 {} 个，新增 {}，更新 {}",
                        ji64(&res, "scanned", 0),
                        ji64(&res, "added", 0),
                        ji64(&res, "updated", 0)
                    ));
                }
                "delete" => {
                    let ids = jstr_list(&args, "ids");
                    let del = jbool(&args, "deleteFiles", false);
                    if ids.is_empty() {
                        self.downloads.error = translate("请先选择要删除的任务");
                    } else {
                        let res = self.backend.download_action("delete", &args);
                        self.downloads.selected.clear();
                        self.downloads.notice = translate(&format!(
                            "已删除 {} 个任务，释放 {}",
                            ji64(&res, "count", 0),
                            format_bytes(res.get("freed").and_then(Value::as_f64).unwrap_or(0.0))
                        ));
                        self.downloads.delete_selected_open = false;
                        reload = true;
                    }
                    let _ = del;
                }
                _ => {
                    let res = self.backend.download_action(op, &args);
                    if res.get("success") == Some(&Value::Bool(true)) {
                        let count = ji64(&res, "count", 0);
                        self.downloads.notice = translate(&match op {
                            "pause_all" => format!("已暂停 {count} 个任务"),
                            "resume_all" => format!("已继续 {count} 个任务"),
                            "retry" => format!("已重试 {count} 个任务"),
                            "stop" => "已停止任务".to_string(),
                            "clear_completed" => format!("已清除 {count} 个已完成任务"),
                            "delete_all_downloaded" => {
                                format!("已清除全部已下载文件：{count} 个")
                            }
                            _ => format!("操作完成（{count}）"),
                        });
                        self.downloads.error.clear();
                    } else {
                        self.downloads.error = translate(
                            res.get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("下载操作失败"),
                        );
                    }
                    if op == "resume_all" {
                        reload = true;
                    }
                    if op == "clear_completed" {
                        self.downloads.clear_completed_open = false;
                    }
                    if op == "delete_all_downloaded" {
                        self.downloads.delete_all_open = false;
                    }
                }
            }
            reload = true;
        }
        if let Some((id, delete_files)) = delete_one.clone() {
            let res = self.backend.download_action(
                "delete",
                &json!({"ids": [id.clone()], "deleteFiles": delete_files}),
            );
            self.downloads.selected.retain(|s| s != &id);
            if res.get("success") == Some(&Value::Bool(true)) {
                self.downloads.notice = translate("已删除任务");
            }
            reload = true;
        }
        if reload {
            self.reload_downloads();
        }

        // Task list with pagination
        let filtered = self.download_filtered();
        let per_page = self.downloads.per_page.max(1) as usize;
        let total = filtered.len();
        let pages = ((total + per_page - 1) / per_page).max(1) as i64;
        if self.downloads.page > pages {
            self.downloads.page = pages;
        }
        if self.downloads.page < 1 {
            self.downloads.page = 1;
        }
        let start = ((self.downloads.page - 1) as usize * per_page).min(total);
        let end = (start + per_page).min(total);
        let page_items: Vec<Value> = filtered[start..end].to_vec();

        ui.add_space(6.0);
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                section_title(ui, p, "下载任务");
                caption(
                    ui,
                    p,
                    format!(
                        "筛选后 {} 条 · 第 {}/{} 页 · 已跨页选择 {} 条",
                        total,
                        self.downloads.page,
                        pages,
                        self.downloads.selected.len()
                    ),
                );
                let page_ids: Vec<String> = page_items.iter().map(|t| jstr(t, "id")).collect();
                let all_page_selected = !page_ids.is_empty()
                    && page_ids
                        .iter()
                        .all(|id| self.downloads.selected.contains(id));
                if chip(
                    ui,
                    p,
                    if all_page_selected {
                        "取消本页全选"
                    } else {
                        "本页全选"
                    },
                    all_page_selected,
                )
                .clicked()
                {
                    if all_page_selected {
                        for id in &page_ids {
                            self.downloads.selected.retain(|s| s != id);
                        }
                    } else {
                        for id in page_ids {
                            if !self.downloads.selected.contains(&id) {
                                self.downloads.selected.push(id);
                            }
                        }
                    }
                }
                if chip(ui, p, "‹ 上一页", false).clicked() && self.downloads.page > 1 {
                    self.downloads.page -= 1;
                }
                if chip(ui, p, "下一页 ›", false).clicked() && self.downloads.page < pages {
                    self.downloads.page += 1;
                }
            });
            if page_items.is_empty() {
                muted(ui, p, "没有符合条件的下载任务。");
            }
            for task in page_items {
                let tid = jstr(&task, "id");
                let status = jstr(&task, "status");
                let title = jstr(&task, "title");
                let series = jstr(&task, "series_title");
                let quality = jstr(&task, "quality");
                let progress = task.get("progress").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let received = task
                    .get("receivedBytes")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let total_bytes = task
                    .get("totalBytes")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let error = jstr(&task, "error");
                let notice = jstr(&task, "qualityNotice");
                let nas_warn = jstr(&task, "nasWarning");
                let file = jstr(&task, "file");
                let is_selected = self.downloads.selected.contains(&tid);
                Frame::new()
                    .fill(p.inset)
                    .corner_radius(egui::CornerRadius::same(9))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let mut checked = is_selected;
                            if ui.checkbox(&mut checked, "").changed() {
                                if checked {
                                    self.downloads.selected.push(tid.clone());
                                } else {
                                    self.downloads.selected.retain(|s| s != &tid);
                                }
                            }
                            ui.label(
                                egui::RichText::new(&title)
                                    .size(13.0)
                                    .strong()
                                    .color(p.text),
                            );
                            badge(
                                ui,
                                p,
                                &download_quality_label(&quality),
                                p.text_secondary,
                                p.inset,
                            );
                            status_badge(ui, p, &status);
                            if ji64(&task, "vid_index", 0) > 0 {
                                caption(
                                    ui,
                                    p,
                                    format!("{} · 第{}集", series, ji64(&task, "vid_index", 0)),
                                );
                            }
                            caption(
                                ui,
                                p,
                                format!(
                                    "{} / {}",
                                    format_bytes(received),
                                    format_bytes(total_bytes)
                                ),
                            );
                        });
                        progress_bar(ui, p, progress / 100.0, ui.available_width().min(640.0));
                        ui.horizontal_wrapped(|ui| {
                            caption(
                                ui,
                                p,
                                format!("{:.1}% · {}", progress, truncate_chars(&file, 56)),
                            );
                            if matches!(status.as_str(), "failed" | "stopped" | "retrying") {
                                if chip(ui, p, "重试", false).clicked() {
                                    action = Some(("retry", json!({"ids": [tid.clone()]})));
                                }
                            }
                            if matches!(status.as_str(), "downloading" | "queued" | "retrying") {
                                if chip(ui, p, "停止", false).clicked() {
                                    action = Some(("stop", json!({"id": tid.clone()})));
                                }
                            }
                            if status == "completed" {
                                if chip(ui, p, "播放本地", false).clicked() {
                                    action = Some(("retry_noop", json!({})));
                                    self.downloads.notice = translate(&format!(
                                        "本地播放请到「我的剧库」选择 {}；当前任务文件：{}",
                                        series, file
                                    ));
                                }
                            }
                            if chip(ui, p, "删除任务", false).clicked() {
                                delete_one = Some((tid.clone(), self.downloads.delete_files));
                            }
                            if chip(ui, p, "删除任务和文件", false).clicked() {
                                delete_one = Some((tid.clone(), true));
                            }
                        });
                        if !error.is_empty() {
                            ui.label(
                                egui::RichText::new(translate(&format!("错误：{error}")))
                                    .size(11.5)
                                    .color(p.danger),
                            );
                        }
                        if !notice.is_empty() {
                            caption(ui, p, format!("降级提示：{notice}"));
                        }
                        if !nas_warn.is_empty() {
                            caption(ui, p, format!("NAS 提示：{nas_warn}"));
                        }
                    });
                ui.add_space(4.0);
            }
        });

        // Merge tasks
        ui.add_space(6.0);
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                section_title(
                    ui,
                    p,
                    &format!("合并任务 · {}", self.downloads.merge_tasks.len()),
                );
                if chip(ui, p, "新建合并", false).clicked() {
                    open_merge = true;
                }
                if chip(ui, p, "刷新", false).clicked() {
                    reload = true;
                }
            });
            if self.downloads.merge_tasks.is_empty() {
                muted(ui, p, "暂无合并任务。选择已下载完成的剧集后新建合并。");
            }
            for m in self.downloads.merge_tasks.clone() {
                let mid = jstr(&m, "id");
                let status = jstr(&m, "status");
                let title = jstr(&m, "seriesTitle");
                let progress = m.get("progress").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                ui.horizontal_wrapped(|ui| {
                    let mut merge_label = translate(&format!(
                        "{} · {} / {} 集",
                        title,
                        ji64(&m, "done", 0),
                        ji64(&m, "total", 0)
                    ));
                    let danmaku_merged = ji64(&m, "danmakuMergedCount", 0);
                    if danmaku_merged > 0 {
                        merge_label
                            .push_str(&translate(&format!(" · 已合并弹幕 {} 条", danmaku_merged)));
                    }
                    ui.label(egui::RichText::new(merge_label).strong());
                    status_badge(ui, p, &status);
                    caption(
                        ui,
                        p,
                        format!(
                            "阶段 {} · {:.0}% · {:.1}× · 已用 {}s",
                            jstr(&m, "stage"),
                            progress,
                            m.get("speed").and_then(Value::as_f64).unwrap_or(0.0),
                            ji64(&m, "elapsedSeconds", 0)
                        ),
                    );
                    if status == "running" && chip(ui, p, "取消", false).clicked() {
                        merge_cancel = Some(mid.clone());
                    }
                    if status != "running" && chip(ui, p, "删除记录", false).clicked() {
                        merge_delete = Some(mid.clone());
                    }
                });
                progress_bar(ui, p, progress / 100.0, ui.available_width().min(560.0));
                if !jstr(&m, "output").is_empty() {
                    caption(ui, p, format!("输出：{}", jstr(&m, "output")));
                }
                if !jstr(&m, "error").is_empty() {
                    ui.label(
                        egui::RichText::new(translate(&jstr(&m, "error")))
                            .size(11.5)
                            .color(p.danger),
                    );
                }
                ui.add_space(4.0);
            }
        });
        if merge_cancel.is_some() || merge_delete.is_some() {
            reload = true;
        }
        if let Some(id) = merge_cancel {
            let res = self.backend.merge_action("cancel", &json!({"id": id}));
            if res.get("success") == Some(&Value::Bool(true)) {
                self.downloads.notice = translate("已取消合并任务");
            } else {
                self.downloads.error = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("取消失败"),
                );
            }
        }
        if let Some(id) = merge_delete {
            self.backend.merge_action("delete", &json!({"id": id}));
            self.downloads.notice = translate("已删除合并记录");
        }
        // Merge dialog
        if open_merge {
            self.downloads.merge_dialog = true;
            self.downloads.merge_error.clear();
            if self.downloads.merge_series.is_empty() {
                if let Some(t) = self
                    .downloads
                    .tasks
                    .iter()
                    .find(|t| jstr(t, "status") == "completed")
                {
                    self.downloads.merge_series = jstr(t, "series_id");
                }
            }
        }
        if self.downloads.merge_dialog {
            if !self.downloads.merge_series.is_empty()
                && self.downloads.merge_preview_for != self.downloads.merge_series
            {
                let series_id = self.downloads.merge_series.clone();
                let res = self
                    .backend
                    .merge_action("inspect", &json!({"series_id": series_id}));
                self.downloads.merge_preview_for = series_id;
                if res.get("success") == Some(&Value::Bool(true)) {
                    self.downloads.merge_danmaku = ji64(&res, "danmakuCount", 0) > 0;
                    self.downloads.merge_preview = Some(res);
                } else {
                    self.downloads.merge_danmaku = false;
                    self.downloads.merge_preview = None;
                }
            }
            let mut open = true;
            let mut choices: Vec<(String, String, usize)> = Vec::new();
            for t in &self.downloads.tasks {
                if jstr(t, "status") == "completed" {
                    let sid = jstr(t, "series_id");
                    let title = jstr(t, "series_title");
                    if let Some(row) = choices.iter_mut().find(|(id, _, _)| id == &sid) {
                        row.2 += 1;
                    } else {
                        choices.push((sid, title, 1));
                    }
                }
            }
            let preview = self.downloads.merge_preview.clone();
            let mut coverage_warning: Option<String> = None;
            let mut coverage_hint: Option<String> = None;
            if let Some(pv) = preview.as_ref() {
                let downloaded = ji64(pv, "downloadedCount", 0);
                let expected = ji64(pv, "expectedTotal", 0);
                let progress = if expected > 0 {
                    format!("{downloaded}/{expected}")
                } else {
                    downloaded.to_string()
                };
                let missing = jarr(pv, "missingEpisodes");
                let pending = ji64(pv, "pendingCount", 0);
                if !missing.is_empty() || pending > 0 {
                    let mut banner = translate(&format!("提醒：当前仅已下载 {progress} 集"));
                    if !missing.is_empty() {
                        banner.push_str(&translate(&format!(
                            "，缺少 {}",
                            jstr(pv, "missingSummary")
                        )));
                    }
                    if pending > 0 {
                        banner.push_str(&translate(&format!("（另有 {pending} 集尚未下载完成）")));
                    }
                    banner.push_str(&translate("。如非刻意合并部分集数，请先补齐后再合并。"));
                    coverage_warning = Some(banner);
                } else if downloaded > 0 {
                    coverage_hint = Some(translate(&format!(
                        "已检查：共 {progress} 集，当前分集连续完整。"
                    )));
                }
            }
            let danmaku_info: Option<(i64, String)> = preview.as_ref().map(|pv| {
                let count = ji64(pv, "danmakuCount", 0);
                let downloaded = ji64(pv, "downloadedCount", 0);
                let suffix = if count > 0 {
                    translate(&format!(
                        "（{count}/{downloaded} 集含弹幕，无弹幕集数按时长自动隔开）"
                    ))
                } else {
                    translate("（当前分集暂无已下载弹幕）")
                };
                (count, suffix)
            });
            let danmaku_enabled = danmaku_info
                .as_ref()
                .map(|(count, _)| *count > 0)
                .unwrap_or(true);
            if !danmaku_enabled {
                self.downloads.merge_danmaku = false;
            }
            let danmaku_label = format!(
                "{}{}",
                translate("同时合并弹幕文件（.danmaku.json）"),
                danmaku_info.map(|(_, suffix)| suffix).unwrap_or_default()
            );
            egui::Window::new(translate("新建合并任务"))
                .id(egui::Id::new("downloads-merge-dialog"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    if choices.is_empty() {
                        muted(ui, p, "没有已完成的下载分集可合并。");
                    }
                    for (sid, title, count) in &choices {
                        let selected = self.downloads.merge_series == *sid;
                        if chip(ui, p, &format!("{}（{} 集）", title, count), selected).clicked()
                        {
                            self.downloads.merge_series = sid.clone();
                        }
                    }
                    if let Some(warning) = coverage_warning.as_ref() {
                        Frame::new()
                            .fill(p.warning_bg())
                            .stroke(egui::Stroke::new(1.0_f32, p.warning))
                            .corner_radius(egui::CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new(warning).size(12.0).color(p.warning));
                            });
                    } else if let Some(hint) = coverage_hint.as_ref() {
                        caption(ui, p, hint.clone());
                    }
                    ui.checkbox(
                        &mut self.downloads.merge_delete_sources,
                        translate("合并成功后删除已合并分集"),
                    );
                    ui.add_enabled(
                        danmaku_enabled,
                        egui::Checkbox::new(&mut self.downloads.merge_danmaku, danmaku_label),
                    );
                    if !self.downloads.merge_error.is_empty() {
                        ui.label(egui::RichText::new(&self.downloads.merge_error).color(p.danger));
                    }
                    ui.horizontal(|ui| {
                        if crate::pages::primary_button(ui, p, "开始合并").clicked() {
                            merge_start_now = true;
                        }
                        if chip(ui, p, "取消", false).clicked() {
                            open = false;
                        }
                    });
                });
            if merge_start_now {
                if self.downloads.merge_series.is_empty() {
                    self.downloads.merge_error = translate("请选择要合并的剧集");
                } else {
                    let title = self
                        .downloads
                        .tasks
                        .iter()
                        .find(|t| jstr(t, "series_id") == self.downloads.merge_series)
                        .map(|t| jstr(t, "series_title"))
                        .unwrap_or_default();
                    let res = self.backend.merge_action(
                        "start",
                        &json!({
                            "series_id": self.downloads.merge_series,
                            "series_title": title,
                            "options": {
                                "deleteSources": self.downloads.merge_delete_sources,
                                "mergeDanmaku": self.downloads.merge_danmaku
                            }
                        }),
                    );
                    if res.get("success") == Some(&Value::Bool(true)) {
                        self.close_merge_dialog();
                        self.downloads.notice = translate("已创建合并任务");
                        reload = true;
                    } else {
                        self.downloads.merge_error = translate(
                            res.get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("合并启动失败"),
                        );
                    }
                }
            }
            if !open {
                self.close_merge_dialog();
            }
        }

        // Confirm dialogs
        if self.downloads.clear_completed_open {
            let mut open = true;
            let mut confirm = false;
            egui::Window::new(translate("清除已完成任务"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    muted(ui, p, "将移除所有已完成任务记录（不删除已下载文件）。");
                    ui.horizontal(|ui| {
                        if crate::pages::primary_button(ui, p, "确认清除").clicked() {
                            confirm = true;
                        }
                        if chip(ui, p, "取消", false).clicked() {
                            open = false;
                        }
                    });
                });
            if confirm {
                action = Some(("clear_completed", json!({})));
            }
            if !open || confirm {
                self.downloads.clear_completed_open = false;
            }
        }
        if self.downloads.delete_all_open {
            let mut open = true;
            let mut confirm = false;
            egui::Window::new(translate("清除全部已下载内容"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    muted(ui, p, "将清除所有已完成任务及其下载条目，请确认。");
                    ui.horizontal(|ui| {
                        if danger_button(ui, p, "确认清除全部").clicked() {
                            confirm = true;
                        }
                        if chip(ui, p, "取消", false).clicked() {
                            open = false;
                        }
                    });
                });
            if confirm {
                action = Some(("delete_all_downloaded", json!({})));
            }
            if !open || confirm {
                self.downloads.delete_all_open = false;
            }
        }
        if self.downloads.delete_selected_open {
            let mut open = true;
            let mut confirm = false;
            egui::Window::new(translate("删除所选下载任务"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    muted(
                        ui,
                        p,
                        format!(
                            "将删除跨页选择的 {} 个任务。",
                            self.downloads.selected.len()
                        ),
                    );
                    ui.checkbox(
                        &mut self.downloads.delete_files,
                        translate("同时删除本地已下载文件"),
                    );
                    ui.horizontal(|ui| {
                        if danger_button(ui, p, "确认删除").clicked() {
                            confirm = true;
                        }
                        if chip(ui, p, "取消", false).clicked() {
                            open = false;
                        }
                    });
                });
            if confirm {
                action = Some((
                    "delete",
                    json!({"ids": self.downloads.selected.clone(), "deleteFiles": self.downloads.delete_files}),
                ));
            }
            if !open || confirm {
                self.downloads.delete_selected_open = false;
            }
        }

        // NAS modal
        if open_nas {
            self.downloads.nas_open = true;
            self.downloads.nas_error.clear();
            if self.downloads.nas_series.is_empty() {
                if let Some(t) = self
                    .downloads
                    .tasks
                    .iter()
                    .find(|t| jstr(t, "status") == "completed")
                {
                    self.downloads.nas_series = jstr(t, "series_id");
                }
            }
        }
        if self.downloads.nas_open {
            let mut open = true;
            let mut choices: Vec<(String, String)> = Vec::new();
            for t in &self.downloads.tasks {
                if jstr(t, "status") == "completed" {
                    let sid = jstr(t, "series_id");
                    let title = jstr(t, "series_title");
                    if !choices.iter().any(|(id, _)| id == &sid) {
                        choices.push((sid, title));
                    }
                }
            }
            egui::Window::new(translate("NAS 导出"))
                .id(egui::Id::new("downloads-nas-dialog"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    muted(
                        ui,
                        p,
                        "选择已下载完成的剧集导出到 NAS 共享目录；缺失分集将自动加入下载队列并复制到目标目录。",
                    );
                    for (sid, title) in &choices {
                        if chip(ui, p, title, self.downloads.nas_series == *sid).clicked() {
                            self.downloads.nas_series = sid.clone();
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(translate("清晰度"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        egui::ComboBox::from_id_salt("downloads-nas-quality")
                            .selected_text(translate(&download_quality_label(
                                &self.downloads.nas_quality,
                            )))
                            .show_ui(ui, |ui| {
                                for q in DOWNLOAD_QUALITY_OPTIONS {
                                    if ui
                                        .selectable_label(
                                            self.downloads.nas_quality == q,
                                            translate(&download_quality_label(q)),
                                        )
                                        .clicked()
                                    {
                                        self.downloads.nas_quality = q.to_string();
                                    }
                                }
                            });
                        ui.checkbox(&mut self.downloads.nas_folder, translate("按剧名建立目录"));
                    });
                    if let Some(result) = &self.downloads.nas_result {
                        muted(
                            ui,
                            p,
                            format!(
                                "已处理 {} 个，复制 {} 个，目录 {}",
                                ji64(result, "count", 0),
                                ji64(result, "copied", 0),
                                jstr(result, "directory")
                            ),
                        );
                        for w in jstr_list(result, "warnings") {
                            caption(ui, p, format!("提示：{w}"));
                        }
                    }
                    if !self.downloads.nas_error.is_empty() {
                        ui.label(egui::RichText::new(&self.downloads.nas_error).color(p.danger));
                    }
                    ui.horizontal(|ui| {
                        if crate::pages::primary_button(ui, p, "导出到 NAS").clicked() {
                            nas_export_now = true;
                        }
                        if chip(ui, p, "关闭", false).clicked() {
                            open = false;
                        }
                    });
                });
            if let Some((_sid, _title)) = choices.first() {
                if self.downloads.nas_series.is_empty() {
                    self.downloads.nas_series = _sid.clone();
                }
            }
            if nas_export_now {
                match self.backend.nas_export(
                    &self.downloads.nas_series,
                    &self.downloads.nas_quality,
                    self.downloads.nas_folder,
                ) {
                    Ok(result) => {
                        self.downloads.nas_result = Some(result);
                        self.downloads.nas_error.clear();
                    }
                    Err(err) => {
                        self.downloads.nas_result = None;
                        self.downloads.nas_error = translate(&err);
                    }
                }
            }
            if !open {
                self.downloads.nas_open = false;
            }
        }
        // Apply actions raised by confirmation modal dialogs above.
        if let Some((op, args)) = action.take() {
            let res = self.backend.download_action(op, &args);
            if res.get("success") == Some(&Value::Bool(true)) {
                let count = ji64(&res, "count", 0);
                self.downloads.notice = translate(&match op {
                    "delete" => format!(
                        "已删除 {count} 个任务，释放 {}",
                        format_bytes(res.get("freed").and_then(Value::as_f64).unwrap_or(0.0))
                    ),
                    "clear_completed" => format!("已清除 {count} 个已完成任务"),
                    "delete_all_downloaded" => {
                        format!("已清除全部已下载文件：{count} 个")
                    }
                    _ => format!("操作完成（{count}）"),
                });
                self.downloads.selected.clear();
                self.downloads.error.clear();
            } else {
                self.downloads.error = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("下载操作失败"),
                );
            }
            reload = true;
        }
        if reload {
            self.reload_downloads();
        }
        if self
            .downloads
            .merge_tasks
            .iter()
            .any(|m| jstr(m, "status") == "running")
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        let _ = now_ms;
    }
}
