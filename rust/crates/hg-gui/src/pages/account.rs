//! AccountManagement, CommunityPanel and OfficialFavorites pages (tabs inside
//! the red-fruit account page plus dialogs).

use crate::app::{Cmd, HgGuiApp};
use crate::pages::translate;
use crate::pages::{
    badge, caption, card_frame, chip, danger_button, muted, page_header, poster_card,
    primary_button, section_title, text_field,
};
use crate::theme::Palette;
use crate::util::{format_date_ms, jarr, jbool, ji64, jstr, jstr_list, now_ms, truncate_chars};
use egui::Frame;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::{Duration, Instant};

fn decode_qr_image(src: &str) -> Option<crate::media::Frame> {
    use base64::Engine;
    let encoded = if let Some((_, rest)) = src.split_once(",") {
        rest
    } else {
        src
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()?;
    let image = image::load_from_memory(&bytes).ok()?;
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some(crate::media::Frame {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

#[derive(Clone)]
pub struct AccountState {
    pub loaded: bool,
    pub status: Value,
    pub tab: String,
    pub login_method: String,
    pub qr: Value,
    pub qr_texture: Option<egui::TextureHandle>,
    pub qr_image_src: String,
    pub qr_message: String,
    pub regions: Vec<Value>,
    pub region: String,
    pub phone: String,
    pub sms_code: String,
    pub sms_sent: bool,
    pub sms_message: String,
    pub mfa: Option<Value>,
    pub web_cookie: String,
    pub web_login_active: bool,
    pub web_login_poll_at: Option<Instant>,
    pub qr_poll_at: Option<Instant>,
    pub manual_cookie_open: bool,
    pub login_error: String,
    pub login_notice: String,
    pub history_rows: Vec<Value>,
    pub history_query: String,
    pub history_loaded: bool,
    // Official favorites
    pub favorites: Vec<Value>,
    pub folders: Vec<Value>,
    pub favorites_loaded: bool,
    pub fav_folder: String,
    pub fav_query: String,
    pub fav_sort: String,
    pub fav_group: bool,
    pub folder_manage_open: bool,
    pub new_folder_name: String,
    pub rename_folder_id: String,
    pub rename_folder_name: String,
    pub fav_error: String,
    pub fav_notice: String,
    pub move_target: String,
    // Likes
    pub likes: Vec<Value>,
    pub likes_loaded: bool,
    // Reservations
    pub reservations: Vec<Value>,
    pub reservations_loaded: bool,
    pub reservations_online: bool,
    // Messages
    pub messages: Vec<Value>,
    pub messages_loaded: bool,
    pub message_group: i64,
    pub unread: Value,
    // Progress sync
    pub upload_notice: String,
    // Cloud watch history management
    pub managing_history: bool,
    pub selected_history_ids: Vec<String>,
    pub deleting_history: bool,
    pub history_delete_confirm: Option<(Vec<String>, String)>,
    pub history_notice: String,
    pub history_error: String,
    pub action_busy: bool,
    // Community
    pub community_loaded: bool,
    pub community_series_id: String,
    pub community_query: String,
    pub community_episode_id: String,
    pub community_details: Option<Value>,
    pub community_comment: String,
    pub community_reply_to: String,
    pub community_notice: String,
    pub community_error: String,
    pub local_library: Value,
    pub episode_heart_ep: String,
    // Creator modal
    pub creator_open: bool,
    pub creator_id: String,
    pub creator_profile: Option<Value>,
    pub creator_works: Vec<Value>,
    pub creator_notice: String,
}

impl AccountState {
    pub fn new() -> Self {
        Self {
            loaded: false,
            status: json!({}),
            tab: "history".into(),
            login_method: "qr".into(),
            qr: Value::Null,
            qr_texture: None,
            qr_image_src: String::new(),
            qr_message: String::new(),
            regions: Vec::new(),
            region: "86".into(),
            phone: String::new(),
            sms_code: String::new(),
            sms_sent: false,
            sms_message: String::new(),
            mfa: None,
            web_cookie: String::new(),
            web_login_active: false,
            web_login_poll_at: None,
            qr_poll_at: None,
            manual_cookie_open: false,
            login_error: String::new(),
            login_notice: String::new(),
            history_rows: Vec::new(),
            history_query: String::new(),
            history_loaded: false,
            favorites: Vec::new(),
            folders: Vec::new(),
            favorites_loaded: false,
            fav_folder: String::new(),
            fav_query: String::new(),
            fav_sort: "collected".into(),
            fav_group: false,
            folder_manage_open: false,
            new_folder_name: String::new(),
            rename_folder_id: String::new(),
            rename_folder_name: String::new(),
            fav_error: String::new(),
            fav_notice: String::new(),
            move_target: String::new(),
            likes: Vec::new(),
            likes_loaded: false,
            reservations: Vec::new(),
            reservations_loaded: false,
            reservations_online: false,
            messages: Vec::new(),
            messages_loaded: false,
            message_group: 10,
            unread: json!({}),
            upload_notice: String::new(),
            managing_history: false,
            selected_history_ids: Vec::new(),
            deleting_history: false,
            history_delete_confirm: None,
            history_notice: String::new(),
            history_error: String::new(),
            action_busy: false,
            community_loaded: false,
            community_series_id: "7400000000000000001".into(),
            community_query: String::new(),
            community_episode_id: String::new(),
            community_details: None,
            community_comment: String::new(),
            community_reply_to: String::new(),
            community_notice: String::new(),
            community_error: String::new(),
            local_library: json!({}),
            episode_heart_ep: String::new(),
            creator_open: false,
            creator_id: String::new(),
            creator_profile: None,
            creator_works: Vec::new(),
            creator_notice: String::new(),
        }
    }
}

impl HgGuiApp {
    fn refresh_account_status(&mut self) {
        self.account.status = self.backend.account_status();
        self.account.loaded = true;
        if !jbool(&self.account.status, "signedIn", false) {
            self.clear_signed_out_account_state();
        }
    }

    fn clear_signed_out_account_state(&mut self) {
        self.account.managing_history = false;
        self.account.selected_history_ids.clear();
        self.account.deleting_history = false;
        self.account.history_delete_confirm = None;
        self.account.history_notice.clear();
        self.account.history_error.clear();
        self.account.action_busy = false;
        self.account.history_rows.clear();
        self.account.history_query.clear();
        self.account.history_loaded = false;
        self.account.likes.clear();
        self.account.likes_loaded = false;
        self.account.reservations.clear();
        self.account.reservations_loaded = false;
        self.account.messages.clear();
        self.account.messages_loaded = false;
        self.account.unread = json!({});
        self.account.upload_notice.clear();
    }

    fn sync_account_from_history_response(&mut self, res: &Value) {
        if jbool(res, "signedIn", false) {
            if let Some(account) = res.get("account").filter(|value| value.is_object()) {
                if let Some(status) = self.account.status.as_object_mut() {
                    status.insert("account".into(), account.clone());
                    status.insert("signedIn".into(), json!(true));
                }
            }
        }
    }

    fn load_account_tab(&mut self, tab: &str) {
        match tab {
            "history" if !self.account.history_loaded => {
                let res = self.backend.account_action("history", &json!({}));
                self.sync_account_from_history_response(&res);
                self.account.history_rows = jarr(&res, "results");
                self.account.history_loaded = true;
            }
            "favorites" if !self.account.favorites_loaded => {
                let res = self.backend.account_action("favorites", &json!({}));
                self.account.favorites = jarr(&res, "results");
                self.account.folders = jarr(&res, "folders");
                self.account.favorites_loaded = true;
                if self.account.move_target.is_empty() {
                    self.account.move_target = self
                        .account
                        .folders
                        .first()
                        .map(|f| jstr(f, "folder_id"))
                        .unwrap_or_default();
                }
            }
            "likes" if !self.account.likes_loaded => {
                let res = self.backend.account_action("likes", &json!({}));
                self.account.likes = jarr(&res, "items");
                self.account.likes_loaded = true;
            }
            "reservations" if !self.account.reservations_loaded => {
                let online = self.account.reservations_online;
                let res = self
                    .backend
                    .account_action("reservations", &json!({"online": online}));
                self.account.reservations = jarr(&res, "items");
                self.account.reservations_loaded = true;
            }
            "messages" if !self.account.messages_loaded => {
                let group = self.account.message_group;
                let res = self
                    .backend
                    .account_action("messages", &json!({"group": group}));
                self.account.messages = jarr(&res, "items");
                self.account.unread = res.get("unread").cloned().unwrap_or(json!({}));
                self.account.messages_loaded = true;
            }
            "community" if !self.account.community_loaded => {
                self.load_community();
            }
            _ => {}
        }
    }

    fn load_community(&mut self) {
        let sid = if self.account.community_query.trim().is_empty() {
            self.account.community_series_id.clone()
        } else {
            self.account.community_query.trim().to_string()
        };
        let ep = if self.account.community_episode_id.trim().is_empty() {
            None
        } else {
            Some(self.account.community_episode_id.trim().to_string())
        };
        match self.backend.public_details(&sid, ep.as_deref()) {
            Ok(details) => {
                self.account.community_series_id = jstr(&details, "series_id");
                self.account.community_details = Some(details);
                self.account.local_library = self.backend.local_library();
                self.account.community_error.clear();
                self.account.community_loaded = true;
            }
            Err(err) => {
                self.account.community_error = err;
            }
        }
    }

    fn apply_qr_poll_result(&mut self, res: &Value) -> bool {
        if res.get("success") == Some(&Value::Bool(false)) {
            self.account.login_error = translate(
                res.get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("二维码已失效"),
            );
            self.account.qr = Value::Null;
            self.account.qr_texture = None;
            self.account.qr_image_src.clear();
            self.account.qr_message.clear();
            self.account.qr_poll_at = None;
            false
        } else if matches!(jstr(res, "status").as_str(), "signed-in" | "confirmed")
            || jbool(res, "signedIn", false)
        {
            self.account.qr = Value::Null;
            self.account.qr_texture = None;
            self.account.qr_image_src.clear();
            self.account.qr_message.clear();
            self.account.qr_poll_at = None;
            self.account.login_notice = translate("扫码登录成功");
            self.account.login_error.clear();
            self.reload_account_data();
            true
        } else {
            self.account.qr_message = translate(&jstr(res, "message"));
            self.account.qr_poll_at = Some(Instant::now() + Duration::from_millis(1500));
            self.account.login_error.clear();
            false
        }
    }

    fn reload_account_data(&mut self) {
        self.account.favorites_loaded = false;
        self.account.likes_loaded = false;
        self.account.reservations_loaded = false;
        self.account.messages_loaded = false;
        self.account.history_loaded = false;
        self.account.community_loaded = false;
    }

    pub(crate) fn account_page(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &Palette,
        cmds: &mut Vec<Cmd>,
    ) {
        if !self.account.loaded {
            self.refresh_account_status();
        }
        let signed_in = jbool(&self.account.status, "signedIn", false);
        let mut status_refresh = false;
        let mut logout_now = false;
        let mut login_action: Option<(&'static str, Value)> = None;
        let mut reload_tab: Option<String> = None;
        let mut reload_history_now = false;
        let mut reload_fav_now = false;
        let mut reload_likes_now = false;
        let mut reload_res_now = false;
        let mut reload_msg_now = false;
        let mut tab_switch: Option<String> = None;
        let mut play: Option<(String, String)> = None;
        let mut open_detail: Option<(String, String)> = None;
        let mut fav_action: Option<(&'static str, Value)> = None;
        let mut fav_set: Option<(String, bool)> = None;
        let mut fav_move: Option<String> = None;
        let mut reservation_toggle: Option<bool> = None;
        let mut reservation_delete: Option<String> = None;
        let mut msg_action: Option<(&'static str, Value)> = None;
        let mut community_action: Option<(&'static str, Value)> = None;
        let mut open_creator: Option<String> = None;
        let mut copy_link = false;
        let mut toggle_local_favorite = false;
        let mut toggle_episode_heart = false;

        crate::pages::page_header(
            ui,
            p,
            "红果账号",
            "登录、观看记录、官方收藏夹、点赞、预约、消息与社区/创作者互动。",
        );

        // Login / profile card
        card_frame(p).show(ui, |ui| {
            if signed_in {
                let account = self.account.status.get("account").cloned().unwrap_or(Value::Null);
                let progress = self.account.status.get("progress").cloned().unwrap_or(json!({}));
                ui.horizontal_wrapped(|ui| {
                    badge(ui, p, "已登录", p.success, p.success_bg);
                    let nickname = jstr(&account, "nickname");
                    let nickname = if nickname.is_empty() {
                        jstr(&account, "name")
                    } else {
                        nickname
                    };
                    let avatar = jstr(&account, "avatar");
                    let nickname_response = ui.label(
                        egui::RichText::new(nickname)
                            .size(17.0)
                            .strong()
                            .color(p.text),
                    );
                    if !avatar.is_empty() {
                        nickname_response.on_hover_text(format!(
                            "{} · {}",
                            translate("已登录红果账号"),
                            avatar
                        ));
                        badge(ui, p, "已登录红果账号", p.accent_text, p.accent_soft);
                    }
                    caption(ui, p, format!("ID {} · {}", jstr(&account, "id"), jstr(&account, "unique_id")));
                    if chip(ui, p, "退出登录", false).clicked() { logout_now = true; }
                });
                muted(ui, p, jstr(&account, "description"));
                ui.horizontal_wrapped(|ui| {
                    let sync_enabled = !jstr(&progress, "syncId").is_empty();
                    if chip(ui, p, if sync_enabled { "进度同步 已开启" } else { "进度同步 已关闭" }, sync_enabled).clicked() {
                        login_action = Some(("progress_sync", json!({"enabled": !sync_enabled})));
                    }
                    if chip(ui, p, "上传本机观看记录", false).clicked() {
                        login_action = Some(("upload_local_history", json!({})));
                    }
                    caption(ui, p, format!("待同步 {} · 上传中 {}", ji64(&progress, "pending", 0), if jbool(&progress, "uploading", false) { "是" } else { "否" }));
                    if !self.account.upload_notice.is_empty() {
                        ui.label(egui::RichText::new(&self.account.upload_notice).size(11.5).color(p.success));
                    }
                });
            } else {
                section_title(ui, p, "登录红果账号");
                ui.horizontal_wrapped(|ui| {
                    for (id, label) in [("qr", "扫码登录"), ("sms", "手机号短信"), ("web", "官网窗口登录")] {
                        if chip(ui, p, label, self.account.login_method == id).clicked() && self.account.login_method != id {
                            self.account.login_method = id.into();
                            self.account.login_error.clear();
                            self.account.login_notice.clear();
                        }
                    }
                });
                match self.account.login_method.as_str() {
                    "sms" => {
                        if self.account.regions.is_empty() {
                            let res = self.backend.account_action("login_regions", &json!({}));
                            self.account.regions = jarr(&res, "regions");
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(translate("区号")).size(12.0).color(p.text_secondary));
                            egui::ComboBox::from_id_salt("account-region")
                                .selected_text(format!("+{}", self.account.region))
                                .show_ui(ui, |ui| {
                                    for r in self.account.regions.clone() {
                                        let code = jstr(&r, "code");
                                        let label = format!("+{} {}", code, jstr(&r, "name"));
                                        if ui.selectable_label(self.account.region == code, label).clicked() {
                                            self.account.region = code;
                                        }
                                    }
                                });
                            text_field(ui, &mut self.account.phone, "手机号", 160.0);
                            if chip(ui, p, if self.account.sms_sent { "重新发送验证码" } else { "发送验证码" }, false).clicked() {
                                login_action = Some(("sms_send", json!({"region": self.account.region, "phone": self.account.phone})));
                            }
                            text_field(ui, &mut self.account.sms_code, "短信验证码", 120.0);
                            if primary_button(ui, p, "登录").clicked() {
                                login_action = Some(("sms_login", json!({"region": self.account.region, "phone": self.account.phone, "code": self.account.sms_code})));
                            }
                        });
                        if !self.account.sms_message.is_empty() {
                            muted(ui, p, &self.account.sms_message);
                        }
                        if let Some(mfa) = self.account.mfa.clone() {
                            ui.separator();
                            badge(ui, p, "上行短信 MFA", p.accent_text, p.accent_soft);
                            muted(ui, p, format!("目标号码：{}", jstr(&mfa, "destination")));
                            muted(ui, p, jstr(&mfa, "content"));
                            ui.horizontal(|ui| {
                                if primary_button(ui, p, "我已发送上行短信").clicked() {
                                    login_action = Some(("sms_mfa", json!({})));
                                }
                                if chip(ui, p, "取消登录", false).clicked() {
                                    login_action = Some(("sms_cancel", json!({})));
                                }
                            });
                        }
                    }
                    "web" => {
                        muted(
                            ui,
                            p,
                            "一键打开红果官网独立登录窗口，完成登录后自动捕获 Cookie 并同步账号。",
                        );
                        ui.horizontal_wrapped(|ui| {
                            if primary_button(ui, p, "打开红果官网登录窗口").clicked() {
                                login_action = Some(("open_web_login", json!({})));
                            }
                            if chip(ui, p, "取消登录", false).clicked() {
                                login_action = Some(("cancel_web_login", json!({})));
                            }
                        });
                        if self.account.web_login_active {
                            caption(
                                ui,
                                p,
                                "正在等待官网登录完成…请在独立窗口完成登录，成功后会自动同步账号。",
                            );
                        }
                        let manual_resp = ui.collapsing(
                            translate("高级：手动导入登录态（无浏览器环境备用）"),
                            |ui| {
                                muted(
                                    ui,
                                    p,
                                    "粘贴红果网页登录 Cookie / 登录态，验证成功后保存本机加密会话。",
                                );
                                ui.add(
                                    egui::TextEdit::multiline(&mut self.account.web_cookie)
                                        .hint_text(translate("cookie 或登录态字符串"))
                                        .desired_width(420.0)
                                        .desired_rows(2),
                                );
                                ui.horizontal(|ui| {
                                    if primary_button(ui, p, "使用登录态登录").clicked() {
                                        login_action = Some((
                                            "complete_web_login",
                                            json!({"cookie": self.account.web_cookie}),
                                        ));
                                    }
                                    if chip(ui, p, "打开官网登录页", false).clicked() {
                                        self.backend.desktop_action(
                                            "open_external",
                                            &json!({"url": "https://hongguoduanju.com/"}),
                                        );
                                    }
                                });
                            },
                        );
                        self.account.manual_cookie_open = manual_resp.fully_open();
                    }
                    _ => {
                        let qr = self.account.qr.clone();
                        if qr.is_null() {
                            muted(ui, p, "点击获取二维码，然后使用红果 App 扫描确认。");
                            if primary_button(ui, p, "获取登录二维码").clicked() {
                                login_action = Some(("qr_start", json!({})));
                            }
                        } else {
                            ui.horizontal_wrapped(|ui| {
                                let image_src = jstr(&qr, "image");
                                if self.account.qr_texture.is_none() && !image_src.is_empty() {
                                    if let Some(frame) = decode_qr_image(&image_src) {
                                        let tex = ctx.load_texture(
                                            "hg-account-qr",
                                            frame.color_image(),
                                            egui::TextureOptions::NEAREST,
                                        );
                                        self.account.qr_texture = Some(tex);
                                        self.account.qr_image_src = image_src.clone();
                                    }
                                }
                                if let Some(tex) = self.account.qr_texture.as_ref() {
                                    let (rect, _) = ui.allocate_exact_size(egui::vec2(148.0, 148.0), egui::Sense::hover());
                                    ui.painter().rect_filled(rect, egui::CornerRadius::same(8), egui::Color32::WHITE);
                                    let inner = rect.shrink(8.0);
                                    ui.painter().image(
                                        tex.id(),
                                        inner,
                                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
                                        egui::Color32::WHITE,
                                    );
                                } else {
                                    let (rect, _) = ui.allocate_exact_size(egui::vec2(148.0, 148.0), egui::Sense::hover());
                                    ui.painter().rect_filled(rect, egui::CornerRadius::same(8), egui::Color32::from_rgb(245, 243, 240));
                                    ui.painter().text(
                                        rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        translate(if image_src.is_empty() {
                                            "二维码加载中"
                                        } else {
                                            "二维码图片无法解析"
                                        }),
                                        egui::FontId::proportional(12.0),
                                        egui::Color32::from_rgb(80, 76, 72),
                                    );
                                }
                                ui.vertical(|ui| {
                                    muted(ui, p, format!("登录 ID：{} · 有效期 {} 秒", jstr(&qr, "loginId"), ji64(&qr, "expiresIn", 180)));
                                    if !self.account.qr_message.is_empty() {
                                        ui.label(egui::RichText::new(&self.account.qr_message).color(p.text));
                                    }
                                    ui.horizontal(|ui| {
                                        if primary_button(ui, p, "检查扫码状态").clicked() {
                                            login_action = Some(("qr_poll", json!({"loginId": jstr(&qr, "loginId")})));
                                        }
                                        if chip(ui, p, "取消二维码", false).clicked() {
                                            login_action = Some(("qr_cancel", json!({})));
                                        }
                                    });
                                });
                            });
                        }
                    }
                }
                if !self.account.login_error.is_empty() {
                    ui.label(egui::RichText::new(&self.account.login_error).size(12.0).color(p.danger));
                }
                if !self.account.login_notice.is_empty() {
                    ui.label(egui::RichText::new(&self.account.login_notice).size(12.0).color(p.success));
                }
            }
        });

        if logout_now {
            let res = self.backend.account_action("logout", &json!({}));
            self.account.status = res;
            self.account.login_error.clear();
            self.account.login_notice = translate("已退出登录");
            self.account.web_login_active = false;
            self.account.web_login_poll_at = None;
            self.account.qr_poll_at = None;
            self.clear_signed_out_account_state();
            self.reload_account_data();
            self.toast("已退出登录");
        }
        if let Some((op, args)) = login_action {
            let res = self.backend.account_action(op, &args);
            match op {
                "qr_start" => {
                    if res.get("success") == Some(&Value::Bool(true)) {
                        self.account.qr = res.clone();
                        self.account.qr_texture = None;
                        self.account.qr_image_src.clear();
                        self.account.qr_message = translate("等待扫码确认…");
                        self.account.qr_poll_at =
                            Some(Instant::now() + Duration::from_millis(1500));
                        self.account.login_error.clear();
                    } else {
                        self.account.login_error = translate(
                            res.get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("获取二维码失败"),
                        );
                    }
                }
                "qr_poll" => {
                    if self.apply_qr_poll_result(&res) {
                        status_refresh = true;
                    }
                }
                "qr_cancel" => {
                    self.account.qr = Value::Null;
                    self.account.qr_texture = None;
                    self.account.qr_image_src.clear();
                    self.account.qr_message.clear();
                    self.account.qr_poll_at = None;
                }
                "sms_send" => {
                    if res.get("success") == Some(&Value::Bool(true)) {
                        self.account.sms_sent = true;
                        self.account.sms_message = translate(&jstr(&res, "message"));
                        self.account.login_error.clear();
                    } else {
                        self.account.login_error = translate(
                            res.get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("发送失败"),
                        );
                    }
                }
                "sms_login" => {
                    if res.get("success") == Some(&Value::Bool(false)) {
                        self.account.login_error = translate(
                            res.get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("登录失败"),
                        );
                    } else if jbool(&res, "needsMfa", false) {
                        self.account.mfa = res.get("mfa").cloned();
                        self.account.login_error.clear();
                    } else {
                        self.account.mfa = None;
                        self.account.login_notice = translate("短信登录成功");
                        status_refresh = true;
                        self.reload_account_data();
                    }
                }
                "sms_mfa" => {
                    if res.get("success") == Some(&Value::Bool(true)) {
                        self.account.mfa = None;
                        self.account.login_notice = translate("MFA 登录成功");
                        status_refresh = true;
                        self.reload_account_data();
                    } else {
                        self.account.login_error = translate(
                            res.get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("验证失败"),
                        );
                    }
                }
                "sms_cancel" => {
                    self.account.mfa = None;
                    self.account.sms_message.clear();
                }
                "complete_web_login" => {
                    if res.get("success") == Some(&Value::Bool(true)) {
                        self.account.login_notice = translate("网页登录态登录成功");
                        status_refresh = true;
                        self.reload_account_data();
                    } else {
                        self.account.login_error = translate(
                            res.get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("登录态无效"),
                        );
                    }
                }
                "open_web_login" => {
                    if res.get("success") == Some(&Value::Bool(true))
                        || res.get("opened") == Some(&Value::Bool(true))
                    {
                        self.account.web_login_active = true;
                        self.account.web_login_poll_at = Some(Instant::now());
                        self.account.login_notice =
                            translate("已打开红果官网登录窗口，完成登录后将自动同步账号");
                        self.account.login_error.clear();
                    } else {
                        self.account.web_login_active = false;
                        self.account.web_login_poll_at = None;
                        self.account.login_error = translate(
                            res.get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("无法打开红果官网登录窗口"),
                        );
                    }
                }
                "cancel_web_login" => {
                    self.account.web_login_active = false;
                    self.account.web_login_poll_at = None;
                    self.account.login_notice = translate("已取消登录");
                    self.account.login_error.clear();
                }
                "progress_sync" => {
                    let enabled = jbool(&res, "enabled", false);
                    self.account.login_notice = translate(if enabled {
                        "观看进度同步已开启"
                    } else {
                        "观看进度同步已关闭"
                    });
                    status_refresh = true;
                }
                "upload_local_history" => {
                    self.account.upload_notice = translate(&jstr(&res, "message"));
                    self.upload_backend_status();
                    status_refresh = true;
                }
                _ => {}
            }
        }
        // Auto-poll the independent official web login window every 400ms.
        if self.account.web_login_active {
            let now = Instant::now();
            let due = self
                .account
                .web_login_poll_at
                .map(|at| now >= at)
                .unwrap_or(true);
            if due {
                let res = self.backend.account_action("poll_web_login", &json!({}));
                let status = jstr(&res, "status");
                let open = res.get("open").and_then(Value::as_bool);
                if status == "signed-in" || jbool(&res, "signedIn", false) {
                    self.account.web_login_active = false;
                    self.account.web_login_poll_at = None;
                    self.account.login_notice = translate("红果官网登录成功");
                    self.account.login_error.clear();
                    self.reload_account_data();
                    status_refresh = true;
                } else if status == "error" {
                    self.account.web_login_active = false;
                    self.account.web_login_poll_at = None;
                    self.account.login_error = translate(
                        res.get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("红果官网登录失败"),
                    );
                } else if status == "closed" || open == Some(false) {
                    self.account.web_login_active = false;
                    self.account.web_login_poll_at = None;
                    self.account.login_notice = translate("登录窗口已关闭");
                    self.account.login_error.clear();
                } else {
                    self.account.web_login_poll_at = Some(now + Duration::from_millis(400));
                }
            }
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        // Auto-poll the QR code every 1.5 seconds while it is still valid.
        if !jbool(&self.account.status, "signedIn", false)
            && !self.account.qr.is_null()
            && matches!(self.account.login_method.as_str(), "qr")
        {
            let now = Instant::now();
            let due = self.account.qr_poll_at.map(|at| now >= at).unwrap_or(true);
            if due {
                let login_id = jstr(&self.account.qr, "loginId");
                let res = self
                    .backend
                    .account_action("qr_poll", &json!({"loginId": login_id}));
                if self.account.qr.is_null() {
                    // Already handled (e.g. expired); stop polling.
                    self.account.qr_poll_at = None;
                } else if self.apply_qr_poll_result(&res) {
                    status_refresh = true;
                }
            }
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        if status_refresh {
            self.refresh_account_status();
        }

        let signed_in_now = jbool(&self.account.status, "signedIn", false);
        if !signed_in_now {
            return;
        }
        let current_tab = self.account.tab.clone();
        self.load_account_tab(&current_tab);

        // Tabs
        ui.add_space(8.0);
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (id, label) in [
                    ("history", "观看记录"),
                    ("favorites", "官方收藏"),
                    ("likes", "我的点赞"),
                    ("reservations", "预约"),
                    ("messages", "消息"),
                    ("community", "社区与创作者"),
                ] {
                    let active = self.account.tab == id;
                    let extra = if id == "messages" && ji64(&self.account.unread, "total", 0) > 0 {
                        format!(" {}", ji64(&self.account.unread, "total", 0))
                    } else {
                        String::new()
                    };
                    if chip(ui, p, &format!("{label}{extra}"), active).clicked() && !active {
                        tab_switch = Some(id.into());
                    }
                }
            });
        });
        if let Some(tab) = tab_switch {
            self.account.tab = tab.clone();
            self.load_account_tab(&tab);
        }
        if let Some(tab) = reload_tab.clone() {
            self.load_account_tab(&tab);
        }

        ui.add_space(6.0);
        match self.account.tab.as_str() {
            "history" => {
                let mut history_delete_request: Option<(Vec<String>, String)> = None;
                card_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        section_title(
                            ui,
                            p,
                            &format!("账号观看记录 · {}", self.account.history_rows.len()),
                        );
                        crate::pages::text_field(
                            ui,
                            &mut self.account.history_query,
                            "输入剧名",
                            160.0,
                        );
                        if chip(ui, p, "刷新", false).clicked() {
                            reload_history_now = true;
                        }
                        if !self.account.history_rows.is_empty() {
                            let managing = self.account.managing_history;
                            let manage_label = if managing {
                                "完成管理"
                            } else {
                                "管理记录"
                            };
                            if chip(ui, p, manage_label, managing).clicked() {
                                if managing {
                                    self.account.managing_history = false;
                                    self.account.selected_history_ids.clear();
                                } else {
                                    self.account.managing_history = true;
                                    self.account.history_delete_confirm = None;
                                }
                            }
                        }
                    });
                    if !self.account.history_notice.is_empty() {
                        ui.label(
                            egui::RichText::new(&self.account.history_notice)
                                .size(11.5)
                                .color(p.success),
                        );
                    }
                    if !self.account.history_error.is_empty() {
                        ui.label(
                            egui::RichText::new(&self.account.history_error)
                                .size(11.5)
                                .color(p.danger),
                        );
                    }
                    let query = self.account.history_query.trim().to_lowercase();
                    let visible_rows: Vec<Value> = self
                        .account
                        .history_rows
                        .iter()
                        .filter(|r| {
                            query.is_empty()
                                || jstr(r, "series_title").to_lowercase().contains(&query)
                        })
                        .cloned()
                        .collect();
                    if self.account.managing_history && !self.account.history_rows.is_empty() {
                        let total = self.account.history_rows.len();
                        let visible_ids: Vec<String> =
                            visible_rows.iter().map(|r| jstr(r, "series_id")).collect();
                        let all_selected = !visible_ids.is_empty()
                            && visible_ids
                                .iter()
                                .all(|id| self.account.selected_history_ids.contains(id));
                        ui.horizontal_wrapped(|ui| {
                            caption(
                                ui,
                                p,
                                format!(
                                    "已选 {} / {} 部",
                                    self.account.selected_history_ids.len(),
                                    total
                                ),
                            );
                            if chip(
                                ui,
                                p,
                                if all_selected {
                                    "取消全选"
                                } else {
                                    "全选当前"
                                },
                                false,
                            )
                            .clicked()
                            {
                                if all_selected {
                                    for id in &visible_ids {
                                        self.account.selected_history_ids.retain(|s| s != id);
                                    }
                                } else {
                                    for id in &visible_ids {
                                        if !self.account.selected_history_ids.contains(id) {
                                            self.account.selected_history_ids.push(id.clone());
                                        }
                                    }
                                }
                            }
                            let deleting = self.account.deleting_history;
                            let delete_label = if deleting {
                                "正在删除…".to_string()
                            } else {
                                format!("删除所选 ({})", self.account.selected_history_ids.len())
                            };
                            if !deleting
                                && !self.account.action_busy
                                && danger_button(ui, p, &delete_label).clicked()
                            {
                                if self.account.selected_history_ids.is_empty() {
                                    self.account.history_error =
                                        translate("请选择要删除的云端观看记录");
                                } else {
                                    history_delete_request = Some((
                                        self.account.selected_history_ids.clone(),
                                        String::new(),
                                    ));
                                }
                            }
                        });
                    }
                    if self.account.history_rows.is_empty() {
                        muted(ui, p, "暂无账号观看记录。");
                    } else if visible_rows.is_empty() {
                        muted(ui, p, "没有匹配的 APP 记录。");
                    }
                    let managing = self.account.managing_history;
                    for row in visible_rows {
                        let sid = jstr(&row, "series_id");
                        let title = jstr(&row, "series_title");
                        let selected = self.account.selected_history_ids.contains(&sid);
                        let mut toggle_select = false;
                        ui.horizontal_wrapped(|ui| {
                            if managing {
                                let mut checked = selected;
                                if ui.checkbox(&mut checked, "").changed() {
                                    toggle_select = true;
                                }
                                let title_resp = ui.add(
                                    egui::Label::new(egui::RichText::new(&title).strong())
                                        .sense(egui::Sense::click()),
                                );
                                if title_resp.clicked() {
                                    toggle_select = true;
                                }
                                let info = format!(
                                    "第 {}/{} 集 · {}",
                                    ji64(&row, "vid_index", 0),
                                    ji64(&row, "total", 0),
                                    format_date_ms(ji64(&row, "updatedAt", 0), true)
                                );
                                let info_resp = ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(translate(&info))
                                            .size(11.0)
                                            .color(p.text_tertiary),
                                    )
                                    .sense(egui::Sense::click()),
                                );
                                if info_resp.clicked() {
                                    toggle_select = true;
                                }
                            } else {
                                ui.label(egui::RichText::new(&title).strong());
                                caption(
                                    ui,
                                    p,
                                    format!(
                                        "第 {}/{} 集 · {}",
                                        ji64(&row, "vid_index", 0),
                                        ji64(&row, "total", 0),
                                        format_date_ms(ji64(&row, "updatedAt", 0), true)
                                    ),
                                );
                                if chip(ui, p, "继续播放", false).clicked() {
                                    play = Some((sid.clone(), title.clone()));
                                }
                                if chip(ui, p, "详情", false).clicked() {
                                    open_detail = Some((sid.clone(), title.clone()));
                                }
                                if !self.account.deleting_history
                                    && !self.account.action_busy
                                    && danger_button(ui, p, "删除记录").clicked()
                                {
                                    history_delete_request =
                                        Some((vec![sid.clone()], title.clone()));
                                }
                            }
                        });
                        if toggle_select {
                            if let Some(pos) = self
                                .account
                                .selected_history_ids
                                .iter()
                                .position(|x| x == &sid)
                            {
                                self.account.selected_history_ids.remove(pos);
                            } else {
                                self.account.selected_history_ids.push(sid);
                            }
                        }
                    }
                });
                if let Some((ids, single_title)) = history_delete_request {
                    self.account.history_delete_confirm = Some((ids, single_title));
                }
            }
            "favorites" => {
                let mut filtered_folders = self.account.folders.clone();
                let mut refresh_fav = false;
                card_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        section_title(
                            ui,
                            p,
                            &format!("官方收藏夹 · {} 部", self.account.favorites.len()),
                        );
                        if chip(ui, p, "刷新", false).clicked() {
                            refresh_fav = true;
                        }
                        if chip(ui, p, "管理收藏夹", self.account.folder_manage_open).clicked()
                        {
                            self.account.folder_manage_open = !self.account.folder_manage_open;
                        }
                        ui.separator();
                        if chip(ui, p, "全部", self.account.fav_folder.is_empty()).clicked() {
                            self.account.fav_folder.clear();
                        }
                        for folder in filtered_folders.clone() {
                            let fid = jstr(&folder, "folder_id");
                            let fname = format!(
                                "{}（{}）",
                                jstr(&folder, "folder_name"),
                                ji64(&folder, "item_count", 0)
                            );
                            if chip(ui, p, &fname, self.account.fav_folder == fid).clicked() {
                                self.account.fav_folder = if self.account.fav_folder == fid {
                                    String::new()
                                } else {
                                    fid
                                };
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        let resp =
                            text_field(ui, &mut self.account.fav_query, "筛选收藏剧名/简介", 220.0);
                        let _ = resp;
                        if chip(
                            ui,
                            p,
                            if self.account.fav_group {
                                "按季分组"
                            } else {
                                "不分组"
                            },
                            self.account.fav_group,
                        )
                        .clicked()
                        {
                            self.account.fav_group = !self.account.fav_group;
                        }
                        ui.label(
                            egui::RichText::new(translate("排序"))
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                        for (id, label) in [
                            ("collected", "最近收藏"),
                            ("title", "按剧名"),
                            ("oldest", "最早收藏"),
                        ] {
                            if chip(ui, p, label, self.account.fav_sort == id).clicked() {
                                self.account.fav_sort = id.into();
                            }
                        }
                        if !self.account.fav_error.is_empty() {
                            ui.label(
                                egui::RichText::new(&self.account.fav_error)
                                    .size(11.5)
                                    .color(p.danger),
                            );
                        }
                        if !self.account.fav_notice.is_empty() {
                            ui.label(
                                egui::RichText::new(&self.account.fav_notice)
                                    .size(11.5)
                                    .color(p.success),
                            );
                        }
                    });
                });
                if refresh_fav {
                    reload_fav_now = true;
                }
                if self.account.folder_manage_open {
                    card_frame(p).show(ui, |ui| {
                        section_title(ui, p, "收藏夹管理");
                        ui.horizontal_wrapped(|ui| {
                            text_field(ui, &mut self.account.new_folder_name, "新收藏夹名称（1-20 字）", 180.0);
                            if chip(ui, p, "新建收藏夹", false).clicked() {
                                fav_action = Some(("create_folder", json!({"name": self.account.new_folder_name})));
                            }
                        });
                        for folder in filtered_folders.clone() {
                            let fid = jstr(&folder, "folder_id");
                            let fname = jstr(&folder, "folder_name");
                            ui.horizontal_wrapped(|ui| {
                                badge(ui, p, &format!("{fname} · {}", fid), p.text_secondary, p.inset);
                                if self.account.rename_folder_id == fid {
                                    text_field(ui, &mut self.account.rename_folder_name, "新名称", 160.0);
                                    if chip(ui, p, "保存改名", false).clicked() {
                                        fav_action = Some(("rename_folder", json!({"folder_id": fid, "name": self.account.rename_folder_name})));
                                    }
                                    if chip(ui, p, "取消", false).clicked() {
                                        self.account.rename_folder_id.clear();
                                    }
                                } else if chip(ui, p, "改名", false).clicked() {
                                    self.account.rename_folder_id = fid.clone();
                                    self.account.rename_folder_name = fname.clone();
                                }
                                if danger_button(ui, p, "删除收藏夹").clicked() {
                                    fav_action = Some(("delete_folder", json!({"folder_ids": [fid]})));
                                }
                            });
                        }
                    });
                }
                // Apply any favorite folder action performed above.
                if let Some((op, args)) = fav_action {
                    let res = self.backend.account_action(op, &args);
                    if res.get("success") == Some(&Value::Bool(true)) {
                        if op == "create_folder" {
                            self.account.new_folder_name.clear();
                        }
                        self.account.fav_notice = translate(match op {
                            "create_folder" => "收藏夹已创建",
                            "rename_folder" => "收藏夹已改名",
                            "delete_folder" => "收藏夹已删除",
                            _ => "操作完成",
                        });
                        self.account.fav_error.clear();
                        reload_fav_now = true;
                    } else {
                        self.account.fav_error = translate(
                            res.get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("收藏夹操作失败"),
                        );
                    }
                }

                let q = self.account.fav_query.trim().to_lowercase();
                let mut rows: Vec<Value> = self
                    .account
                    .favorites
                    .iter()
                    .filter(|r| {
                        if !self.account.fav_folder.is_empty()
                            && !jstr_list(r, "folderIds").contains(&self.account.fav_folder)
                        {
                            return false;
                        }
                        q.is_empty()
                            || jstr(r, "series_title").to_lowercase().contains(&q)
                            || jstr(r, "intro").to_lowercase().contains(&q)
                    })
                    .cloned()
                    .collect();
                match self.account.fav_sort.as_str() {
                    "title" => {
                        rows.sort_by(|a, b| jstr(a, "series_title").cmp(&jstr(b, "series_title")))
                    }
                    "oldest" => rows.sort_by(|a, b| {
                        let ac = a.get("collectedAt").and_then(Value::as_f64).unwrap_or(0.0);
                        let bc = b.get("collectedAt").and_then(Value::as_f64).unwrap_or(0.0);
                        ac.partial_cmp(&bc).unwrap_or(std::cmp::Ordering::Equal)
                    }),
                    _ => rows.sort_by(|a, b| {
                        let ac = a.get("collectedAt").and_then(Value::as_f64).unwrap_or(0.0);
                        let bc = b.get("collectedAt").and_then(Value::as_f64).unwrap_or(0.0);
                        bc.partial_cmp(&ac).unwrap_or(std::cmp::Ordering::Equal)
                    }),
                }
                card_frame(p).show(ui, |ui| {
                    if rows.is_empty() {
                        muted(ui, p, "当前收藏夹/筛选条件下没有收藏。");
                    }
                    if self.account.fav_group {
                        // Group by normalized base title (season suffix stripped by hg-gui models).
                        let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
                        for row in rows.clone() {
                            let base =
                                crate::models::favorite_season_title(&jstr(&row, "series_title"))
                                    .get("base")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                            if let Some(g) = groups.iter_mut().find(|(b, _)| *b == base) {
                                g.1.push(row);
                            } else {
                                groups.push((base, vec![row]));
                            }
                        }
                        for (base, members) in groups {
                            caption(
                                ui,
                                p,
                                format!(
                                    "系列分组：{}（{} 部）",
                                    truncate_chars(&base, 20),
                                    members.len()
                                ),
                            );
                            for row in members {
                                self.render_favorite_row(
                                    ui,
                                    p,
                                    &row,
                                    &mut play,
                                    &mut open_detail,
                                    &mut fav_set,
                                    &mut fav_move,
                                );
                            }
                        }
                    } else {
                        for row in rows {
                            self.render_favorite_row(
                                ui,
                                p,
                                &row,
                                &mut play,
                                &mut open_detail,
                                &mut fav_set,
                                &mut fav_move,
                            );
                        }
                    }
                });
                if let Some((sid, favorite)) = fav_set {
                    let res = self.backend.account_action(
                        "set_favorite",
                        &json!({"series_id": sid, "favorite": favorite}),
                    );
                    if res.get("success") == Some(&Value::Bool(true)) {
                        self.account.fav_notice = translate(if favorite {
                            "已收藏"
                        } else {
                            "已取消收藏"
                        });
                        reload_fav_now = true;
                    } else {
                        self.account.fav_error = translate(
                            res.get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("操作失败"),
                        );
                    }
                }
                if let Some(sid) = fav_move {
                    if self.account.move_target.is_empty() {
                        self.account.fav_error =
                            translate("请先在收藏夹管理或下拉中选择目标收藏夹");
                    } else {
                        let res = self.backend.account_action(
                            "move_favorite",
                            &json!({"series_id": sid, "folder_id": self.account.move_target}),
                        );
                        if res.get("success") == Some(&Value::Bool(true)) {
                            self.account.fav_notice = translate("已移入所选收藏夹");
                            reload_fav_now = true;
                        } else {
                            self.account.fav_error = translate(
                                res.get("error")
                                    .and_then(Value::as_str)
                                    .unwrap_or("移动失败"),
                            );
                        }
                    }
                }
                // Folder dropdown for move actions.
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    caption(ui, p, "移动目标收藏夹：");
                    egui::ComboBox::from_id_salt("fav-move-target")
                        .selected_text(
                            self.account
                                .folders
                                .iter()
                                .find(|f| jstr(f, "folder_id") == self.account.move_target)
                                .map(|f| jstr(f, "folder_name"))
                                .unwrap_or_else(|| translate("未选择")),
                        )
                        .show_ui(ui, |ui| {
                            for f in self.account.folders.clone() {
                                let fid = jstr(&f, "folder_id");
                                if ui
                                    .selectable_label(
                                        self.account.move_target == fid,
                                        jstr(&f, "folder_name"),
                                    )
                                    .clicked()
                                {
                                    self.account.move_target = fid;
                                }
                            }
                        });
                    caption(
                        ui,
                        p,
                        "在上方收藏条目点击「移入收藏夹」完成移动（19 位 folder_id 原样传递）。",
                    );
                });
            }
            "likes" => {
                card_frame(p).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        section_title(ui, p, &format!("我的点赞 · {}", self.account.likes.len()));
                        if chip(ui, p, "刷新", false).clicked() {
                            reload_likes_now = true;
                        }
                    });
                    if self.account.likes.is_empty() {
                        muted(ui, p, "暂无点赞短剧。");
                    }
                    for item in self.account.likes.clone() {
                        let sid = jstr(&item, "series_id");
                        let title = jstr(&item, "series_title");
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(&title).strong());
                            caption(
                                ui,
                                p,
                                format!(
                                    "共 {} 集 · {}",
                                    ji64(&item, "total", 0),
                                    truncate_chars(&jstr(&item, "intro"), 30)
                                ),
                            );
                            if chip(ui, p, "播放", false).clicked() {
                                play = Some((sid.clone(), title.clone()));
                            }
                            if chip(ui, p, "详情", false).clicked() {
                                open_detail = Some((sid, title));
                            }
                        });
                    }
                });
            }
            "reservations" => {
                card_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        section_title(
                            ui,
                            p,
                            &format!("预约 · {}", self.account.reservations.len()),
                        );
                        for (online, label) in [(false, "本机预约"), (true, "已上线/官方预约")]
                        {
                            if chip(ui, p, label, self.account.reservations_online == online)
                                .clicked()
                                && self.account.reservations_online != online
                            {
                                reservation_toggle = Some(online);
                            }
                        }
                        if chip(ui, p, "刷新", false).clicked() {
                            reload_res_now = true;
                        }
                    });
                    if self.account.reservations.is_empty() {
                        muted(ui, p, "暂无预约记录。");
                    }
                    for item in self.account.reservations.clone() {
                        let sid = jstr(&item, "series_id");
                        let title = jstr(&item, "series_title");
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(&title).strong());
                            caption(
                                ui,
                                p,
                                format!(
                                    "{} · 上线时间 {}",
                                    if jbool(&item, "online", false) {
                                        "已上线"
                                    } else {
                                        "待上线"
                                    },
                                    format_date_ms(ji64(&item, "publishAt", 0), true)
                                ),
                            );
                            if !jstr(&item, "note").is_empty() {
                                badge(ui, p, &jstr(&item, "note"), p.accent_text, p.accent_soft);
                            }
                            if ji64(&item, "publishAt", 0) <= now_ms()
                                || jbool(&item, "online", false)
                            {
                                if chip(ui, p, "播放 / 详情", false).clicked() {
                                    open_detail = Some((sid.clone(), title.clone()));
                                }
                            }
                            if !self.account.action_busy
                                && chip(ui, p, "预约 / 取消预约", false).clicked()
                            {
                                self.account.action_busy = true;
                                msg_action = Some((
                                    "set_series_reservation",
                                    json!({"item_id": sid.clone(), "reserved": false}),
                                ));
                                let _ = sid;
                            }
                            if !self.account.action_busy
                                && danger_button(ui, p, "删除预约").clicked()
                            {
                                self.account.action_busy = true;
                                reservation_delete = Some(sid.clone());
                            }
                        });
                    }
                });
            }
            "messages" => {
                card_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        section_title(
                            ui,
                            p,
                            &format!("消息 · 未读 {}", ji64(&self.account.unread, "total", 0)),
                        );
                        for (id, label) in [
                            (10_i64, "全部"),
                            (1, "系统/预约"),
                            (2, "评论/回复"),
                            (3, "点赞"),
                            (4, "关注/作者"),
                        ] {
                            if chip(ui, p, label, self.account.message_group == id).clicked()
                                && self.account.message_group != id
                            {
                                self.account.message_group = id;
                                reload_msg_now = true;
                            }
                        }
                        if chip(ui, p, "刷新", false).clicked() {
                            reload_msg_now = true;
                        }
                    });
                    if self.account.messages.is_empty() {
                        muted(ui, p, "当前分组暂无消息。");
                    }
                    for m in self.account.messages.clone() {
                        let sid = jstr(&m, "seriesId");
                        ui.horizontal_wrapped(|ui| {
                            badge(
                                ui,
                                p,
                                match ji64(&m, "type", 0) {
                                    1 => "系统",
                                    2 => "评论",
                                    3 => "点赞",
                                    4 => "关注",
                                    _ => "消息",
                                },
                                p.accent_text,
                                p.accent_soft,
                            );
                            ui.label(egui::RichText::new(jstr(&m, "senderName")).strong());
                            ui.label(
                                egui::RichText::new(jstr(&m, "content"))
                                    .size(12.0)
                                    .color(p.text),
                            );
                            if !jstr(&m, "quote").is_empty() {
                                caption(ui, p, format!("引用：{}", jstr(&m, "quote")));
                            }
                            caption(ui, p, format_date_ms(ji64(&m, "createdAt", 0), true));
                            if !sid.is_empty() && chip(ui, p, "查看剧集", false).clicked() {
                                open_detail = Some((sid.clone(), jstr(&m, "quote")));
                            }
                            if !jstr(&m, "senderId").is_empty()
                                && chip(ui, p, "查看作者", false).clicked()
                            {
                                open_creator = Some(jstr(&m, "senderId"));
                            }
                        });
                    }
                });
            }
            "community" => {
                let mut load = false;
                let mut toggle_ep_heart = false;
                card_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        section_title(ui, p, "社区详情与创作者");
                        let resp = text_field(
                            ui,
                            &mut self.account.community_query,
                            "剧集 ID / 分享链接",
                            240.0,
                        );
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            load = true;
                        }
                        if primary_button(ui, p, "加载详情").clicked() {
                            load = true;
                        }
                        caption(ui, p, format!("当前：{}", self.account.community_series_id));
                        let ep_resp = text_field(
                            ui,
                            &mut self.account.community_episode_id,
                            "分集 ID（可选）",
                            160.0,
                        );
                        if ep_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            load = true;
                        }
                        if chip(ui, p, "刷新", false).clicked() {
                            load = true;
                        }
                    });
                    if !self.account.community_error.is_empty() {
                        ui.label(
                            egui::RichText::new(&self.account.community_error).color(p.danger),
                        );
                    }
                });
                if load {
                    self.account.community_loaded = false;
                    self.load_community();
                }
                if let Some(details) = self.account.community_details.clone() {
                    let sid = jstr(&details, "series_id");
                    let title = jstr(&details, "series_title");
                    let reviews = details.get("reviews").cloned().unwrap_or(json!({}));
                    let ep_reviews = details.get("episode_reviews").cloned().unwrap_or(json!({}));
                    card_frame(p).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(&title)
                                    .size(18.0)
                                    .strong()
                                    .color(p.text),
                            );
                            badge(
                                ui,
                                p,
                                &format!(
                                    "评分 {:.1}（{}人）",
                                    details.get("rating").and_then(Value::as_f64).unwrap_or(0.0),
                                    ji64(&details, "rating_count", 0)
                                ),
                                p.accent_text,
                                p.accent_soft,
                            );
                            badge(
                                ui,
                                p,
                                &format!("♥ {}", ji64(&details, "like_count", 0)),
                                p.text_secondary,
                                p.inset,
                            );
                            badge(
                                ui,
                                p,
                                &format!("★ {}", ji64(&details, "favorite_count", 0)),
                                p.text_secondary,
                                p.inset,
                            );
                            if chip(ui, p, "复制分享链接", false).clicked() {
                                copy_link = true;
                            }
                        });
                        muted(ui, p, jstr(&details, "description"));
                        let local_fav = self
                            .account
                            .local_library
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .any(|i| jstr(i, "id") == sid && jbool(i, "favorite", false))
                            })
                            .unwrap_or(false);
                        let series_liked = false;
                        ui.horizontal_wrapped(|ui| {
                            if chip(
                                ui,
                                p,
                                if local_fav {
                                    "★ 已收藏（本机）"
                                } else {
                                    "☆ 收藏到本机"
                                },
                                local_fav,
                            )
                            .clicked()
                            {
                                toggle_local_favorite = true;
                            }
                            if chip(
                                ui,
                                p,
                                if series_liked {
                                    "♥ 已点赞"
                                } else {
                                    "♡ 为剧集点赞"
                                },
                                series_liked,
                            )
                            .clicked()
                            {
                                community_action = Some((
                                    "set_series_like",
                                    json!({"series_id": sid, "liked": true}),
                                ));
                            }
                            if chip(ui, p, "预约", false).clicked() {
                                community_action = Some((
                                    "set_series_reservation",
                                    json!({"item_id": sid, "reserved": true}),
                                ));
                            }
                            if chip(ui, p, "打开播放", false).clicked() {
                                play = Some((sid.clone(), title.clone()));
                            }
                        });
                        ui.separator();
                        section_title(ui, p, "本集点赞（19 位 episode_id 安全传递）");
                        ui.horizontal_wrapped(|ui| {
                            let ep_id = if self.account.episode_heart_ep.trim().is_empty() {
                                format!("{sid}-1")
                            } else {
                                self.account.episode_heart_ep.trim().to_string()
                            };
                            let liked = self
                                .account
                                .local_library
                                .as_array()
                                .map(|a| {
                                    a.iter()
                                        .find(|i| jstr(i, "id") == sid)
                                        .map(|i| jstr_list(i, "liked_episode_ids").contains(&ep_id))
                                        .unwrap_or(false)
                                })
                                .unwrap_or(false);
                            let resp = text_field(
                                ui,
                                &mut self.account.episode_heart_ep,
                                "分集 ID",
                                200.0,
                            );
                            let _ = resp;
                            if chip(
                                ui,
                                p,
                                if liked {
                                    "♥ 已点赞本集"
                                } else {
                                    "♡ 点赞本集"
                                },
                                liked,
                            )
                            .clicked()
                            {
                                toggle_ep_heart = true;
                                self.account.episode_heart_ep = ep_id;
                            }
                        });
                    });
                    // Reviews list
                    card_frame(p).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            section_title(ui, p, &format!("剧评 · {} 条", ji64(&reviews, "total", jarr(&reviews, "items").len() as i64)));
                            if self.account.community_reply_to.is_empty() {
                                let resp = text_field(ui, &mut self.account.community_comment, "写剧评或回复（需登录）", 360.0);
                                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                    community_action = Some(("publish", json!({"series_id": sid, "content": self.account.community_comment.clone(), "reply_to": ""})));
                                }
                                if primary_button(ui, p, "发布剧评").clicked() {
                                    community_action = Some(("publish", json!({"series_id": sid, "content": self.account.community_comment.clone(), "reply_to": ""})));
                                }
                            } else {
                                badge(ui, p, &format!("回复 {}", self.account.community_reply_to), p.accent_text, p.accent_soft);
                                if chip(ui, p, "改为直接发表剧评", false).clicked() {
                                    self.account.community_reply_to.clear();
                                }
                            }
                        });
                        if !self.account.community_notice.is_empty() {
                            caption(ui, p, &self.account.community_notice);
                        }
                        for c in jarr(&reviews, "items") {
                            self.render_community_comment(ui, p, &sid, &c, &mut community_action, &mut open_creator);
                        }
                        ui.separator();
                        section_title(ui, p, &format!("本集评论 · {} 条（episode: {}）", ji64(&ep_reviews, "total", jarr(&ep_reviews, "items").len() as i64), jstr(&details, "episode_id")));
                        for c in jarr(&ep_reviews, "items") {
                            self.render_community_comment(ui, p, &sid, &c, &mut community_action, &mut open_creator);
                        }
                    });
                    if toggle_ep_heart {
                        let ep_id = if self.account.episode_heart_ep.trim().is_empty() {
                            format!("{sid}-1")
                        } else {
                            self.account.episode_heart_ep.trim().to_string()
                        };
                        let res = self.backend.local_action(
                            "toggle_episode_like",
                            &json!({"series_id": sid, "title": title, "episode_id": ep_id}),
                        );
                        if res.get("success") == Some(&Value::Bool(true)) {
                            self.account.local_library =
                                res.get("items").cloned().unwrap_or(json!([]));
                            self.account.community_notice = translate("已切换本集点赞");
                        } else {
                            self.account.community_error = translate(
                                res.get("error")
                                    .and_then(Value::as_str)
                                    .unwrap_or("本集点赞失败"),
                            );
                        }
                    }
                }
                if toggle_local_favorite {
                    let sid = self
                        .account
                        .community_details
                        .as_ref()
                        .map(|d| jstr(d, "series_id"))
                        .unwrap_or_default();
                    let title = self
                        .account
                        .community_details
                        .as_ref()
                        .map(|d| jstr(d, "series_title"))
                        .unwrap_or_default();
                    let res = self.backend.local_action(
                        "toggle_favorite",
                        &json!({"series_id": sid, "title": title}),
                    );
                    if res.get("success") == Some(&Value::Bool(true)) {
                        self.account.local_library = res.get("items").cloned().unwrap_or(json!([]));
                        self.account.community_notice = translate("本机收藏已更新");
                    }
                }
                if let Some((op, args)) = community_action {
                    match op {
                        "publish" => {
                            let res = self.backend.account_action(
                                "publish_interaction",
                                &json!({
                                    "series_id": jstr(&args, "series_id"),
                                    "content": jstr(&args, "content"),
                                    "reply_to": jstr(&args, "reply_to"),
                                }),
                            );
                            if res.get("success") == Some(&Value::Bool(true)) {
                                self.account.community_comment.clear();
                                self.account.community_reply_to.clear();
                                self.account.community_notice = translate("评论/回复已发布");
                                self.account.community_error.clear();
                                self.load_community();
                            } else {
                                self.account.community_error = translate(
                                    res.get("error")
                                        .and_then(Value::as_str)
                                        .unwrap_or("发布失败"),
                                );
                            }
                        }
                        "like_comment" => {
                            let res = self.backend.account_action("like_interaction", &args);
                            if res.get("success") == Some(&Value::Bool(true)) {
                                self.account.community_notice =
                                    translate(if jbool(&res, "liked", false) {
                                        "已点赞评论"
                                    } else {
                                        "已取消点赞"
                                    });
                                self.load_community();
                            }
                        }
                        "delete_comment" => {
                            let res = self.backend.account_action("delete_interaction", &args);
                            if res.get("success") == Some(&Value::Bool(true)) {
                                self.account.community_notice = translate("评论已删除");
                                self.load_community();
                            } else {
                                self.account.community_error = translate(
                                    res.get("error")
                                        .and_then(Value::as_str)
                                        .unwrap_or("删除失败"),
                                );
                            }
                        }
                        _ => {
                            let res = self.backend.account_action(op, &args);
                            if res.get("success") == Some(&Value::Bool(true)) {
                                self.account.community_notice = translate("操作已完成");
                                self.load_community();
                            } else {
                                self.account.community_error = translate(
                                    res.get("error")
                                        .and_then(Value::as_str)
                                        .unwrap_or("操作失败"),
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        }

        if let Some((ids, single_title)) = self.account.history_delete_confirm.clone() {
            let mut open = true;
            let mut confirmed = false;
            let single = ids.len() == 1 && !single_title.is_empty();
            let confirm_text = if single {
                format!(
                    "确定删除红果云端观看记录《{single_title}》吗？删除后将同步从官方 App 观看历史中移除。"
                )
            } else {
                format!(
                    "确定删除选中的 {} 条红果云端观看记录吗？删除后将同步从官方 App 观看历史中移除。",
                    ids.len()
                )
            };
            egui::Window::new(translate("删除云端观看记录"))
                .id(egui::Id::new("account-history-delete-confirm"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    muted(ui, p, confirm_text.as_str());
                    ui.horizontal(|ui| {
                        if danger_button(ui, p, "确认删除").clicked() {
                            confirmed = true;
                        }
                        if chip(ui, p, "取消", false).clicked() {
                            open = false;
                        }
                    });
                });
            if confirmed {
                self.account.history_delete_confirm = None;
                self.account.deleting_history = true;
                self.account.action_busy = true;
                let res = self
                    .backend
                    .account_action("delete_history", &json!({"series_ids": ids.clone()}));
                self.account.deleting_history = false;
                self.account.action_busy = false;
                self.sync_account_from_history_response(&res);
                if let Some(results) = res.get("results").and_then(Value::as_array) {
                    self.account.history_rows = results.clone();
                    let valid_ids: HashSet<String> =
                        results.iter().map(|r| jstr(r, "series_id")).collect();
                    let deleted_ids: HashSet<String> =
                        jstr_list(&res, "deletedIds").into_iter().collect();
                    let empty = results.is_empty();
                    self.account
                        .selected_history_ids
                        .retain(|id| valid_ids.contains(id) && !deleted_ids.contains(id));
                    if empty {
                        self.account.managing_history = false;
                        self.account.selected_history_ids.clear();
                    }
                }
                if res.get("success") == Some(&Value::Bool(true)) {
                    let deleted_count =
                        ji64(&res, "deleted", if single { 1 } else { ids.len() as i64 });
                    let message = if single {
                        translate(&format!("已删除云端观看记录《{single_title}》"))
                    } else {
                        translate(&format!("已删除 {deleted_count} 条云端观看记录"))
                    };
                    self.account.history_notice = message.clone();
                    self.account.history_error.clear();
                    self.toast(message);
                } else {
                    let raw = jstr(&res, "error");
                    let message = if raw.is_empty() {
                        translate("删除云端观看记录失败，请重试")
                    } else {
                        translate(&raw)
                    };
                    self.account.history_error = message.clone();
                    self.account.history_notice.clear();
                    self.toast(message);
                }
            } else if !open {
                self.account.history_delete_confirm = None;
            }
        }
        if reload_history_now {
            self.account.history_loaded = false;
            self.load_account_tab("history");
        }
        if reload_fav_now {
            self.account.favorites_loaded = false;
            self.load_account_tab("favorites");
        }
        if reload_likes_now {
            self.account.likes_loaded = false;
            self.load_account_tab("likes");
        }
        if reload_res_now {
            self.account.reservations_loaded = false;
            self.load_account_tab("reservations");
        }
        if reload_msg_now {
            self.account.messages_loaded = false;
            self.load_account_tab("messages");
        }
        if let Some(online) = reservation_toggle {
            self.account.reservations_online = online;
            self.account.reservations_loaded = false;
            self.account.tab = "reservations".into();
            self.load_account_tab("reservations");
        }
        if let Some(sid) = reservation_delete {
            let res = self
                .backend
                .account_action("delete_reservation", &json!({"item_id": sid}));
            self.account.action_busy = false;
            if res.get("success") == Some(&Value::Bool(true)) {
                self.account.reservations_loaded = false;
                self.load_account_tab("reservations");
            }
        }
        if let Some((op, args)) = msg_action {
            let res = self.backend.account_action(op, &args);
            self.account.action_busy = false;
            if res.get("success") == Some(&Value::Bool(true)) {
                self.account.reservations_loaded = false;
                self.load_account_tab("reservations");
            }
        }
        if copy_link {
            let sid = self
                .account
                .community_details
                .as_ref()
                .map(|d| jstr(d, "series_id"))
                .unwrap_or_default();
            let link = crate::models::official_share_url(&sid);
            ctx.copy_text(link.clone());
            self.toast(format!("已复制分享链接：{link}"));
        }
        if let Some(uid) = open_creator {
            self.account.creator_id = uid.clone();
            let profile = self
                .backend
                .account_action("creator_profile", &json!({"user_id": uid}));
            let works = self
                .backend
                .account_action("creator_works", &json!({"user_id": uid}));
            self.account.creator_profile = profile.get("creator").cloned();
            self.account.creator_works = jarr(&works, "items");
            self.account.creator_notice.clear();
            self.account.creator_open = true;
        }
        if self.account.creator_open {
            self.render_creator_modal(ctx, p, &mut play, &mut open_detail);
        }
        if let Some((sid, title)) = play {
            cmds.push(Cmd::PlaySeries {
                series_id: sid,
                title,
                vid_index: 0,
                resume: true,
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

    fn upload_backend_status(&mut self) {
        let status = self.backend.account_status();
        self.account.status = status;
    }

    fn render_favorite_row(
        &self,
        ui: &mut egui::Ui,
        p: &Palette,
        row: &Value,
        play: &mut Option<(String, String)>,
        open_detail: &mut Option<(String, String)>,
        fav_set: &mut Option<(String, bool)>,
        fav_move: &mut Option<String>,
    ) {
        let sid = jstr(row, "series_id");
        let title = jstr(row, "series_title");
        let total = ji64(row, "total", 0);
        let folders = jstr_list(row, "folderNames");
        ui.horizontal_wrapped(|ui| {
            poster_card(
                ui,
                p,
                &title,
                &jstr(row, "cover"),
                74.0,
                &format!("{total} 集"),
                "",
            );
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(&title)
                        .size(14.0)
                        .strong()
                        .color(p.text),
                );
                muted(ui, p, truncate_chars(&jstr(row, "intro"), 44));
                caption(
                    ui,
                    p,
                    format!(
                        "收藏时间 {} · 收藏夹：{}",
                        format_date_ms(
                            row.get("collectedAt")
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0) as i64,
                            true
                        ),
                        if folders.is_empty() {
                            translate("未分类")
                        } else {
                            folders.join(" / ")
                        }
                    ),
                );
                ui.horizontal_wrapped(|ui| {
                    if crate::pages::primary_button(ui, p, "播放").clicked() {
                        *play = Some((sid.clone(), title.clone()));
                    }
                    if chip(ui, p, "详情", false).clicked() {
                        *open_detail = Some((sid.clone(), title.clone()));
                    }
                    if chip(ui, p, "移入收藏夹", false).clicked() {
                        *fav_move = Some(sid.clone());
                    }
                    if danger_button(ui, p, "取消收藏").clicked() {
                        *fav_set = Some((sid.clone(), false));
                    }
                });
            });
        });
        ui.add_space(3.0);
    }

    fn render_community_comment(
        &self,
        ui: &mut egui::Ui,
        p: &Palette,
        sid: &str,
        c: &Value,
        action: &mut Option<(&'static str, Value)>,
        open_creator: &mut Option<String>,
    ) {
        let cid = jstr(c, "comment_id");
        let author = jstr(c, "author");
        let content = jstr(c, "content");
        let likes = ji64(c, "likes", 0);
        let mine = jbool(c, "mine", false);
        Frame::new()
            .fill(p.inset)
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(&author).strong());
                    caption(ui, p, format!("{} · {} · ♥ {}", format_date_ms(ji64(c, "created_at", 0), true), if mine { translate("我的评论") } else { String::new() }, likes));
                    if let Some(aid) = crate::util::jstr_at(c, "author_id") {
                        if chip(ui, p, "作者主页", false).clicked() {
                            *open_creator = Some(aid);
                        }
                    }
                    if chip(ui, p, "♥ 赞", false).clicked() {
                        *action = Some(("like_comment", json!({"comment_id": cid, "liked": true})));
                    }
                    if chip(ui, p, "回复", false).clicked() {
                        *action = Some(("publish", json!({"series_id": sid, "content": translate(&format!("回复 @{author}：")), "reply_to": cid})));
                    }
                    if mine && danger_button(ui, p, "删除").clicked() {
                        *action = Some(("delete_comment", json!({"comment_id": cid})));
                    }
                });
                ui.label(egui::RichText::new(&content).size(12.5).color(p.text));
            });
        ui.add_space(2.0);
    }

    fn render_creator_modal(
        &mut self,
        ctx: &egui::Context,
        p: &Palette,
        play: &mut Option<(String, String)>,
        open_detail: &mut Option<(String, String)>,
    ) {
        let mut open = true;
        let mut follow_toggle: Option<bool> = None;
        let profile = self.account.creator_profile.clone().unwrap_or(Value::Null);
        egui::Window::new(translate("创作者主页"))
            .id(egui::Id::new("account-creator-modal"))
            .collapsible(false)
            .resizable(true)
            .default_width(520.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(jstr(&profile, "name"))
                            .size(18.0)
                            .strong()
                            .color(p.text),
                    );
                    badge(
                        ui,
                        p,
                        &format!("ID {}", jstr(&profile, "userId")),
                        p.text_secondary,
                        p.inset,
                    );
                    let following = jbool(&profile, "following", false);
                    if chip(
                        ui,
                        p,
                        if following { "已关注" } else { "+ 关注" },
                        following,
                    )
                    .clicked()
                    {
                        follow_toggle = Some(!following);
                    }
                });
                muted(ui, p, jstr(&profile, "bio"));
                caption(
                    ui,
                    p,
                    format!(
                        "粉丝 {} · 关注 {} · 获赞 {}",
                        ji64(&profile, "followersCount", 0),
                        ji64(&profile, "followingCount", 0),
                        ji64(&profile, "likesCount", 0)
                    ),
                );
                if !self.account.creator_notice.is_empty() {
                    ui.label(
                        egui::RichText::new(&self.account.creator_notice)
                            .size(11.5)
                            .color(p.success),
                    );
                }
                ui.separator();
                section_title(ui, p, "作品");
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        for item in self.account.creator_works.clone() {
                            let sid = jstr(&item, "series_id");
                            let title = jstr(&item, "series_title");
                            ui.horizontal_wrapped(|ui| {
                                ui.label(egui::RichText::new(&title).strong());
                                caption(ui, p, format!("{} 集", ji64(&item, "total", 0)));
                                if chip(ui, p, "播放", false).clicked() {
                                    *play = Some((sid.clone(), title.clone()));
                                }
                                if chip(ui, p, "详情", false).clicked() {
                                    *open_detail = Some((sid.clone(), title));
                                }
                            });
                        }
                    });
                ui.separator();
                if chip(ui, p, "关闭", false).clicked() {
                    open = false;
                }
            });
        if let Some(following) = follow_toggle {
            let uid = jstr(&profile, "userId");
            let res = self
                .backend
                .account_action("follow", &json!({"user_id": uid, "following": following}));
            if res.get("success") == Some(&Value::Bool(true)) {
                if let Some(profile_mut) = self.account.creator_profile.as_mut() {
                    profile_mut["following"] = json!(jbool(&res, "following", following));
                }
                self.account.creator_notice = translate(if following {
                    "已关注创作者"
                } else {
                    "已取消关注"
                });
            } else {
                self.account.creator_notice = translate(
                    res.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("关注失败"),
                );
            }
        }
        if !open {
            self.account.creator_open = false;
        }
    }
}
