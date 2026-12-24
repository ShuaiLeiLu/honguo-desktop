//! Language and translation helpers compatible with `src/i18n/*`,
//! `src/native/ui-language.mjs`, and `src/i18n/translator.mjs`.

use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

pub const LANGUAGE_KEY: &str = "hongguo:language";
pub const LANGUAGE_OPTIONS: [&str; 4] = ["system", "zh-CN", "zh-TW", "en"];

const EN_JSON: &str = include_str!("../assets/i18n/en.json");
const ZH_TW_JSON: &str = include_str!("../assets/i18n/zh-TW.json");
const TEMPLATES_JSON: &str = include_str!("../assets/i18n/templates.json");
const TEMPLATES_ZH_TW_JSON: &str = include_str!("../assets/i18n/templates.zh-TW.json");

const SUPPLEMENTAL_I18N: &[(&str, &str, &str)] = &[
    (r#" · 默认关闭"#, r#" · 預設關閉"#, r#" · Off by default"#),
    (r#"+ 关注"#, r#"+ 追蹤"#, r#"+ Follow"#),
    (r#"1/4 屏"#, r#"1/4 畫面"#, r#"1/4 screen"#),
    (
        r#"Anime4K 2× CPU 超分与锐化已启用"#,
        r#"Anime4K 2× CPU 超解析與銳利化已啟用"#,
        r#"Anime4K 2× CPU upscaling and sharpening enabled"#,
    ),
    (
        r#"Anime4K 2× CPU 超分与锐化已选择"#,
        r#"Anime4K 2× CPU 超解析與銳利化已選擇"#,
        r#"Anime4K 2× CPU upscaling and sharpening selected"#,
    ),
    (r#"App 动态"#, r#"App 動態"#, r#"App dynamic"#),
    (
        r#"App 多节点竞速"#,
        r#"App 多節點競速"#,
        r#"App multi-node race"#,
    ),
    (r#"App 通道"#, r#"App 通道"#, r#"App route"#),
    (r#"DLNA 设备"#, r#"DLNA 裝置"#, r#"DLNA devices"#),
    (
        r#"HEVC 缓存 {} 项 · {}"#,
        r#"HEVC 快取 {} 項 · {}"#,
        r#"HEVC cache: {} items · {}"#,
    ),
    (
        r#"HEVC 缓存已清理"#,
        r#"HEVC 快取已清理"#,
        r#"HEVC cache cleared"#,
    ),
    (
        r#"HEVC 缓存已重置"#,
        r#"HEVC 快取已重設"#,
        r#"HEVC cache reset"#,
    ),
    (
        r#"MFA 登录成功"#,
        r#"MFA 登入成功"#,
        r#"MFA sign-in succeeded"#,
    ),
    (
        r#"NAS 提示：{nas_warn}"#,
        r#"NAS 提示：{nas_warn}"#,
        r#"NAS notice: {nas_warn}"#,
    ),
    (
        r#"SQLite 未启用"#,
        r#"SQLite 未啟用"#,
        r#"SQLite not enabled"#,
    ),
    (
        r#"SQLite：{} · 健康 {} · 路径 {} · 待同步 {}"#,
        r#"SQLite：{} · 健康 {} · 路徑 {} · 待同步 {}"#,
        r#"SQLite: {} · Healthy {} · Path {} · Pending sync {}"#,
    ),
    (r#"WASM 软解"#, r#"WASM 軟解"#, r#"WASM software decoding"#),
    (
        r#"X11 显示服务不可用"#,
        r#"X11 顯示服務無法使用"#,
        r#"X11 display service unavailable"#,
    ),
    (
        r#"ffmpeg/ffprobe 可用性：{}"#,
        r#"ffmpeg/ffprobe 可用性：{}"#,
        r#"ffmpeg/ffprobe availability: {}"#,
    ),
    (
        r#"{date_key} 上新 {count} 部"#,
        r#"{date_key} 上新 {count} 部"#,
        r#"{date_key}: {count} new releases"#,
    ),
    (
        r#"{id} 探测完成"#,
        r#"{id} 探測完成"#,
        r#"{id} probe completed"#,
    ),
    (
        r#"{locked} 集已锁定，需在来源平台解锁后再下载"#,
        r#"{locked} 集已鎖定，需在來源平台解鎖後再下載"#,
        r#"{locked} episodes are locked. Unlock them on the source platform before downloading."#,
    ),
    (r#"{n} 条"#, r#"{n} 則"#, r#"{n} items"#),
    (
        r#"{shown}；共 {} 集未达到 1080P；请选择快速合并或兼容合并。"#,
        r#"{shown}；共 {} 集未達到 1080P；請選擇快速合併或相容合併。"#,
        r#"{shown}; {} episodes did not reach 1080P. Choose quick merge or compatible merge."#,
    ),
    (
        r#"{skipped} 部剧正在合并，已跳过"#,
        r#"{skipped} 部劇正在合併，已略過"#,
        r#"{skipped} series are being merged and were skipped"#,
    ),
    (
        r#"{title} · 第{ep}/{total}集 · 未看 {unread}"#,
        r#"{title} · 第{ep}/{total}集 · 未看 {unread}"#,
        r#"{title} · Episode {ep}/{total} · {unread} unwatched"#,
    ),
    (r#"{total} 集"#, r#"{total} 集"#, r#"{total} episodes"#),
    (
        r#"{total} 集 · {sid}"#,
        r#"{total} 集 · {sid}"#,
        r#"{total} episodes · {sid}"#,
    ),
    (
        r#"{year} 年 {month} 月"#,
        r#"{year} 年 {month} 月"#,
        r#"{month}/{year}"#,
    ),
    (r#"{} · {:.1}分"#, r#"{} · {:.1}分"#, r#"{} · {:.1} / 10"#),
    (
        r#"{} · {:02}:{:02} / {:02}:{:02} · 第 {} / {} 部"#,
        r#"{} · {:02}:{:02} / {:02}:{:02} · 第 {} / {} 部"#,
        r#"{} · {:02}:{:02} / {:02}:{:02} · Item {} / {}"#,
    ),
    (
        r#"{} · {:02}:{:02} · 第 {} / {} 部"#,
        r#"{} · {:02}:{:02} · 第 {} / {} 部"#,
        r#"{} · {:02}:{:02} · Item {} / {}"#,
    ),
    (
        r#"{} · {} / {} 集"#,
        r#"{} · {} / {} 集"#,
        r#"{} · Episode {} / {}"#,
    ),
    (
        r#"{} · {} · {} 分"#,
        r#"{} · {} · {} 分"#,
        r#"{} · {} · {} min"#,
    ),
    (
        r#"{} · {} 集 · {} · {}"#,
        r#"{} · {} 集 · {} · {}"#,
        r#"{} · {} episodes · {} · {}"#,
    ),
    (
        r#"{} · {} 集 · {} 分"#,
        r#"{} · {} 集 · {} 分"#,
        r#"{} · {} episodes · {} min"#,
    ),
    (r#"{} · {}集"#, r#"{} · {}集"#, r#"{} · Episode {}"#),
    (
        r#"{} · 上线时间 {}"#,
        r#"{} · 上線時間 {}"#,
        r#"{} · Released {}"#,
    ),
    (r#"{} · 第 {} 集"#, r#"{} · 第 {} 集"#, r#"{} · Episode {}"#),
    (r#"{} · 第{}集"#, r#"{} · 第{}集"#, r#"{} · Episode {}"#),
    (
        r#"{} · 页面 {} · 下载任务 {} · 观看记录 {} · 主题 {} · 海报 {}"#,
        r#"{} · 頁面 {} · 下載任務 {} · 觀看記錄 {} · 主題 {} · 海報 {}"#,
        r#"{} · Page {} · Downloads {} · History {} · Theme {} · Posters {}"#,
    ),
    (
        r#"{} 已{}（会话内立即生效）"#,
        r#"{} 已{}（工作階段內立即生效）"#,
        r#"{} {} (takes effect immediately in this session)"#,
    ),
    (
        r#"{} 探测完成：{}"#,
        r#"{} 探測完成：{}"#,
        r#"{} probe completed: {}"#,
    ),
    (r#"{} 条"#, r#"{} 則"#, r#"{} items"#),
    (r#"{} 条记录"#, r#"{} 則記錄"#, r#"{} records"#),
    (
        r#"{} 模式 · Esc 或关闭按钮退出"#,
        r#"{} 模式 · Esc 或關閉按鈕退出"#,
        r#"{} mode · Press Esc or the close button to exit"#,
    ),
    (r#"{} 第{}集"#, r#"{} 第{}集"#, r#"{} Episode {}"#),
    (r#"{} 部"#, r#"{} 部"#, r#"{} series"#),
    (r#"{} 集"#, r#"{} 集"#, r#"{} episodes"#),
    (r#"{}（{} 集）"#, r#"{}（{} 集）"#, r#"{} ({} episodes)"#),
    (
        r#"· {} {} · 尝试 {} 次"#,
        r#"· {} {} · 嘗試 {} 次"#,
        r#"· {} {} · {} attempts"#,
    ),
    (r#"‹  收起菜单"#, r#"‹  收合選單"#, r#"‹  Collapse menu"#),
    (
        r#"↻  检查更新"#,
        r#"↻  檢查更新"#,
        r#"↻  Check for updates"#,
    ),
    (r#"↻ 更新"#, r#"↻ 更新"#, r#"↻ Update"#),
    (
        r#"↻ 有新版本"#,
        r#"↻ 有新版本"#,
        r#"↻ New version available"#,
    ),
    (r#"⌕ 搜索"#, r#"⌕ 搜尋"#, r#"⌕ Search"#),
    (r#"▶ 播放"#, r#"▶ 播放"#, r#"▶ Play"#),
    (r#"◐  视觉风格"#, r#"◐  視覺風格"#, r#"◐  Visual style"#),
    (r#"☀ 开灯"#, r#"☀ 開燈"#, r#"☀ Lights On"#),
    (r#"★ 已收藏"#, r#"★ 已收藏"#, r#"★ Favorited"#),
    (
        r#"★ 已收藏（本机）"#,
        r#"★ 已收藏（本機）"#,
        r#"★ Favorited (local)"#,
    ),
    (r#"☆ 收藏"#, r#"☆ 收藏"#, r#"☆ Favorite"#),
    (
        r#"☆ 收藏到本机"#,
        r#"☆ 收藏到本機"#,
        r#"☆ Save to local favorites"#,
    ),
    (r#"☾ 关灯"#, r#"☾ 關燈"#, r#"☾ Lights Off"#),
    (r#"♡ 为剧集点赞"#, r#"♡ 為劇集按讚"#, r#"♡ Like series"#),
    (r#"♡ 点赞"#, r#"♡ 按讚"#, r#"♡ Like"#),
    (r#"♡ 点赞本集"#, r#"♡ 為本集按讚"#, r#"♡ Like this episode"#),
    (r#"♥ {} {:.0}分"#, r#"♥ {} {:.0}分"#, r#"♥ {} {:.0} / 10"#),
    (
        r#"♥ {} · {:.1}分"#,
        r#"♥ {} · {:.1}分"#,
        r#"♥ {} · {:.1} / 10"#,
    ),
    (r#"♥ 已点赞"#, r#"♥ 已按讚"#, r#"♥ Liked"#),
    (
        r#"♥ 已点赞本集"#,
        r#"♥ 已為本集按讚"#,
        r#"♥ Liked this episode"#,
    ),
    (
        r#"⚙  播放诊断"#,
        r#"⚙  播放診斷"#,
        r#"⚙  Playback diagnostics"#,
    ),
    (r#"❚❚ 暂停"#, r#"❚❚ 暫停"#, r#"❚❚ Pause"#),
    (
        r#"《{clean_title}》第{index_str}集"#,
        r#"《{clean_title}》第{index_str}集"#,
        r#"{clean_title} · Episode {index_str}"#,
    ),
    (
        r#"《{clean_title}》第{index_str}集{}"#,
        r#"《{clean_title}》第{index_str}集{}"#,
        r#"{clean_title} · Episode {index_str}{}"#,
    ),
    (r#"一"#, r#"一"#, r#"Mon"#),
    (
        r#"一键诊断完成"#,
        r#"一鍵診斷完成"#,
        r#"Quick diagnostics completed"#,
    ),
    (r#"三"#, r#"三"#, r#"Wed"#),
    (r#"上一季"#, r#"上一季"#, r#"Previous season"#),
    (
        r#"上下滑动手势、滚轮翻剧、舞台模式、锁定与评论/点赞/收藏/屏蔽。"#,
        r#"上下滑動手勢、滾輪翻劇、舞台模式、鎖定與留言／按讚／收藏／封鎖。"#,
        r#"Vertical swipe gestures, scroll-wheel browsing, stage mode, locking, comments, likes, favorites, and blocking."#,
    ),
    (r#"上次检查：{}"#, r#"上次檢查：{}"#, r#"Last checked: {}"#),
    (
        r#"上次观看：第 {resume_idx} 集（{} 秒）"#,
        r#"上次觀看：第 {resume_idx} 集（{} 秒）"#,
        r#"Last watched: Episode {resume_idx} ({}s)"#,
    ),
    (r#"下一季"#, r#"下一季"#, r#"Next season"#),
    (r#"下载中 {}"#, r#"下載中 {}"#, r#"Downloading {}"#),
    (
        r#"下载保存路径无效"#,
        r#"下載儲存路徑無效"#,
        r#"Invalid download save path"#,
    ),
    (r#"下载失败"#, r#"下載失敗"#, r#"Download failed"#),
    (
        r#"下载所选（{}）"#,
        r#"下載所選（{}）"#,
        r#"Download selected ({})"#,
    ),
    (
        r#"下载操作失败"#,
        r#"下載操作失敗"#,
        r#"Download action failed"#,
    ),
    (r#"下载解析"#, r#"下載解析"#, r#"Download resolution"#),
    (
        r#"下载进度 {percent}%"#,
        r#"下載進度 {percent}%"#,
        r#"Download progress {percent}%"#,
    ),
    (r#"不分组"#, r#"不群組"#, r#"Ungrouped"#),
    (
        r#"不支持的软件解码后端"#,
        r#"不支援的軟體解碼後端"#,
        r#"Unsupported software decoding backend"#,
    ),
    (r#"主记录"#, r#"主記錄"#, r#"Primary record"#),
    (r#"主页面"#, r#"主頁面"#, r#"Home"#),
    (
        r#"主题已切换为 {}"#,
        r#"主題已切換為 {}"#,
        r#"Theme switched to {}"#,
    ),
    (r#"主题：{}"#, r#"主題：{}"#, r#"Theme: {}"#),
    (r#"二"#, r#"二"#, r#"Tue"#),
    (r#"二维码加载中"#, r#"QR 碼載入中"#, r#"Loading QR code"#),
    (
        r#"二维码图片无法解析"#,
        r#"無法解析 QR 碼圖片"#,
        r#"Unable to parse QR code image"#,
    ),
    (r#"二维码已失效"#, r#"QR 碼已失效"#, r#"QR code expired"#),
    (
        r#"二维码已过期，请重新获取"#,
        r#"QR 碼已過期，請重新取得"#,
        r#"QR code expired. Please request a new one."#,
    ),
    (r#"五"#, r#"五"#, r#"Fri"#),
    (r#"仅最新季"#, r#"僅最新季"#, r#"Latest season only"#),
    (
        r#"仅清理已播完记录"#,
        r#"僅清理已看完的記錄"#,
        r#"Only remove fully watched records"#,
    ),
    (r#"今天"#, r#"今天"#, r#"Today"#),
    (
        r#"从剧库选择短剧，或加载本地视频文件后用 ffmpeg 适配器真实解码画面。"#,
        r#"從劇庫選擇短劇，或載入本機影片檔後用 ffmpeg 轉接器實際解碼畫面。"#,
        r#"Pick a series from the library, or load a local video file to decode with the ffmpeg adapter."#,
    ),
    (
        r#"从当前分类候选池随机抽取一部短剧，记录抽剧历史并支持不感兴趣过滤。"#,
        r#"從目前分類候選池隨機抽取一部短劇，記錄抽劇歷史並支援「不感興趣」過濾。"#,
        r#"Randomly pick a series from the current category pool, track draw history, and support not-interested filtering."#,
    ),
    (r#"代理"#, r#"代理"#, r#"Proxy"#),
    (r#"代理已开启"#, r#"代理已開啟"#, r#"Proxy enabled"#),
    (
        r#"代理测试失败：{err}"#,
        r#"代理測試失敗：{err}"#,
        r#"Proxy test failed: {err}"#,
    ),
    (
        r#"代理测试未通过"#,
        r#"代理測試未通過"#,
        r#"Proxy test failed"#,
    ),
    (r#"代理测试通过"#, r#"代理測試通過"#, r#"Proxy test passed"#),
    (r#"代理设置"#, r#"代理設定"#, r#"Proxy settings"#),
    (
        r#"代理设置已保存并校验通过"#,
        r#"代理設定已儲存並驗證通過"#,
        r#"Proxy settings saved and verified"#,
    ),
    (
        r#"代理连通性正常（HTTP {}）"#,
        r#"代理連線正常（HTTP {}）"#,
        r#"Proxy connection OK (HTTP {})"#,
    ),
    (r#"任务不存在"#, r#"任務不存在"#, r#"Task not found"#),
    (r#"任务已结束"#, r#"任務已結束"#, r#"Task ended"#),
    (r#"侧边栏"#, r#"側邊欄"#, r#"Sidebar"#),
    (r#"侧边栏模块"#, r#"側邊欄模組"#, r#"Sidebar modules"#),
    (
        r#"保存公告状态失败"#,
        r#"儲存公告狀態失敗"#,
        r#"Failed to save announcement state"#,
    ),
    (r#"保存失败"#, r#"儲存失敗"#, r#"Save failed"#),
    (
        r#"保存失败：{err}"#,
        r#"儲存失敗：{err}"#,
        r#"Save failed: {err}"#,
    ),
    (r#"保存失败：{}"#, r#"儲存失敗：{}"#, r#"Save failed: {}"#),
    (
        r#"保存自定义源失败"#,
        r#"儲存自訂源失敗"#,
        r#"Failed to save custom sources"#,
    ),
    (r#"保存路径"#, r#"儲存路徑"#, r#"Save path"#),
    (r#"倍速 {:.2}×"#, r#"倍速 {:.2}×"#, r#"Speed {:.2}×"#),
    (r#"候选 {} 部"#, r#"候選 {} 部"#, r#"{} candidates"#),
    (
        r#"候选池为空，无法抽取"#,
        r#"候選池為空，無法抽取"#,
        r#"Candidate pool is empty; nothing to pick"#,
    ),
    (
        r#"免提醒失败"#,
        r#"免提醒失敗"#,
        r#"Failed to set do-not-remind"#,
    ),
    (
        r#"免提醒设置失败"#,
        r#"免提醒設定失敗"#,
        r#"Failed to save do-not-remind setting"#,
    ),
    (
        r#"全部 15 个子页：基本、外观、语言、快捷键、侧边栏、老板键、隐身唤醒区、代理、诊断、公告、来源包、来源、自定义源、增强与更新。"#,
        r#"全部 15 個子頁：基本、外觀、語言、快速鍵、側邊欄、老闆鍵、隱身喚醒區、代理、診斷、公告、來源包、來源、自訂源、增強與更新。"#,
        r#"All 15 sections: General, Appearance, Language, Shortcuts, Sidebar, Boss key, Hidden wake zone, Proxy, Diagnostics, Announcements, Source packs, Sources, Custom sources, Enhancements and updates."#,
    ),
    (r#"全部上新"#, r#"全部上新"#, r#"All new releases"#),
    (r#"全部季"#, r#"全部季"#, r#"All seasons"#),
    (r#"公告"#, r#"公告"#, r#"Announcements"#),
    (
        r#"公告偏好已保存"#,
        r#"公告偏好已儲存"#,
        r#"Announcement preferences saved"#,
    ),
    (
        r#"公告正文已复制"#,
        r#"公告內容已複製"#,
        r#"Announcement text copied"#,
    ),
    (
        r#"公开详情加载失败"#,
        r#"公開詳情載入失敗"#,
        r#"Failed to load public details"#,
    ),
    (r#"六"#, r#"六"#, r#"Sat"#),
    (
        r#"共 {total_eps} 集"#,
        r#"共 {total_eps} 集"#,
        r#"{total_eps} episodes"#,
    ),
    (
        r#"共 {total} 部 · 第 {page_no}/{pages} 页 · 来源 {}"#,
        r#"共 {total} 部 · 第 {page_no}/{pages} 頁 · 來源 {}"#,
        r#"{total} series · Page {page_no}/{pages} · Source {}"#,
    ),
    (
        r#"共 {total} 部 · 第 {page_no}/{total_pages} 页 · 已应用口味过滤"#,
        r#"共 {total} 部 · 第 {page_no}/{total_pages} 頁 · 已套用口味篩選"#,
        r#"{total} series · Page {page_no}/{total_pages} · Taste filter applied"#,
    ),
    (
        r#"共 {total} 集"#,
        r#"共 {total} 集"#,
        r#"{total} episodes"#,
    ),
    (
        r#"共 {} 部 · 已选 {}"#,
        r#"共 {} 部 · 已選 {}"#,
        r#"{} series · {} selected"#,
    ),
    (
        r#"共 {} 部 · 有更新 {} 部 · 已选范围 {}"#,
        r#"共 {} 部 · 有更新 {} 部 · 已選範圍 {}"#,
        r#"{} series · {} updated · {} in selection"#,
    ),
    (
        r#"共 {} 集 · {}"#,
        r#"共 {} 集 · {}"#,
        r#"{} episodes · {}"#,
    ),
    (r#"关注/作者"#, r#"追蹤／作者"#, r#"Following / creators"#),
    (r#"关注失败"#, r#"追蹤失敗"#, r#"Follow failed"#),
    (
        r#"关灯模式 · 1 秒后自动隐藏控制，点击左上角开关灯返回"#,
        r#"關燈模式 · 1 秒後自動隱藏控制，點擊左上角開關燈返回"#,
        r#"Lights-off mode · Controls hide after 1 second. Click the top-left light button to return."#,
    ),
    (r#"关键词结果"#, r#"關鍵字結果"#, r#"Keyword results"#),
    (r#"兼容播放 关"#, r#"相容播放 關"#, r#"Compat playback Off"#),
    (r#"兼容播放 开"#, r#"相容播放 開"#, r#"Compat playback On"#),
    (
        r#"兼容软件解"#,
        r#"相容軟體解碼"#,
        r#"Compatible software decoding"#,
    ),
    (
        r#"内部流协议需要在解析时转换为直链"#,
        r#"內部串流協定需要在解析時轉換為直連網址"#,
        r#"Internal stream protocol must be resolved to a direct URL during parsing"#,
    ),
    (
        r#"分类浏览、热播榜单、题材筛选与按剧详情；数据来自可注入后端。"#,
        r#"分類瀏覽、熱播榜單、題材篩選與單劇詳情；資料來自可注入後端。"#,
        r#"Category browsing, trending charts, genre filters, and series details; data comes from an injectable backend."#,
    ),
    (
        r#"分组、更新检查、续作与相似推荐、手动归组与清理。记录由 hg-core 观看模型生成。"#,
        r#"分組、更新檢查、續作與相似推薦、手動歸組與清理。記錄由 hg-core 觀看模型產生。"#,
        r#"Grouping, update checks, sequels and similar recommendations, manual grouping, and cleanup. Records are generated by the hg-core watch model."#,
    ),
    (
        r#"分组建议：{} 组可合并（使用「归组」手动确认）"#,
        r#"分組建議：{} 組可合併（使用「歸組」手動確認）"#,
        r#"Grouping suggestion: {} groups can be merged (use “Group” to confirm manually)"#,
    ),
    (
        r#"分集 · 已下载 {}/{} · 可播 {}"#,
        r#"分集 · 已下載 {}/{} · 可播 {}"#,
        r#"Episodes · Downloaded {}/{} · Playable {}"#,
    ),
    (
        r#"分页、跨页选择、批量操作、合并任务、磁盘占用、扫描与 NAS 导出。"#,
        r#"分頁、跨頁選擇、批次操作、合併任務、磁碟用量、掃描與 NAS 匯出。"#,
        r#"Pagination, cross-page selection, batch actions, merge tasks, disk usage, scanning, and NAS export."#,
    ),
    (r#"创作者主页"#, r#"創作者主頁"#, r#"Creator profile"#),
    (
        r#"删除所选下载任务"#,
        r#"刪除所選下載任務"#,
        r#"Delete selected downloads"#,
    ),
    (
        r#"删除所选（{}）"#,
        r#"刪除所選（{}）"#,
        r#"Delete selected ({})"#,
    ),
    (
        r#"剧库为空：先观看或下载短剧后再选择。"#,
        r#"劇庫為空：先觀看或下載短劇後再選擇。"#,
        r#"Library is empty. Watch or download a series first."#,
    ),
    (r#"剧评 · {} 条"#, r#"劇評 · {} 則"#, r#"Reviews · {}"#),
    (r#"剧集 ID {}"#, r#"劇集 ID {}"#, r#"Episode ID {}"#),
    (
        r#"剧集 ID · {} · {}"#,
        r#"劇集 ID · {} · {}"#,
        r#"Episode ID · {} · {}"#,
    ),
    (
        r#"剧集编号无效"#,
        r#"劇集編號無效"#,
        r#"Invalid episode number"#,
    ),
    (r#"加载中"#, r#"載入中"#, r#"Loading"#),
    (r#"单次触发"#, r#"單次觸發"#, r#"Single press"#),
    (r#"原生 PiP"#, r#"原生 PiP"#, r#"Native PiP"#),
    (r#"原生硬解"#, r#"原生硬解"#, r#"Native hardware decoding"#),
    (
        r#"反馈链接已复制：https://github.com/ShuaiLeiLu/honguo-desktop/issues"#,
        r#"回饋連結已複製：https://github.com/ShuaiLeiLu/honguo-desktop/issues"#,
        r#"Feedback link copied: https://github.com/ShuaiLeiLu/honguo-desktop/issues"#,
    ),
    (r#"发布失败"#, r#"發佈失敗"#, r#"Post failed"#),
    (
        r#"发布页未找到 Windows 便携版更新文件"#,
        r#"發佈頁未找到 Windows 可攜版更新檔案"#,
        r#"Windows portable update file not found on the release page"#,
    ),
    (
        r#"发布页未找到 Windows 校验文件"#,
        r#"發佈頁未找到 Windows 校驗檔案"#,
        r#"Windows checksum file not found on the release page"#,
    ),
    (
        r#"发布页未找到 macOS 更新包"#,
        r#"發佈頁未找到 macOS 更新包"#,
        r#"macOS update package not found on the release page"#,
    ),
    (r#"发布页：{}"#, r#"發佈頁：{}"#, r#"Release page: {}"#),
    (r#"发现 v{}"#, r#"發現 v{}"#, r#"Found v{}"#),
    (
        r#"发现 {} 台 DLNA 设备"#,
        r#"發現 {} 台 DLNA 裝置"#,
        r#"Found {} DLNA devices"#,
    ),
    (
        r#"发现下一季：{}"#,
        r#"發現下一季：{}"#,
        r#"Next season found: {}"#,
    ),
    (r#"发现新版本"#, r#"發現新版本"#, r#"New version available"#),
    (
        r#"发现新版本 v{}"#,
        r#"發現新版本 v{}"#,
        r#"New version available: v{}"#,
    ),
    (r#"发现续作"#, r#"發現續作"#, r#"Sequel found"#),
    (r#"发送失败"#, r#"傳送失敗"#, r#"Send failed"#),
    (r#"发送验证码"#, r#"傳送驗證碼"#, r#"Send code"#),
    (r#"取消失败"#, r#"取消失敗"#, r#"Failed to cancel"#),
    (
        r#"取消本页全选"#,
        r#"取消本頁全選"#,
        r#"Clear page selection"#,
    ),
    (
        r#"取源策略检查完成"#,
        r#"取源策略檢查完成"#,
        r#"Source strategy check completed"#,
    ),
    (
        r#"取源顺序已保存"#,
        r#"取源順序已儲存"#,
        r#"Source order saved"#,
    ),
    (r#"合并中"#, r#"合併中"#, r#"Merging"#),
    (
        r#"合并任务 · {}"#,
        r#"合併任務 · {}"#,
        r#"Merge tasks · {}"#,
    ),
    (
        r#"合并任务已结束"#,
        r#"合併任務已結束"#,
        r#"Merge task ended"#,
    ),
    (
        r#"合并启动失败"#,
        r#"合併啟動失敗"#,
        r#"Failed to start merge"#,
    ),
    (r#"合并完成"#, r#"合併完成"#, r#"Merge completed"#),
    (
        r#"合并已下载分集"#,
        r#"合併已下載分集"#,
        r#"Merge downloaded episodes"#,
    ),
    (
        r#"合并成功后删除源分集"#,
        r#"合併成功後刪除來源分集"#,
        r#"Delete source episodes after a successful merge"#,
    ),
    (
        r#"同一集已有其他清晰度的下载任务，请先停止该任务再重新选择"#,
        r#"同一集已有其他畫質的下載任務，請先停止該任務再重新選擇"#,
        r#"This episode already has a download task at another quality. Stop that task before choosing again."#,
    ),
    (
        r#"后端状态：{} · 已注册 {} · {}"#,
        r#"後端狀態：{} · 已註冊 {} · {}"#,
        r#"Backend status: {} · Registered {} · {}"#,
    ),
    (r#"否"#, r#"否"#, r#"No"#),
    (r#"启用中"#, r#"啟用中"#, r#"Enabled"#),
    (r#"唤醒区域"#, r#"喚醒區域"#, r#"Wake zone"#),
    (r#"四"#, r#"四"#, r#"Thu"#),
    (
        r#"回复 @{author}："#,
        r#"回覆 @{author}："#,
        r#"Reply to @{author}:"#,
    ),
    (r#"回复 {}"#, r#"回覆 {}"#, r#"Reply {}"#),
    (
        r#"回环代理修复：切换直连 {} · 操作 {} 项"#,
        r#"回環代理修復：切換直連 {} · 操作 {} 項"#,
        r#"Loopback proxy repair: direct connection switched {} · {} actions"#,
    ),
    (r#"在线分集"#, r#"線上分集"#, r#"Online episodes"#),
    (
        r#"在线片源服务尚未初始化"#,
        r#"線上片源服務尚未初始化"#,
        r#"Online source service is not initialized yet"#,
    ),
    (r#"基本"#, r#"基本"#, r#"General"#),
    (
        r#"填写 HTTP/HTTPS 代理地址与端口，忽略 NO_PROXY 绕过规则。"#,
        r#"填寫 HTTP/HTTPS 代理位址與連接埠，忽略 NO_PROXY 繞過規則。"#,
        r#"Enter the HTTP/HTTPS proxy address and port. NO_PROXY bypass rules are ignored."#,
    ),
    (r#"失败/暂停"#, r#"失敗／暫停"#, r#"Failed / paused"#),
    (
        r#"失败/暂停 {}"#,
        r#"失敗／暫停 {}"#,
        r#"Failed / paused {}"#,
    ),
    (
        r#"媒体下载中断：{e}"#,
        r#"媒體下載中斷：{e}"#,
        r#"Media download interrupted: {e}"#,
    ),
    (
        r#"媒体下载失败（HTTP {}）"#,
        r#"媒體下載失敗（HTTP {}）"#,
        r#"Media download failed (HTTP {})"#,
    ),
    (
        r#"媒体下载失败：{e}"#,
        r#"媒體下載失敗：{e}"#,
        r#"Media download failed: {e}"#,
    ),
    (
        r#"媒体探测失败：{}"#,
        r#"媒體探測失敗：{}"#,
        r#"Media probe failed: {}"#,
    ),
    (
        r#"媒体缓存落盘失败：{e}"#,
        r#"媒體快取寫入失敗：{e}"#,
        r#"Failed to write media cache: {e}"#,
    ),
    (r#"完成"#, r#"完成"#, r#"Done"#),
    (r#"完结"#, r#"完結"#, r#"Completed"#),
    (
        r#"官方收藏夹 · {} 部"#,
        r#"官方收藏夾 · {} 部"#,
        r#"Official favorites · {} series"#,
    ),
    (r#"官方时间轴"#, r#"官方時間軸"#, r#"Official timeline"#),
    (r#"官网"#, r#"官網"#, r#"Official site"#),
    (r#"官网公开"#, r#"官網公開"#, r#"Official site public"#),
    (
        r#"实时像素锐化已启用"#,
        r#"即時像素銳利化已啟用"#,
        r#"Real-time pixel sharpening enabled"#,
    ),
    (
        r#"导入提交失败"#,
        r#"匯入提交失敗"#,
        r#"Import submit failed"#,
    ),
    (
        r#"导入预览 · 解析 {} 条 · 可导入 {}"#,
        r#"匯入預覽 · 解析 {} 則 · 可匯入 {}"#,
        r#"Import preview · {} parsed · {} importable"#,
    ),
    (r#"导出失败"#, r#"匯出失敗"#, r#"Export failed"#),
    (
        r#"导出文本已复制"#,
        r#"匯出文字已複製"#,
        r#"Exported text copied"#,
    ),
    (
        r#"将删除跨页选择的 {} 个任务。"#,
        r#"將刪除跨頁選擇的 {} 個任務。"#,
        r#"{} tasks selected across pages will be deleted."#,
    ),
    (r#"就绪"#, r#"就緒"#, r#"Ready"#),
    (r#"屏幕"#, r#"畫面"#, r#"Screen"#),
    (r#"工具"#, r#"工具"#, r#"Tools"#),
    (
        r#"已上传 {} 部本机记录"#,
        r#"已上傳 {} 部本機記錄"#,
        r#"Uploaded {} local records"#,
    ),
    (
        r#"已上线/官方预约"#,
        r#"已上線／官方預約"#,
        r#"Released / official reservations"#,
    ),
    (
        r#"已下载到本地"#,
        r#"已下載到本機"#,
        r#"Downloaded locally"#,
    ),
    (
        r#"已从剧库载入系列"#,
        r#"已從劇庫載入系列"#,
        r#"Series loaded from library"#,
    ),
    (
        r#"已从观看记录填入最近剧目，请选择查找方向"#,
        r#"已從觀看記錄填入最近劇目，請選擇查找方向"#,
        r#"Most recent title filled from watch history. Choose a search direction."#,
    ),
    (
        r#"已使用评论作为弹幕源"#,
        r#"已使用留言作為彈幕來源"#,
        r#"Using comments as timed comment source"#,
    ),
    (
        r#"已保存截图：{}"#,
        r#"已儲存截圖：{}"#,
        r#"Screenshot saved: {}"#,
    ),
    (
        r#"已保存跳过片头/片尾设置"#,
        r#"已儲存略過片頭／片尾設定"#,
        r#"Intro/outro skip settings saved"#,
    ),
    (
        r#"已保存（留空保持不变）"#,
        r#"已儲存（留空保持不變）"#,
        r#"Saved (leave blank to keep unchanged)"#,
    ),
    (r#"已停止任务"#, r#"已停止任務"#, r#"Task stopped"#),
    (r#"已停止投屏"#, r#"已停止投放"#, r#"Casting stopped"#),
    (r#"已关注创作者"#, r#"已追蹤創作者"#, r#"Creator followed"#),
    (
        r#"已关闭减少动画"#,
        r#"已關閉減少動畫"#,
        r#"Reduce motion off"#,
    ),
    (
        r#"已关闭纯刷剧模式"#,
        r#"已關閉純刷劇模式"#,
        r#"Binge-only mode off"#,
    ),
    (
        r#"已关闭自动取源"#,
        r#"已關閉自動取源"#,
        r#"Auto source selection off"#,
    ),
    (r#"已切换为"#, r#"已切換為"#, r#"Switched to"#),
    (
        r#"已切换为简体中文，偏好立即保存。"#,
        r#"已切換為簡體中文，偏好立即儲存。"#,
        r#"Switched to Simplified Chinese. Preference saved immediately."#,
    ),
    (
        r#"已切换为跟随系统语言，偏好立即保存。"#,
        r#"已切換為跟隨系統語言，偏好立即儲存。"#,
        r#"Switched to system language. Preference saved immediately."#,
    ),
    (r#"已切换季"#, r#"已切換季"#, r#"Season switched"#),
    (
        r#"已切换本集点赞"#,
        r#"已切換本集按讚狀態"#,
        r#"Episode like toggled"#,
    ),
    (
        r#"已切換為繁體中文（台灣），偏好立即儲存。"#,
        r#"已切換為繁體中文（台灣），偏好立即儲存。"#,
        r#"Switched to Traditional Chinese (Taiwan). Preference saved immediately."#,
    ),
    (
        r#"已创建合并任务"#,
        r#"已建立合併任務"#,
        r#"Merge task created"#,
    ),
    (
        r#"已删除 {count} 个任务，释放 {}"#,
        r#"已刪除 {count} 個任務，釋放 {}"#,
        r#"Deleted {count} tasks, freed {}"#,
    ),
    (
        r#"已删除 {} 个任务，释放 {}"#,
        r#"已刪除 {} 個任務，釋放 {}"#,
        r#"Deleted {} tasks, freed {}"#,
    ),
    (r#"已删除任务"#, r#"已刪除任務"#, r#"Task deleted"#),
    (
        r#"已删除合并记录"#,
        r#"已刪除合併記錄"#,
        r#"Merge record deleted"#,
    ),
    (
        r#"已发送播放指令"#,
        r#"已傳送播放指令"#,
        r#"Play command sent"#,
    ),
    (
        r#"已发送暂停指令"#,
        r#"已傳送暫停指令"#,
        r#"Pause command sent"#,
    ),
    (r#"已取消关注"#, r#"已取消追蹤"#, r#"Unfollowed"#),
    (
        r#"已取消合并任务"#,
        r#"已取消合併任務"#,
        r#"Merge task cancelled"#,
    ),
    (
        r#"已取消按键捕获"#,
        r#"已取消按鍵擷取"#,
        r#"Key capture cancelled"#,
    ),
    (
        r#"已取消本机收藏"#,
        r#"已取消本機收藏"#,
        r#"Removed from local favorites"#,
    ),
    (
        r#"已取消老板键按键捕获"#,
        r#"已取消老闆鍵按鍵擷取"#,
        r#"Boss key capture cancelled"#,
    ),
    (
        r#"已取消选择 NAS 目录"#,
        r#"已取消選擇 NAS 目錄"#,
        r#"NAS folder selection cancelled"#,
    ),
    (
        r#"已回滚到上一版取源策略"#,
        r#"已還原至上一版取源策略"#,
        r#"Rolled back to the previous source strategy"#,
    ),
    (
        r#"已处理 {} 个文件 · 复制 {} · 目录 {}"#,
        r#"已處理 {} 個檔案 · 複製 {} · 目錄 {}"#,
        r#"Processed {} files · Copied {} · Folder {}"#,
    ),
    (
        r#"已处理 {} 个，复制 {} 个，目录 {}"#,
        r#"已處理 {} 個，複製 {} 個，目錄 {}"#,
        r#"Processed {}, copied {}, folder {}"#,
    ),
    (
        r#"已复制：{link}"#,
        r#"已複製：{link}"#,
        r#"Copied: {link}"#,
    ),
    (r#"已完成 {}"#, r#"已完成 {}"#, r#"Completed {}"#),
    (
        r#"已导入 {} 个新源（重复 {}，无效 {}，溢出 {}）"#,
        r#"已匯入 {} 個新源（重複 {}，無效 {}，超出 {}）"#,
        r#"Imported {} new sources ({} duplicates, {} invalid, {} overflow)"#,
    ),
    (
        r#"已导出 {} 个自定义源（文本见下方）"#,
        r#"已匯出 {} 個自訂源（文字見下方）"#,
        r#"Exported {} custom sources (text below)"#,
    ),
    (
        r#"已将《{title}》加入不感兴趣并保存"#,
        r#"已將《{title}》加入不感興趣並儲存"#,
        r#"Added “{title}” to not interested and saved"#,
    ),
    (
        r#"已屏蔽《{title}》"#,
        r#"已封鎖《{title}》"#,
        r#"Blocked “{title}”"#,
    ),
    (
        r#"已应用到当前播放器"#,
        r#"已套用到目前播放器"#,
        r#"Applied to the current player"#,
    ),
    (
        r#"已开启减少动画"#,
        r#"已開啟減少動畫"#,
        r#"Reduce motion on"#,
    ),
    (
        r#"已开启纯刷剧模式"#,
        r#"已開啟純刷劇模式"#,
        r#"Binge-only mode on"#,
    ),
    (
        r#"已开启自动取源"#,
        r#"已開啟自動取源"#,
        r#"Auto source selection on"#,
    ),
    (r#"已归组"#, r#"已歸組"#, r#"Grouped"#),
    (
        r#"已恢复默认快捷键"#,
        r#"已恢復預設快速鍵"#,
        r#"Default shortcuts restored"#,
    ),
    (
        r#"已打开公告预览"#,
        r#"已開啟公告預覽"#,
        r#"Announcement preview opened"#,
    ),
    (
        r#"已抽取一部新短剧"#,
        r#"已抽取一部新短劇"#,
        r#"Picked a new series"#,
    ),
    (
        r#"已捕获组合键：{acc}"#,
        r#"已擷取組合鍵：{acc}"#,
        r#"Captured shortcut: {acc}"#,
    ),
    (
        r#"已提交 {} 集下载任务"#,
        r#"已提交 {} 集下載任務"#,
        r#"Submitted download tasks for {} episodes"#,
    ),
    (
        r#"已收藏到本机剧库"#,
        r#"已收藏到本機劇庫"#,
        r#"Saved to local library"#,
    ),
    (r#"已暂停"#, r#"已暫停"#, r#"Paused"#),
    (
        r#"已暂停 {count} 个任务"#,
        r#"已暫停 {count} 個任務"#,
        r#"Paused {count} tasks"#,
    ),
    (
        r#"已更新侧边栏模块显示（隐藏 {} 项）"#,
        r#"已更新側邊欄模組顯示（隱藏 {} 項）"#,
        r#"Sidebar modules updated ({} hidden)"#,
    ),
    (
        r#"已更新动态取源策略"#,
        r#"已更新動態取源策略"#,
        r#"Dynamic source strategy updated"#,
    ),
    (
        r#"已更新自定义源启用状态"#,
        r#"已更新自訂源啟用狀態"#,
        r#"Custom source enabled state updated"#,
    ),
    (
        r#"已有合并任务正在运行，请等待完成或先取消"#,
        r#"已有合併任務正在執行，請等待完成或先取消"#,
        r#"A merge task is already running. Wait for it to finish or cancel it first."#,
    ),
    (
        r#"已检查 {checked} 部，失败 {failed} 部"#,
        r#"已檢查 {checked} 部，失敗 {failed} 部"#,
        r#"Checked {checked} series, {failed} failed"#,
    ),
    (
        r#"已检查《{}》：{}"#,
        r#"已檢查《{}》：{}"#,
        r#"Checked “{}”: {}"#,
    ),
    (
        r#"已清除 {count} 个已完成任务"#,
        r#"已清除 {count} 個已完成任務"#,
        r#"Cleared {count} completed tasks"#,
    ),
    (
        r#"已清除全部已下载文件：{count} 个"#,
        r#"已清除全部已下載檔案：{count} 個"#,
        r#"Cleared all downloaded files: {count}"#,
    ),
    (r#"已点赞评论"#, r#"已為留言按讚"#, r#"Comment liked"#),
    (
        r#"已生成导入预览"#,
        r#"已產生匯入預覽"#,
        r#"Import preview generated"#,
    ),
    (
        r#"已确认更新，未读计数已刷新"#,
        r#"已確認更新，未讀計數已重新整理"#,
        r#"Updates confirmed; unread count refreshed"#,
    ),
    (
        r#"已移入所选收藏夹"#,
        r#"已移至所選收藏夾"#,
        r#"Moved to selected folder"#,
    ),
    (
        r#"已移除该条观看记录"#,
        r#"已移除該則觀看記錄"#,
        r#"Watch record removed"#,
    ),
    (
        r#"已继续 {count} 个任务"#,
        r#"已繼續 {count} 個任務"#,
        r#"Resumed {count} tasks"#,
    ),
    (
        r#"已聚焦搜索框，输入关键词后回车"#,
        r#"已聚焦搜尋框，輸入關鍵字後按 Enter"#,
        r#"Search box focused. Type a keyword and press Enter."#,
    ),
    (
        r#"已解析剧集，可选择集数与清晰度后提交下载或播放。"#,
        r#"已解析劇集，可選擇集數與畫質後提交下載或播放。"#,
        r#"Episodes resolved. Choose episodes and quality, then download or play."#,
    ),
    (
        r#"已设置{}免提醒"#,
        r#"已設定{}免提醒"#,
        r#"Do-not-remind set for {}"#,
    ),
    (
        r#"已设置免提醒方式：{}"#,
        r#"已設定免提醒方式：{}"#,
        r#"Do-not-remind mode set: {}"#,
    ),
    (
        r#"已跨页选择 {} 个失败/暂停任务"#,
        r#"已跨頁選擇 {} 個失敗／暫停任務"#,
        r#"Selected {} failed/paused tasks across pages"#,
    ),
    (
        r#"已跳过片尾，自动连播下一集"#,
        r#"已略過片尾，自動連播下一集"#,
        r#"Skipped outro; playing the next episode automatically"#,
    ),
    (
        r#"已返回主窗口"#,
        r#"已返回主視窗"#,
        r#"Returned to main window"#,
    ),
    (
        r#"已进入画中画小窗 · {}"#,
        r#"已進入子母畫面小視窗 · {}"#,
        r#"Entered picture-in-picture · {}"#,
    ),
    (r#"已选 {} 集"#, r#"已選 {} 集"#, r#"{} episodes selected"#),
    (
        r#"已选择下载目录"#,
        r#"已選擇下載目錄"#,
        r#"Download folder selected"#,
    ),
    (
        r#"已选择原画输出"#,
        r#"已選擇原畫輸出"#,
        r#"Original quality output selected"#,
    ),
    (
        r#"已选择日期：{}（再次点击取消筛选）"#,
        r#"已選擇日期：{}（再次點擊取消篩選）"#,
        r#"Date selected: {} (click again to clear)"#,
    ),
    (
        r#"已选择锐化增强"#,
        r#"已選擇銳利化增強"#,
        r#"Sharpening enhancement selected"#,
    ),
    (
        r#"已重新加载当前页"#,
        r#"已重新載入目前頁面"#,
        r#"Current page reloaded"#,
    ),
    (
        r#"已重置为全窗口（点击保存生效）"#,
        r#"已重設為全視窗（點擊儲存生效）"#,
        r#"Reset to full window (click Save to apply)"#,
    ),
    (
        r#"已重置播放器，可在剧库重新选择"#,
        r#"已重設播放器，可在劇庫重新選擇"#,
        r#"Player reset. Pick another series from the library."#,
    ),
    (
        r#"已重试 {count} 个任务"#,
        r#"已重試 {count} 個任務"#,
        r#"Retried {count} tasks"#,
    ),
    (
        r#"已重试 {} 个失败/暂停任务"#,
        r#"已重試 {} 個失敗／暫停任務"#,
        r#"Retried {} failed/paused tasks"#,
    ),
    (
        r#"已隐藏 {} 个模块 · 存储键 {}"#,
        r#"已隱藏 {} 個模組 · 儲存鍵 {}"#,
        r#"{} modules hidden · storage key {}"#,
    ),
    (
        r#"并发上限 {} · 后处理 {} · 已占用 {}（{} 个文件）"#,
        r#"並行上限 {} · 後處理 {} · 已佔用 {}（{} 個檔案）"#,
        r#"Concurrency {} · Post-processing {} · In use {} ({} files)"#,
    ),
    (r#"引用：{}"#, r#"引用：{}"#, r#"Reference: {}"#),
    (r#"弹幕 关"#, r#"彈幕 關"#, r#"Timed comments Off"#),
    (r#"弹幕 开"#, r#"彈幕 開"#, r#"Timed comments On"#),
    (r#"弹幕关闭"#, r#"彈幕關閉"#, r#"Timed comments off"#),
    (
        r#"弹幕已被屏蔽词过滤"#,
        r#"彈幕已被封鎖詞過濾"#,
        r#"Timed comments filtered by blocked words"#,
    ),
    (r#"弹幕开启"#, r#"彈幕開啟"#, r#"Timed comments on"#),
    (
        r#"弹幕需为 1–50 字"#,
        r#"彈幕需為 1–50 字"#,
        r#"Timed comment must be 1–50 characters"#,
    ),
    (
        r#"弹幕默认来源已更新"#,
        r#"彈幕預設來源已更新"#,
        r#"Default timed-comment source updated"#,
    ),
    (r#"归属记录"#, r#"歸屬記錄"#, r#"Assigned record"#),
    (
        r#"当前公告缓存：《{}》 {}"#,
        r#"目前公告快取：《{}》 {}"#,
        r#"Current announcement cache: “{}” {}"#,
    ),
    (
        r#"当前分类没有可抽取的短剧，请切换分类"#,
        r#"目前分類沒有可抽取的短劇，請切換分類"#,
        r#"No series available to pick in this category. Switch categories."#,
    ),
    (
        r#"当前剧集没有已完成的本地分集可合并"#,
        r#"目前劇集沒有已完成的本地分集可合併"#,
        r#"No completed local episodes to merge for this series"#,
    ),
    (
        r#"当前后端不支持在线取源"#,
        r#"目前後端不支援線上取源"#,
        r#"The current backend does not support online sources"#,
    ),
    (
        r#"当前已是最新版本"#,
        r#"目前已是最新版本"#,
        r#"You are on the latest version"#,
    ),
    (
        r#"当前已是最新策略"#,
        r#"目前已是最新策略"#,
        r#"The latest strategy is already in use"#,
    ),
    (
        r#"当前投屏目标：{target_name}"#,
        r#"目前投放目標：{target_name}"#,
        r#"Current cast target: {target_name}"#,
    ),
    (
        r#"当前未加载视频，无法截图"#,
        r#"目前未載入影片，無法截圖"#,
        r#"No video loaded; cannot take a screenshot"#,
    ),
    (r#"当前来源"#, r#"目前來源"#, r#"Current source"#),
    (r#"当前清晰度"#, r#"目前畫質"#, r#"Current quality"#),
    (
        r#"当前版本 v{current}"#,
        r#"目前版本 v{current}"#,
        r#"Current version v{current}"#,
    ),
    (
        r#"当前版本 v{}"#,
        r#"目前版本 v{}"#,
        r#"Current version v{}"#,
    ),
    (
        r#"当前生效：{}"#,
        r#"目前生效：{}"#,
        r#"Currently active: {}"#,
    ),
    (
        r#"当前画面 {}P（{} × {}）"#,
        r#"目前畫面 {}P（{} × {}）"#,
        r#"Current frame {}P ({} × {})"#,
    ),
    (
        r#"当前目标：{} · {}"#,
        r#"目前目標：{} · {}"#,
        r#"Current target: {} · {}"#,
    ),
    (
        r#"当前窗口系统不支持透明度设置"#,
        r#"目前視窗系統不支援透明度設定"#,
        r#"The current windowing system does not support transparency"#,
    ),
    (
        r#"当前策略仍在抑制期"#,
        r#"目前策略仍在抑制期"#,
        r#"The current strategy is still in cooldown"#,
    ),
    (
        r#"当前系统不支持全局老板键注册"#,
        r#"目前系統不支援全域老闆鍵註冊"#,
        r#"This system does not support global boss-key registration"#,
    ),
    (
        r#"当前解析语言：{resolved} · 系统区域：{locale}"#,
        r#"目前解析語言：{resolved} · 系統區域：{locale}"#,
        r#"Resolved language: {resolved} · System locale: {locale}"#,
    ),
    (r#"当前：{}"#, r#"目前：{}"#, r#"Current: {}"#),
    (
        r#"当前：{} · {}"#,
        r#"目前：{} · {}"#,
        r#"Current: {} · {}"#,
    ),
    (r#"当日上新"#, r#"當日上新"#, r#"Today's releases"#),
    (
        r#"待同步 {} · 上传中 {}"#,
        r#"待同步 {} · 上傳中 {}"#,
        r#"Pending sync {} · Uploading {}"#,
    ),
    (
        r#"待同步刷新：共同步 {}，失败 {}"#,
        r#"待同步重新整理：共同步 {}，失敗 {}"#,
        r#"Pending sync refresh: {} synced, {} failed"#,
    ),
    (
        r#"待同步队列 {} 条"#,
        r#"待同步佇列 {} 則"#,
        r#"Pending sync queue: {}"#,
    ),
    (
        r#"快捷键冲突：{}"#,
        r#"快速鍵衝突：{}"#,
        r#"Shortcut conflict: {}"#,
    ),
    (
        r#"快捷键已更新为 {key}"#,
        r#"快速鍵已更新為 {key}"#,
        r#"Shortcut updated to {key}"#,
    ),
    (
        r#"忽略一切代理，直接连接。"#,
        r#"忽略所有代理，直接連線。"#,
        r#"Ignore all proxies and connect directly."#,
    ),
    (
        r#"恢复横屏窗口"#,
        r#"恢復橫向視窗"#,
        r#"Restore landscape window"#,
    ),
    (r#"我的点赞 · {}"#, r#"我的按讚 · {}"#, r#"My likes · {}"#),
    (r#"我的评论"#, r#"我的留言"#, r#"My comments"#),
    (
        r#"截图失败：{}"#,
        r#"截圖失敗：{}"#,
        r#"Screenshot failed: {}"#,
    ),
    (
        r#"手动归入分组：{target}"#,
        r#"手動歸入分組：{target}"#,
        r#"Group manually into: {target}"#,
    ),
    (r#"手动归组"#, r#"手動歸組"#, r#"Group manually"#),
    (
        r#"手势导航已解锁"#,
        r#"手勢導覽已解鎖"#,
        r#"Gesture navigation unlocked"#,
    ),
    (
        r#"手势导航已锁定"#,
        r#"手勢導覽已鎖定"#,
        r#"Gesture navigation locked"#,
    ),
    (r#"手机号短信"#, r#"手機號碼簡訊"#, r#"Phone SMS"#),
    (
        r#"扫描目录 {} 个，新增 {}，更新 {}"#,
        r#"掃描目錄 {} 個，新增 {}，更新 {}"#,
        r#"Scanned {} folders, {} added, {} updated"#,
    ),
    (
        r#"扫码已取消，请重新获取二维码"#,
        r#"掃碼已取消，請重新取得 QR 碼"#,
        r#"Scan cancelled. Request a new QR code."#,
    ),
    (
        r#"扫码登录成功"#,
        r#"掃碼登入成功"#,
        r#"QR sign-in succeeded"#,
    ),
    (
        r#"投屏启动失败"#,
        r#"投放啟動失敗"#,
        r#"Failed to start casting"#,
    ),
    (r#"按剧名"#, r#"依劇名"#, r#"By title"#),
    (
        r#"按剧名/链接/ID 查找下一季、上一季或全部季；使用 hg-core 续作与季标题模型。"#,
        r#"依劇名／連結／ID 查找下一季、上一季或全部季；使用 hg-core 續作與季標題模型。"#,
        r#"Find the next, previous, or all seasons by title, link, or ID using the hg-core sequel and season-title model."#,
    ),
    (r#"按季分组"#, r#"依季分組"#, r#"Group by season"#),
    (
        r#"按月查看短剧上线日期，点击日期筛选当日上新。"#,
        r#"按月查看短劇上線日期，點擊日期篩選當日上新。"#,
        r#"View release dates by month. Click a date to filter that day's releases."#,
    ),
    (r#"按系列分组"#, r#"依系列分組"#, r#"Group by series"#),
    (
        r#"按系统区域自动选择简体中文、繁體中文或 English"#,
        r#"依系統區域自動選擇簡體中文、繁體中文或 English"#,
        r#"Automatically choose Simplified Chinese, Traditional Chinese, or English from the system locale"#,
    ),
    (
        r#"排行榜与随机推荐双视图，支持来源、通道切换与刷新。"#,
        r#"排行榜與隨機推薦雙檢視，支援來源、通道切換與重新整理。"#,
        r#"Rankings and random recommendations, with source and route switching and refresh."#,
    ),
    (r#"排队"#, r#"排隊"#, r#"Queued"#),
    (r#"排队 {}"#, r#"排隊 {}"#, r#"Queued {}"#),
    (r#"探测失败"#, r#"探測失敗"#, r#"Probe failed"#),
    (
        r#"探测结果解析失败：{e}"#,
        r#"探測結果解析失敗：{e}"#,
        r#"Failed to parse probe result: {e}"#,
    ),
    (
        r#"接口与下载读取启动环境代理；浏览器使用系统代理。"#,
        r#"介面與下載讀取啟動環境代理；瀏覽器使用系統代理。"#,
        r#"API and downloads use the startup environment proxy; the browser uses the system proxy."#,
    ),
    (
        r#"提交下载失败：{}"#,
        r#"提交下載失敗：{}"#,
        r#"Failed to submit download: {}"#,
    ),
    (
        r#"提交下载（{} 集）"#,
        r#"提交下載（{} 集）"#,
        r#"Download ({} episodes)"#,
    ),
    (r#"提示"#, r#"提示"#, r#"Notice"#),
    (r#"提示：{w}"#, r#"提示：{w}"#, r#"Notice: {w}"#),
    (r#"提示：{}"#, r#"提示：{}"#, r#"Notice: {}"#),
    (r#"搜索结果"#, r#"搜尋結果"#, r#"Search results"#),
    (r#"搜索联想"#, r#"搜尋建議"#, r#"Search suggestions"#),
    (
        r#"播完删除 关"#,
        r#"播完刪除 關"#,
        r#"Delete after playing Off"#,
    ),
    (
        r#"播完删除 开"#,
        r#"播完刪除 開"#,
        r#"Delete after playing On"#,
    ),
    (
        r#"播放中 · 防休眠已启用"#,
        r#"播放中 · 防休眠已啟用"#,
        r#"Playing · Sleep prevention enabled"#,
    ),
    (r#"播放失败"#, r#"播放失敗"#, r#"Playback failed"#),
    (
        r#"播放失败：{err}"#,
        r#"播放失敗：{err}"#,
        r#"Playback failed: {err}"#,
    ),
    (
        r#"播放失败：{e}"#,
        r#"播放失敗：{e}"#,
        r#"Playback failed: {e}"#,
    ),
    (
        r#"播放时自动防休眠"#,
        r#"播放時自動防休眠"#,
        r#"Prevent sleep during playback"#,
    ),
    (r#"操作失败"#, r#"操作失敗"#, r#"Action failed"#),
    (r#"操作完成"#, r#"操作完成"#, r#"Action completed"#),
    (
        r#"操作完成（{count}）"#,
        r#"操作完成（{count}）"#,
        r#"Action completed ({count})"#,
    ),
    (r#"操作已完成"#, r#"操作已完成"#, r#"Action completed"#),
    (
        r#"支持关键词/链接/剧集 ID、来源切换、选集范围（如 1-30）、清晰度与导出选项。"#,
        r#"支援關鍵字／連結／劇集 ID、來源切換、選集範圍（如 1-30）、畫質與匯出選項。"#,
        r#"Supports keywords, links, episode IDs, source switching, episode ranges (e.g. 1-30), quality, and export options."#,
    ),
    (
        r#"支持长按重复"#,
        r#"支援長按重複"#,
        r#"Supports press-and-hold repeat"#,
    ),
    (r#"收藏失败"#, r#"收藏失敗"#, r#"Favorite failed"#),
    (r#"收藏夹已创建"#, r#"收藏夾已建立"#, r#"Folder created"#),
    (r#"收藏夹已删除"#, r#"收藏夾已刪除"#, r#"Folder deleted"#),
    (
        r#"收藏夹已改名"#,
        r#"收藏夾已重新命名"#,
        r#"Folder renamed"#,
    ),
    (
        r#"收藏时间 {} · 收藏夹：{}"#,
        r#"收藏時間 {} · 收藏夾：{}"#,
        r#"Favorited {} · Folder: {}"#,
    ),
    (
        r#"收藏记录不存在"#,
        r#"收藏記錄不存在"#,
        r#"Favorite record not found"#,
    ),
    (r#"收起筛选"#, r#"收合篩選"#, r#"Hide filters"#),
    (r#"收起评论"#, r#"收合留言"#, r#"Hide comments"#),
    (r#"数据目录：{}"#, r#"資料目錄：{}"#, r#"Data folder: {}"#),
    (r#"文件"#, r#"檔案"#, r#"File"#),
    (
        r#"文件不存在：{path}"#,
        r#"檔案不存在：{path}"#,
        r#"File not found: {path}"#,
    ),
    (r#"文件夹"#, r#"資料夾"#, r#"Folder"#),
    (r#"文件夹不存在"#, r#"資料夾不存在"#, r#"Folder not found"#),
    (
        r#"文件没有可解码的视频轨"#,
        r#"檔案沒有可解碼的影片軌"#,
        r#"File has no decodable video track"#,
    ),
    (r#"新"#, r#"新"#, r#"New"#),
    (r#"新建合并任务"#, r#"建立合併任務"#, r#"Create merge task"#),
    (
        r#"新设备 {rotations}"#,
        r#"新裝置 {rotations}"#,
        r#"New device {rotations}"#,
    ),
    (
        r#"无效样例：{}"#,
        r#"無效範例：{}"#,
        r#"Invalid sample: {}"#,
    ),
    (r#"无新增续作"#, r#"無新增續作"#, r#"No new sequels"#),
    (
        r#"无法写入媒体缓存：{e}"#,
        r#"無法寫入媒體快取：{e}"#,
        r#"Cannot write media cache: {e}"#,
    ),
    (
        r#"无法创建下载线程"#,
        r#"無法建立下載執行緒"#,
        r#"Cannot create download thread"#,
    ),
    (
        r#"无法创建合并线程"#,
        r#"無法建立合併執行緒"#,
        r#"Cannot create merge thread"#,
    ),
    (
        r#"无法创建媒体缓存目录：{e}"#,
        r#"無法建立媒體快取目錄：{e}"#,
        r#"Cannot create media cache folder: {e}"#,
    ),
    (
        r#"无法加载 X11：{e}"#,
        r#"無法載入 X11：{e}"#,
        r#"Cannot load X11: {e}"#,
    ),
    (
        r#"无法启动 ffmpeg 截图：{e}"#,
        r#"無法啟動 ffmpeg 截圖：{e}"#,
        r#"Cannot start ffmpeg screenshot: {e}"#,
    ),
    (
        r#"无法启动 ffmpeg：{e}"#,
        r#"無法啟動 ffmpeg：{e}"#,
        r#"Cannot start ffmpeg: {e}"#,
    ),
    (
        r#"无法启动 ffprobe：{e}"#,
        r#"無法啟動 ffprobe：{e}"#,
        r#"Cannot start ffprobe: {e}"#,
    ),
    (
        r#"无法启动视频流解码（ffmpeg）：{e}"#,
        r#"無法啟動影片串流解碼（ffmpeg）：{e}"#,
        r#"Cannot start video stream decoding (ffmpeg): {e}"#,
    ),
    (
        r#"无法启动音频回退线程：{e}"#,
        r#"無法啟動音訊回退執行緒：{e}"#,
        r#"Cannot start audio fallback thread: {e}"#,
    ),
    (
        r#"无法获取 macOS 窗口"#,
        r#"無法取得 macOS 視窗"#,
        r#"Cannot get macOS window"#,
    ),
    (
        r#"无法获取原生窗口句柄：{e}"#,
        r#"無法取得原生視窗控制代碼：{e}"#,
        r#"Cannot get native window handle: {e}"#,
    ),
    (
        r#"无法读取 ffmpeg 视频流"#,
        r#"無法讀取 ffmpeg 影片串流"#,
        r#"Cannot read ffmpeg video stream"#,
    ),
    (r#"日"#, r#"日"#, r#"Sun"#),
    (r#"是"#, r#"是"#, r#"Yes"#),
    (r#"普通"#, r#"一般"#, r#"Normal"#),
    (
        r#"暂无相似推荐"#,
        r#"暫無相似推薦"#,
        r#"No similar recommendations yet"#,
    ),
    (
        r#"更新信息格式无效"#,
        r#"更新資訊格式無效"#,
        r#"Invalid update info format"#,
    ),
    (
        r#"更新包校验失败，请重试"#,
        r#"更新包校驗失敗，請重試"#,
        r#"Update package verification failed. Please try again."#,
    ),
    (
        r#"更新尚未下载完成"#,
        r#"更新尚未下載完成"#,
        r#"Update has not finished downloading"#,
    ),
    (
        r#"更新操作失败"#,
        r#"更新操作失敗"#,
        r#"Update action failed"#,
    ),
    (r#"更新错误：{}"#, r#"更新錯誤：{}"#, r#"Update error: {}"#),
    (r#"最新"#, r#"最新"#, r#"Latest"#),
    (r#"最早收藏"#, r#"最早收藏"#, r#"Oldest favorited"#),
    (
        r#"最近截图：{}"#,
        r#"最近截圖：{}"#,
        r#"Recent screenshot: {}"#,
    ),
    (r#"服务可用"#, r#"服務可用"#, r#"Service available"#),
    (r#"未加载"#, r#"未載入"#, r#"Not loaded"#),
    (
        r#"未发现下一季"#,
        r#"未發現下一季"#,
        r#"No next season found"#,
    ),
    (
        r#"未发现可用的 DLNA 设备"#,
        r#"未發現可用的 DLNA 裝置"#,
        r#"No available DLNA devices found"#,
    ),
    (
        r#"未取得可播放的在线片源"#,
        r#"未取得可播放的線上片源"#,
        r#"No playable online source available"#,
    ),
    (
        r#"未取得可播放的片源"#,
        r#"未取得可播放的片源"#,
        r#"No playable source available"#,
    ),
    (r#"未启用"#, r#"未啟用"#, r#"Not enabled"#),
    (r#"未命名短剧"#, r#"未命名短劇"#, r#"Untitled series"#),
    (r#"未开始"#, r#"未開始"#, r#"Not started"#),
    (
        r#"未找到同系列的其他季"#,
        r#"未找到同系列的其他季"#,
        r#"No other seasons found for this series"#,
    ),
    (
        r#"未找到短剧档案"#,
        r#"未找到短劇檔案"#,
        r#"Series profile not found"#,
    ),
    (
        r#"未找到第 {idx} 集分集信息，请重新打开剧集"#,
        r#"未找到第 {idx} 集分集資訊，請重新開啟劇集"#,
        r#"Episode {idx} info not found. Reopen the series."#,
    ),
    (
        r#"未找到该剧档案，请先打开剧集"#,
        r#"未找到該劇檔案，請先開啟劇集"#,
        r#"Series profile not found. Open the series first."#,
    ),
    (
        r#"未找到该剧，请检查剧名、链接或剧集 ID"#,
        r#"未找到該劇，請檢查劇名、連結或劇集 ID"#,
        r#"Series not found. Check the title, link, or episode ID."#,
    ),
    (
        r#"未找到这部剧，请检查链接、剧名或剧集 ID"#,
        r#"未找到這部劇，請檢查連結、劇名或劇集 ID"#,
        r#"Series not found. Check the link, title, or episode ID."#,
    ),
    (
        r#"未检测到（需安装 ffmpeg）"#,
        r#"未偵測到（需安裝 ffmpeg）"#,
        r#"Not detected (install ffmpeg)"#,
    ),
    (
        r#"未看 {unread} 集"#,
        r#"未看 {unread} 集"#,
        r#"{unread} unwatched"#,
    ),
    (
        r#"未知下载操作：{op}"#,
        r#"未知下載操作：{op}"#,
        r#"Unknown download action: {op}"#,
    ),
    (
        r#"未知代理操作：{op}"#,
        r#"未知代理操作：{op}"#,
        r#"Unknown proxy action: {op}"#,
    ),
    (
        r#"未知公告操作：{op}"#,
        r#"未知公告操作：{op}"#,
        r#"Unknown announcement action: {op}"#,
    ),
    (
        r#"未知取源操作：{op}"#,
        r#"未知取源操作：{op}"#,
        r#"Unknown source action: {op}"#,
    ),
    (
        r#"未知合并操作：{op}"#,
        r#"未知合併操作：{op}"#,
        r#"Unknown merge action: {op}"#,
    ),
    (
        r#"未知更新操作：{op}"#,
        r#"未知更新操作：{op}"#,
        r#"Unknown update action: {op}"#,
    ),
    (
        r#"未知本机收藏操作：{op}"#,
        r#"未知本機收藏操作：{op}"#,
        r#"Unknown local favorite action: {op}"#,
    ),
    (
        r#"未知桌面操作：{op}"#,
        r#"未知桌面操作：{op}"#,
        r#"Unknown desktop action: {op}"#,
    ),
    (
        r#"未知渲染错误"#,
        r#"未知渲染錯誤"#,
        r#"Unknown rendering error"#,
    ),
    (
        r#"未知自定义源操作：{op}"#,
        r#"未知自訂源操作：{op}"#,
        r#"Unknown custom source action: {op}"#,
    ),
    (
        r#"未知观看记录操作：{op}"#,
        r#"未知觀看記錄操作：{op}"#,
        r#"Unknown watch history action: {op}"#,
    ),
    (
        r#"未知诊断操作：{op}"#,
        r#"未知診斷操作：{op}"#,
        r#"Unknown diagnostic action: {op}"#,
    ),
    (
        r#"未知账号操作：{op}"#,
        r#"未知帳號操作：{op}"#,
        r#"Unknown account action: {op}"#,
    ),
    (r#"未选择"#, r#"未選擇"#, r#"Not selected"#),
    (r#"未选择剧集"#, r#"未選擇劇集"#, r#"No episode selected"#),
    (r#"未选择目录"#, r#"未選擇目錄"#, r#"No folder selected"#),
    (
        r#"本剧正在整理到 NAS，请等待本次提交完成"#,
        r#"本劇正在整理到 NAS，請等待本次提交完成"#,
        r#"This series is being organized on NAS. Wait for the current submission to finish."#,
    ),
    (
        r#"本地媒体文件不存在：{path}"#,
        r#"本機媒體檔案不存在：{path}"#,
        r#"Local media file not found: {path}"#,
    ),
    (
        r#"本地播放请到「我的剧库」选择 {}；当前任务文件：{}"#,
        r#"本機播放請到「我的劇庫」選擇 {}；目前任務檔案：{}"#,
        r#"For local playback, select {} in My Library. Current task file: {}"#,
    ),
    (r#"本地文件"#, r#"本機檔案"#, r#"Local file"#),
    (r#"本地视频"#, r#"本機影片"#, r#"Local video"#),
    (
        r#"本地视频文件（ffmpeg 适配器）"#,
        r#"本機影片檔案（ffmpeg 轉接器）"#,
        r#"Local video file (ffmpeg adapter)"#,
    ),
    (
        r#"本机收藏已更新"#,
        r#"本機收藏已更新"#,
        r#"Local favorites updated"#,
    ),
    (r#"本机预约"#, r#"本機預約"#, r#"Local reservations"#),
    (r#"本版本"#, r#"本版本"#, r#"This version"#),
    (
        r#"本集点赞失败"#,
        r#"本集按讚失敗"#,
        r#"Failed to like episode"#,
    ),
    (
        r#"本集评论 · {}"#,
        r#"本集留言 · {}"#,
        r#"Episode comments · {}"#,
    ),
    (
        r#"本集评论 · {} 条"#,
        r#"本集留言 · {} 則"#,
        r#"Episode comments · {}"#,
    ),
    (
        r#"本集评论 · {} 条（episode: {}）"#,
        r#"本集留言 · {} 則（episode: {}）"#,
        r#"Episode comments · {} (episode: {})"#,
    ),
    (
        r#"本集评论已发布"#,
        r#"本集留言已發佈"#,
        r#"Episode comment posted"#,
    ),
    (r#"本页全选"#, r#"本頁全選"#, r#"Select all on page"#),
    (r#"来源 {}"#, r#"來源 {}"#, r#"Source {}"#),
    (
        r#"来源包操作失败"#,
        r#"來源包操作失敗"#,
        r#"Source pack action failed"#,
    ),
    (
        r#"来源包错误：{}"#,
        r#"來源包錯誤：{}"#,
        r#"Source pack error: {}"#,
    ),
    (
        r#"查找完成（{}）"#,
        r#"查找完成（{}）"#,
        r#"Search completed ({})"#,
    ),
    (
        r#"查找结果 · {} 部"#,
        r#"查找結果 · {} 部"#,
        r#"Search results · {} series"#,
    ),
    (r#"查看评论"#, r#"查看留言"#, r#"View comments"#),
    (
        r#"校验文件中未找到便携版摘要"#,
        r#"校驗檔案中未找到可攜版摘要"#,
        r#"Portable build checksum not found in the checksum file"#,
    ),
    (r#"检查分集"#, r#"檢查分集"#, r#"Check episodes"#),
    (r#"检查失败"#, r#"檢查失敗"#, r#"Check failed"#),
    (
        r#"检查提示：{check_err}"#,
        r#"檢查提示：{check_err}"#,
        r#"Check notice: {check_err}"#,
    ),
    (r#"检查时间：{}"#, r#"檢查時間：{}"#, r#"Checked at: {}"#),
    (
        r#"检查更新失败（HTTP {}）"#,
        r#"檢查更新失敗（HTTP {}）"#,
        r#"Update check failed (HTTP {})"#,
    ),
    (r#"榜 · "#, r#"榜 · "#, r#"Charts · "#),
    (
        r#"模式 {} · 解析地址 {}"#,
        r#"模式 {} · 解析位址 {}"#,
        r#"Mode {} · Resolved address {}"#,
    ),
    (
        r#"模拟页面渲染异常（错误边界测试）"#,
        r#"模擬頁面渲染異常（錯誤邊界測試）"#,
        r#"Simulate page render error (error boundary test)"#,
    ),
    (r#"正在加载…"#, r#"正在載入…"#, r#"Loading…"#),
    (r#"正在加载媒体…"#, r#"正在載入媒體…"#, r#"Loading media…"#),
    (
        r#"正在加载第 {} / {} 部…"#,
        r#"正在載入第 {} / {} 部…"#,
        r#"Loading item {} / {}…"#,
    ),
    (r#"正在投屏到 {}"#, r#"正在投放到 {}"#, r#"Casting to {}"#),
    (r#"正在播放 · {}×"#, r#"正在播放 · {}×"#, r#"Playing · {}×"#),
    (
        r#"正在编辑已有自定义源，保存后将更新"#,
        r#"正在編輯既有自訂源，儲存後將更新"#,
        r#"Editing an existing custom source. Saving will update it."#,
    ),
    (r#"正常"#, r#"正常"#, r#"OK"#),
    (r#"正文"#, r#"內容"#, r#"Body"#),
    (
        r#"没有可投屏的本地文件或片源"#,
        r#"沒有可投放的本機檔案或片源"#,
        r#"No local file or source available to cast"#,
    ),
    (
        r#"没有要删除的任务"#,
        r#"沒有要刪除的任務"#,
        r#"No tasks to delete"#,
    ),
    (
        r#"流代理统计：活动 {} · 已发送 {} · Range 请求 {} · 缓存 {} 项/{}"#,
        r#"串流代理統計：活動 {} · 已傳送 {} · Range 請求 {} · 快取 {} 項/{}"#,
        r#"Stream proxy stats: Active {} · Sent {} · Range requests {} · Cache {} items/{}"#,
    ),
    (r#"测试失败："#, r#"測試失敗："#, r#"Test failed: "#),
    (r#"测试失败：{}"#, r#"測試失敗：{}"#, r#"Test failed: {}"#),
    (r#"测试成功："#, r#"測試成功："#, r#"Test succeeded: "#),
    (
        r#"测试通过：via {} · {}ms · {}"#,
        r#"測試通過：via {} · {}ms · {}"#,
        r#"Test passed: via {} · {}ms · {}"#,
    ),
    (
        r#"海报大小已切换为 {}"#,
        r#"海報大小已切換為 {}"#,
        r#"Poster size switched to {}"#,
    ),
    (r#"消息"#, r#"訊息"#, r#"Messages"#),
    (
        r#"消息 · 未读 {}"#,
        r#"訊息 · 未讀 {}"#,
        r#"Messages · {} unread"#,
    ),
    (r#"清理失败"#, r#"清理失敗"#, r#"Cleanup failed"#),
    (
        r#"清理完成，共移除 {} 条"#,
        r#"清理完成，共移除 {} 則"#,
        r#"Cleanup completed; {} records removed"#,
    ),
    (
        r#"清理有更高季的旧季记录"#,
        r#"清理有更高季的舊季記錄"#,
        r#"Remove older-season records when a higher season exists"#,
    ),
    (
        r#"清理观看记录"#,
        r#"清理觀看記錄"#,
        r#"Clean up watch history"#,
    ),
    (
        r#"清空全部观看记录"#,
        r#"清空全部觀看記錄"#,
        r#"Clear all watch history"#,
    ),
    (
        r#"清除全部已下载内容"#,
        r#"清除全部已下載內容"#,
        r#"Clear all downloaded content"#,
    ),
    (
        r#"清除已完成任务"#,
        r#"清除已完成任務"#,
        r#"Clear completed tasks"#,
    ),
    (r#"滚动"#, r#"捲動"#, r#"Scroll"#),
    (r#"热播排行"#, r#"熱播排行"#, r#"Trending"#),
    (r#"版本 {}"#, r#"版本 {}"#, r#"Version {}"#),
    (
        r#"版本 {} · 平台 {} · 后端 {}"#,
        r#"版本 {} · 平台 {} · 後端 {}"#,
        r#"Version {} · Platform {} · Backend {}"#,
    ),
    (r#"珊瑚红"#, r#"珊瑚紅"#, r#"Coral red"#),
    (r#"画布"#, r#"畫布"#, r#"Canvas"#),
    (r#"画质"#, r#"畫質"#, r#"Quality"#),
    (
        r#"画质 {qlabel}"#,
        r#"畫質 {qlabel}"#,
        r#"Quality {qlabel}"#,
    ),
    (
        r#"画质已切换：{}"#,
        r#"畫質已切換：{}"#,
        r#"Quality switched: {}"#,
    ),
    (
        r#"画面抽取失败：{err}"#,
        r#"畫面擷取失敗：{err}"#,
        r#"Frame extraction failed: {err}"#,
    ),
    (r#"画面模式：{}"#, r#"畫面模式：{}"#, r#"Picture mode: {}"#),
    (r#"界面"#, r#"介面"#, r#"Interface"#),
    (
        r#"界面缩放已调整为 {zoom:.2}×"#,
        r#"介面縮放已調整為 {zoom:.2}×"#,
        r#"Interface zoom set to {zoom:.2}×"#,
    ),
    (
        r#"登录 ID：{} · 有效期 {} 秒"#,
        r#"登入 ID：{} · 有效期 {} 秒"#,
        r#"Login ID: {} · Valid for {}s"#,
    ),
    (
        r#"登录、观看记录、官方收藏夹、点赞、预约、消息与社区/创作者互动。"#,
        r#"登入、觀看記錄、官方收藏夾、按讚、預約、訊息與社群／創作者互動。"#,
        r#"Sign-in, watch history, official favorites, likes, reservations, messages, and community/creator interactions."#,
    ),
    (r#"登录失败"#, r#"登入失敗"#, r#"Sign-in failed"#),
    (
        r#"登录态无效"#,
        r#"登入狀態無效"#,
        r#"Sign-in session invalid"#,
    ),
    (r#"目录"#, r#"目錄"#, r#"Folder"#),
    (
        r#"目录连接成功，返回 {} 部。"#,
        r#"目錄連線成功，回傳 {} 部。"#,
        r#"Folder connection succeeded; {} series returned."#,
    ),
    (r#"目标号码：{}"#, r#"目標號碼：{}"#, r#"Target number: {}"#),
    (r#"相似 {}"#, r#"相似 {}"#, r#"Similar {}"#),
    (
        r#"短信登录成功"#,
        r#"簡訊登入成功"#,
        r#"SMS sign-in succeeded"#,
    ),
    (r#"短剧列表"#, r#"短劇列表"#, r#"Series list"#),
    (r#"确认"#, r#"確認"#, r#"Confirm"#),
    (r#"确认失败"#, r#"確認失敗"#, r#"Confirm failed"#),
    (
        r#"社区与创作者"#,
        r#"社群與創作者"#,
        r#"Community & creators"#,
    ),
    (
        r#"禁用来源已保存"#,
        r#"停用來源已儲存"#,
        r#"Disabled sources saved"#,
    ),
    (
        r#"离线模式下无法获取片源"#,
        r#"離線模式下無法取得片源"#,
        r#"Cannot get sources in offline mode"#,
    ),
    (
        r#"离线模式下无法访问在线片源"#,
        r#"離線模式下無法存取線上片源"#,
        r#"Cannot access online sources in offline mode"#,
    ),
    (r#"移动失败"#, r#"移動失敗"#, r#"Move failed"#),
    (
        r#"竖屏贴合窗口"#,
        r#"直式貼合視窗"#,
        r#"Fit vertical window"#,
    ),
    (
        r#"第 {ep}/{total} 集 · {} · 更新于 {}"#,
        r#"第 {ep}/{total} 集 · {} · 更新於 {}"#,
        r#"Episode {ep}/{total} · {} · Updated {}"#,
    ),
    (
        r#"第 {idx} 集实际为 {q}P"#,
        r#"第 {idx} 集實際為 {q}P"#,
        r#"Episode {idx} is actually {q}P"#,
    ),
    (
        r#"第 {season} 季"#,
        r#"第 {season} 季"#,
        r#"Season {season}"#,
    ),
    (
        r#"第 {season} 季 · {}"#,
        r#"第 {season} 季 · {}"#,
        r#"Season {season} · {}"#,
    ),
    (r#"第 {} 集"#, r#"第 {} 集"#, r#"Episode {}"#),
    (r#"第 {} 集 · {}"#, r#"第 {} 集 · {}"#, r#"Episode {} · {}"#),
    (
        r#"第 {} 集目标目录已有无法确认的同名视频，已跳过"#,
        r#"第 {} 集目標目錄已有無法確認的同名影片，已略過"#,
        r#"Episode {} skipped: the target folder has a same-named video that cannot be verified"#,
    ),
    (
        r#"第 {} 集视频信息读取失败，无法确认是否达到 1080P；请选择快速合并或兼容合并。"#,
        r#"第 {} 集影片資訊讀取失敗，無法確認是否達到 1080P；請選擇快速合併或相容合併。"#,
        r#"Failed to read video info for episode {}. Cannot verify 1080P; choose quick merge or compatible merge."#,
    ),
    (
        r#"第 {} 页 · 共 {} 部"#,
        r#"第 {} 頁 · 共 {} 部"#,
        r#"Page {} · {} series"#,
    ),
    (r#"第 {}/{} 部"#, r#"第 {}/{} 部"#, r#"Item {}/{}"#),
    (
        r#"第 {}/{} 集 · {}"#,
        r#"第 {}/{} 集 · {}"#,
        r#"Episode {}/{} · {}"#,
    ),
    (
        r#"等待扫码确认…"#,
        r#"等待掃碼確認…"#,
        r#"Waiting for QR confirmation…"#,
    ),
    (r#"等待播放"#, r#"等待播放"#, r#"Ready to play"#),
    (
        r#"等待播放：加载视频后显示解码画面"#,
        r#"等待播放：載入影片後顯示解碼畫面"#,
        r#"Ready to play: load a video to show the decoded frame"#,
    ),
    (
        r#"筛选后 {} 条 · 第 {}/{} 页 · 已跨页选择 {} 条"#,
        r#"篩選後 {} 則 · 第 {}/{} 頁 · 已跨頁選擇 {} 則"#,
        r#"{} results · Page {}/{} · {} selected across pages"#,
    ),
    (
        r#"签发 {} · 上次检查 {}"#,
        r#"簽發 {} · 上次檢查 {}"#,
        r#"Signed {} · Last checked {}"#,
    ),
    (r#"简体中文"#, r#"簡體中文"#, r#"Simplified Chinese"#),
    (
        r#"粉丝 {} · 关注 {} · 获赞 {}"#,
        r#"粉絲 {} · 追蹤 {} · 獲讚 {}"#,
        r#"Followers {} · Following {} · Likes received {}"#,
    ),
    (r#"粘贴列表"#, r#"貼上列表"#, r#"Paste list"#),
    (
        r#"系列分组 · {}"#,
        r#"系列分組 · {}"#,
        r#"Series groups · {}"#,
    ),
    (
        r#"系列分组：{}（{} 部）"#,
        r#"系列分組：{}（{} 部）"#,
        r#"Series group: {} ({} series)"#,
    ),
    (r#"系统"#, r#"系統"#, r#"System"#),
    (r#"系统/预约"#, r#"系統／預約"#, r#"System / reservations"#),
    (r#"系统原生 PiP"#, r#"系統原生 PiP"#, r#"System native PiP"#),
    (r#"紧急"#, r#"緊急"#, r#"Urgent"#),
    (
        r#"繁體中文語系與 macOS 多語系名稱"#,
        r#"繁體中文語系與 macOS 多語系名稱"#,
        r#"Traditional Chinese locale and macOS localized name"#,
    ),
    (
        r#"繁體中文（台灣）"#,
        r#"繁體中文（台灣）"#,
        r#"Traditional Chinese (Taiwan)"#,
    ),
    (
        r#"红果短剧截图"#,
        r#"紅果短劇截圖"#,
        r#"Hongguo Drama screenshot"#,
    ),
    (r#"统一 H.264"#, r#"統一 H.264"#, r#"Force H.264"#),
    (r#"统一 HEVC"#, r#"統一 HEVC"#, r#"Force HEVC"#),
    (
        r#"继续播放 · 第{resume_ep}集"#,
        r#"繼續播放 · 第{resume_ep}集"#,
        r#"Resume · Episode {resume_ep}"#,
    ),
    (
        r#"继续播放 · 第{target}集"#,
        r#"繼續播放 · 第{target}集"#,
        r#"Resume · Episode {target}"#,
    ),
    (r#"续作 {}"#, r#"續作 {}"#, r#"Sequel {}"#),
    (r#"综合"#, r#"綜合"#, r#"All"#),
    (r#"缓冲中…"#, r#"緩衝中…"#, r#"Buffering…"#),
    (r#"缓存"#, r#"快取"#, r#"Cache"#),
    (
        r#"缓存 {} 集 · {} · 本地文件 {}"#,
        r#"快取 {} 集 · {} · 本機檔案 {}"#,
        r#"Cached {} episodes · {} · {} local files"#,
    ),
    (
        r#"缓存 {} 项 · {}"#,
        r#"快取 {} 項 · {}"#,
        r#"Cache: {} items · {}"#,
    ),
    (
        r#"缓存下集 关"#,
        r#"快取下集 關"#,
        r#"Cache next episode Off"#,
    ),
    (
        r#"缓存下集 开"#,
        r#"快取下集 開"#,
        r#"Cache next episode On"#,
    ),
    (r#"缓存目录"#, r#"快取目錄"#, r#"Cache folder"#),
    (r#"网络"#, r#"網路"#, r#"Network"#),
    (
        r#"网页 Cookie / 登录态"#,
        r#"網頁 Cookie／登入狀態"#,
        r#"Web Cookie / session"#,
    ),
    (
        r#"网页登录态登录成功"#,
        r#"網頁登入狀態登入成功"#,
        r#"Web session sign-in succeeded"#,
    ),
    (r#"自动取源 关闭"#, r#"自動取源 關閉"#, r#"Auto source Off"#),
    (r#"自动取源 开启"#, r#"自動取源 開啟"#, r#"Auto source On"#),
    (
        r#"自动检测更新已关闭，可在设置中开启后保存。"#,
        r#"自動偵測更新已關閉，可在設定中開啟後儲存。"#,
        r#"Automatic update checks are off. Enable and save them in Settings."#,
    ),
    (
        r#"自动连播下一集"#,
        r#"自動連播下一集"#,
        r#"Auto-play next episode"#,
    ),
    (r#"自动连播已{}"#, r#"自動連播已{}"#, r#"Auto-play {}"#),
    (
        r#"自定义悬浮窗"#,
        r#"自訂浮動視窗"#,
        r#"Custom floating window"#,
    ),
    (
        r#"自定义源已保存并同步到设置"#,
        r#"自訂源已儲存並同步到設定"#,
        r#"Custom sources saved and synced to settings"#,
    ),
    (
        r#"自定义源已删除"#,
        r#"自訂源已刪除"#,
        r#"Custom source deleted"#,
    ),
    (
        r#"自定义源批量导入 / 订阅"#,
        r#"自訂源批次匯入／訂閱"#,
        r#"Batch import / subscribe custom sources"#,
    ),
    (r#"舞台模式"#, r#"舞台模式"#, r#"Stage mode"#),
    (
        r#"获取二维码失败"#,
        r#"取得 QR 碼失敗"#,
        r#"Failed to get QR code"#,
    ),
    (r#"表面"#, r#"表面"#, r#"Surface"#),
    (r#"观众"#, r#"觀眾"#, r#"Viewers"#),
    (
        r#"观看记录为空"#,
        r#"觀看記錄為空"#,
        r#"Watch history is empty"#,
    ),
    (
        r#"观看进度同步已关闭"#,
        r#"觀看進度同步已關閉"#,
        r#"Watch progress sync off"#,
    ),
    (
        r#"观看进度同步已开启"#,
        r#"觀看進度同步已開啟"#,
        r#"Watch progress sync on"#,
    ),
    (
        r#"视频取帧失败：{}"#,
        r#"影片擷取畫面失敗：{}"#,
        r#"Video frame capture failed: {}"#,
    ),
    (
        r#"视频取帧数据不完整（{} / {} 字节）"#,
        r#"影片擷取畫面資料不完整（{} / {} 位元組）"#,
        r#"Incomplete video frame data ({} / {} bytes)"#,
    ),
    (
        r#"视频封装失败：{}"#,
        r#"影片封裝失敗：{}"#,
        r#"Video muxing failed: {}"#,
    ),
    (
        r#"视频转换后没有生成有效 MP4"#,
        r#"影片轉換後沒有產生有效 MP4"#,
        r#"Conversion did not produce a valid MP4"#,
    ),
    (r#"解析失败"#, r#"解析失敗"#, r#"Parsing failed"#),
    (r#"解锁"#, r#"解鎖"#, r#"Unlock"#),
    (r#"解锁手势"#, r#"解鎖手勢"#, r#"Unlock gestures"#),
    (r#"警告"#, r#"警告"#, r#"Warning"#),
    (r#"设备"#, r#"裝置"#, r#"Device"#),
    (
        r#"设备指纹已轮换：{}"#,
        r#"裝置指紋已輪替：{}"#,
        r#"Device fingerprint rotated: {}"#,
    ),
    (r#"设置 · {}"#, r#"設定 · {}"#, r#"Settings · {}"#),
    (
        r#"设置窗口透明度失败"#,
        r#"設定視窗透明度失敗"#,
        r#"Failed to set window opacity"#,
    ),
    (
        r#"评分 {:.1}（{}人）"#,
        r#"評分 {:.1}（{}人）"#,
        r#"Rating {:.1} ({} ratings)"#,
    ),
    (r#"评论 {}"#, r#"留言 {}"#, r#"Comments {}"#),
    (r#"评论 · {} 条"#, r#"留言 · {} 則"#, r#"Comments · {}"#),
    (r#"评论/回复"#, r#"留言／回覆"#, r#"Comments / replies"#),
    (
        r#"评论/回复已发布"#,
        r#"留言／回覆已發佈"#,
        r#"Comment/reply posted"#,
    ),
    (
        r#"评论加载失败：{err}"#,
        r#"留言載入失敗：{err}"#,
        r#"Failed to load comments: {err}"#,
    ),
    (r#"评论已发布"#, r#"留言已發佈"#, r#"Comment posted"#),
    (r#"诊断"#, r#"診斷"#, r#"Diagnostics"#),
    (
        r#"诊断操作失败"#,
        r#"診斷操作失敗"#,
        r#"Diagnostic action failed"#,
    ),
    (
        r#"诊断操作完成"#,
        r#"診斷操作完成"#,
        r#"Diagnostic action completed"#,
    ),
    (
        r#"诊断状态已刷新"#,
        r#"診斷狀態已重新整理"#,
        r#"Diagnostic status refreshed"#,
    ),
    (
        r#"该剧分集缺少播放标识"#,
        r#"該劇分集缺少播放識別"#,
        r#"Episodes for this series are missing playback IDs"#,
    ),
    (
        r#"该剧暂无分集信息"#,
        r#"該劇暫無分集資訊"#,
        r#"No episode info available for this series"#,
    ),
    (
        r#"该剧正在合并，请完成或取消合并后再清理"#,
        r#"該劇正在合併，請完成或取消合併後再清理"#,
        r#"This series is being merged. Finish or cancel the merge before cleanup."#,
    ),
    (
        r#"该剧还没有已下载完成的分集"#,
        r#"該劇還沒有已下載完成的分集"#,
        r#"This series has no completed downloaded episodes yet"#,
    ),
    (
        r#"请使用手机红果 App 扫描并确认"#,
        r#"請使用手機紅果 App 掃描並確認"#,
        r#"Scan and confirm with the Hongguo mobile app"#,
    ),
    (
        r#"请先取消合并，再移除记录"#,
        r#"請先取消合併，再移除記錄"#,
        r#"Cancel the merge before removing the record"#,
    ),
    (
        r#"请先在收藏夹管理或下拉中选择目标收藏夹"#,
        r#"請先在收藏夾管理或下拉選單中選擇目標收藏夾"#,
        r#"Choose a target folder in Favorites management or from the dropdown first"#,
    ),
    (
        r#"请先检查更新"#,
        r#"請先檢查更新"#,
        r#"Check for updates first"#,
    ),
    (
        r#"请先检查更新获取发布页"#,
        r#"請先檢查更新取得發佈頁"#,
        r#"Check for updates to get the release page first"#,
    ),
    (
        r#"请先生成导入预览"#,
        r#"請先產生匯入預覽"#,
        r#"Generate an import preview first"#,
    ),
    (
        r#"请先选择至少一集"#,
        r#"請先選擇至少一集"#,
        r#"Select at least one episode first"#,
    ),
    (
        r#"请先选择要删除的任务"#,
        r#"請先選擇要刪除的任務"#,
        r#"Select tasks to delete first"#,
    ),
    (
        r#"请输入 0-600 之间的秒数"#,
        r#"請輸入 0-600 之間的秒數"#,
        r#"Enter a number of seconds between 0 and 600"#,
    ),
    (
        r#"请输入分享链接或剧集 ID"#,
        r#"請輸入分享連結或劇集 ID"#,
        r#"Enter a share link or episode ID"#,
    ),
    (
        r#"请输入剧名、分享链接或剧集 ID"#,
        r#"請輸入劇名、分享連結或劇集 ID"#,
        r#"Enter a title, share link, or episode ID"#,
    ),
    (
        r#"请输入弹幕内容"#,
        r#"請輸入彈幕內容"#,
        r#"Enter timed-comment text"#,
    ),
    (
        r#"请输入搜索关键词"#,
        r#"請輸入搜尋關鍵字"#,
        r#"Enter a search keyword"#,
    ),
    (
        r#"请输入有效输出名称"#,
        r#"請輸入有效輸出名稱"#,
        r#"Enter a valid output name"#,
    ),
    (
        r#"请输入本地视频路径"#,
        r#"請輸入本機影片路徑"#,
        r#"Enter a local video path"#,
    ),
    (
        r#"请输入评论内容"#,
        r#"請輸入留言內容"#,
        r#"Enter comment text"#,
    ),
    (
        r#"请选择目标主记录"#,
        r#"請選擇目標主記錄"#,
        r#"Choose the target primary record"#,
    ),
    (
        r#"请选择要合并的剧集"#,
        r#"請選擇要合併的劇集"#,
        r#"Choose episodes to merge"#,
    ),
    (
        r#"读取更新信息失败（HTTP {}）"#,
        r#"讀取更新資訊失敗（HTTP {}）"#,
        r#"Failed to read update info (HTTP {})"#,
    ),
    (
        r#"读取校验文件失败"#,
        r#"讀取校驗檔案失敗"#,
        r#"Failed to read checksum file"#,
    ),
    (
        r#"调速步长已设为 {}×"#,
        r#"調整速度步長已設為 {}×"#,
        r#"Speed step set to {}×"#,
    ),
    (
        r#"账号服务不可用"#,
        r#"帳號服務無法使用"#,
        r#"Account service unavailable"#,
    ),
    (
        r#"账号观看记录 · {}"#,
        r#"帳號觀看記錄 · {}"#,
        r#"Account watch history · {}"#,
    ),
    (
        r#"软件后端已切换为 {}"#,
        r#"軟體後端已切換為 {}"#,
        r#"Software backend switched to {}"#,
    ),
    (r#"输入"#, r#"輸入"#, r#"Input"#),
    (r#"输出：{}"#, r#"輸出：{}"#, r#"Output: {}"#),
    (r#"边框"#, r#"邊框"#, r#"Border"#),
    (r#"还原窗口"#, r#"還原視窗"#, r#"Restore window"#),
    (
        r#"进度同步 已关闭"#,
        r#"進度同步 已關閉"#,
        r#"Progress sync Off"#,
    ),
    (
        r#"进度同步 已开启"#,
        r#"進度同步 已開啟"#,
        r#"Progress sync On"#,
    ),
    (r#"连播 关"#, r#"連播 關"#, r#"Autoplay Off"#),
    (r#"连播 开"#, r#"連播 開"#, r#"Autoplay On"#),
    (r#"连载"#, r#"連載"#, r#"Ongoing"#),
    (r#"连载中"#, r#"連載中"#, r#"Ongoing"#),
    (r#"退出舞台"#, r#"退出舞台"#, r#"Exit stage"#),
    (
        r#"选择 NAS 导出目录"#,
        r#"選擇 NAS 匯出目錄"#,
        r#"Choose NAS export folder"#,
    ),
    (
        r#"选择 NAS 导出目录（将新建《{}》文件夹）"#,
        r#"選擇 NAS 匯出目錄（將新建《{}》資料夾）"#,
        r#"Choose NAS export folder (a “{}“ folder will be created)"#,
    ),
    (
        r#"选集与下载 · {}"#,
        r#"選集與下載 · {}"#,
        r#"Episodes & downloads · {}"#,
    ),
    (
        r#"重复 {} · 已存在 {} · 无效 {} · 溢出 {}"#,
        r#"重複 {} · 已存在 {} · 無效 {} · 超出 {}"#,
        r#"{} duplicates · {} existing · {} invalid · {} overflow"#,
    ),
    (r#"重新发送验证码"#, r#"重新傳送驗證碼"#, r#"Resend code"#),
    (r#"重试中"#, r#"重試中"#, r#"Retrying"#),
    (
        r#"重链扫描 {}，完整 {}，重链 {}，缺失 {}"#,
        r#"重新連結掃描 {}，完整 {}，重新連結 {}，遺失 {}"#,
        r#"Relink scan: {} scanned, {} intact, {} relinked, {} missing"#,
    ),
    (r#"锁定手势"#, r#"鎖定手勢"#, r#"Lock gestures"#),
    (r#"错误"#, r#"錯誤"#, r#"Error"#),
    (
        r#"错误边界已拦截本次渲染失败，其余导航仍可使用。"#,
        r#"錯誤邊界已攔截本次渲染失敗，其餘導覽仍可使用。"#,
        r#"The error boundary caught this render failure; other navigation still works."#,
    ),
    (r#"错误：{error}"#, r#"錯誤：{error}"#, r#"Error: {error}"#),
    (r#"队列"#, r#"佇列"#, r#"Queue"#),
    (
        r#"阶段 {} · {:.0}% · {:.1}× · 已用 {}s"#,
        r#"階段 {} · {:.0}% · {:.1}× · 已用 {}s"#,
        r#"Stage {} · {:.0}% · {:.1}× · Elapsed {}s"#,
    ),
    (
        r#"降级提示：{notice}"#,
        r#"降級提示：{notice}"#,
        r#"Fallback notice: {notice}"#,
    ),
    (
        r#"随机跳到第 {}/{} 部"#,
        r#"隨機跳到第 {}/{} 部"#,
        r#"Jump to random item {}/{}"#,
    ),
    (r#"隐身唤醒区"#, r#"隱身喚醒區"#, r#"Hidden wake zone"#),
    (
        r#"集数超出范围，请选择 1-{total} 集；原选择已保留。"#,
        r#"集數超出範圍，請選擇 1-{total} 集；原選擇已保留。"#,
        r#"Episode number out of range. Choose 1-{total}; your previous selection is preserved."#,
    ),
    (r#"静止"#, r#"靜止"#, r#"Still"#),
    (
        r#"音频启动失败：{err}"#,
        r#"音訊啟動失敗：{err}"#,
        r#"Audio start failed: {err}"#,
    ),
    (r#"预约 · {}"#, r#"預約 · {}"#, r#"Reservations · {}"#),
    (r#"题材：{}"#, r#"題材：{}"#, r#"Genre: {}"#),
    (r#"验证失败"#, r#"驗證失敗"#, r#"Verification failed"#),
    (
        r#"验证码已发送，请稍候 {} 秒"#,
        r#"驗證碼已傳送，請稍候 {} 秒"#,
        r#"Code sent. Wait {} seconds."#,
    ),
    (
        r#"默认界面语言"#,
        r#"預設介面語言"#,
        r#"Default interface language"#,
    ),
    (r#"默认设备"#, r#"預設裝置"#, r#"Default device"#),
    (r#"默认顺序：{}"#, r#"預設順序：{}"#, r#"Default order: {}"#),
    (r#"🔒 已锁定"#, r#"🔒 已鎖定"#, r#"🔒 Locked"#),
    (r#"🔓 手势锁定"#, r#"🔓 手勢鎖定"#, r#"🔓 Lock gestures"#),
    (
        r#"同时合并弹幕文件（.danmaku.json）"#,
        r#"同時合併彈幕檔案（.danmaku.json）"#,
        r#"Also merge danmaku files (.danmaku.json)"#,
    ),
    (
        r#"（当前分集暂无已下载弹幕）"#,
        r#"（目前分集暫無已下載彈幕）"#,
        r#"(No downloaded danmaku for the current episodes)"#,
    ),
    (
        r#"所选分集暂无可合并的本地弹幕"#,
        r#"所選分集暫無可合併的本機彈幕"#,
        r#"The selected episodes have no local danmaku available to merge"#,
    ),
    (
        r#"已开启自动连播"#,
        r#"已開啟自動連播"#,
        r#"Auto-play enabled"#,
    ),
    (
        r#"已关闭自动连播"#,
        r#"已關閉自動連播"#,
        r#"Auto-play disabled"#,
    ),
    (
        r#"同时删除云端记录"#,
        r#"同時刪除雲端紀錄"#,
        r#"Also delete cloud record"#,
    ),
    (
        r#"仅移除本机记录"#,
        r#"僅移除本機紀錄"#,
        r#"Remove local record only"#,
    ),
    (
        r#"云端观看记录确认"#,
        r#"雲端觀看紀錄確認"#,
        r#"Cloud watch history confirmation"#,
    ),
    (
        r#"ReelShort 为英文海外站，中文关键词可能搜不到内容，建议改用英文剧名或关键词搜索"#,
        r#"ReelShort 為英文海外站，中文關鍵字可能搜不到內容，建議改用英文劇名或關鍵字搜尋"#,
        r#"ReelShort is an English-language overseas site, so Chinese keywords may return no results. Try searching with an English title or keyword."#,
    ),
    (
        r#"ReelShort 加载超时，请检查网络分流或代理后重试"#,
        r#"ReelShort 載入逾時，請檢查網路分流或代理後重試"#,
        r#"ReelShort timed out. Check your network routing or proxy and try again."#,
    ),
    (
        r#"ReelShort 连接失败，请检查网络分流或代理设置后重试"#,
        r#"ReelShort 連線失敗，請檢查網路分流或代理設定後重試"#,
        r#"ReelShort connection failed. Check your network routing or proxy settings and try again."#,
    ),
];

fn zh_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^zh(?:[-_.@]|$)").unwrap())
}

fn traditional_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^zh(?:[-_.@](?:hant|tw|hk|mo)\b|[-_.@].*[-_.@](?:hant|tw|hk|mo)\b)")
            .unwrap()
    })
}

pub fn resolve_language(preference: &str, locale: &str) -> &'static str {
    if preference == "zh-CN" || preference == "zh-TW" || preference == "en" {
        return match preference {
            "zh-CN" => "zh-CN",
            "zh-TW" => "zh-TW",
            _ => "en",
        };
    }
    let normalized = locale.trim();
    if !zh_re().is_match(normalized) {
        return "en";
    }
    if traditional_re().is_match(normalized) {
        "zh-TW"
    } else {
        "zh-CN"
    }
}

pub fn system_locale(env: &HashMap<String, String>, locale: &str, platform: &str) -> String {
    if platform == "linux" {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Some(value) = env.get(key) {
                if !value.is_empty() {
                    return value.clone();
                }
            }
        }
    }
    locale.to_string()
}

pub fn read_language_preference<F>(get: F) -> String
where
    F: FnOnce(&str) -> Option<String>,
{
    get(LANGUAGE_KEY)
        .filter(|value| LANGUAGE_OPTIONS.contains(&value.as_str()))
        .unwrap_or_else(|| "system".to_string())
}

pub fn save_language_preference<F>(preference: &str, set: F) -> Result<(), String>
where
    F: FnOnce(&str, &str),
{
    if !LANGUAGE_OPTIONS.contains(&preference) {
        return Err("Unsupported language preference".to_string());
    }
    set(LANGUAGE_KEY, preference);
    Ok(())
}

fn normalize_key(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn format_message_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{(\w+)\}").unwrap())
}

fn replace_placeholders(message: &str, mut resolve: impl FnMut(&str) -> Option<String>) -> String {
    let re = format_message_re();
    let mut out = String::with_capacity(message.len());
    let mut last = 0usize;
    for m in re.captures_iter(message) {
        let whole = m.get(0).unwrap();
        out.push_str(&message[last..whole.start()]);
        let key = m.get(1).unwrap().as_str();
        match resolve(key) {
            Some(value) => out.push_str(&value),
            None => out.push_str(whole.as_str()),
        }
        last = whole.end();
    }
    out.push_str(&message[last..]);
    out
}

pub fn format_message(message: &str, values: Option<&[Value]>) -> String {
    let Some(values) = values else {
        return message.to_string();
    };
    replace_placeholders(message, |key| {
        let index = key.parse::<usize>().ok()?;
        match values.get(index)? {
            Value::Null => None,
            Value::String(text) => Some(text.clone()),
            other => Some(other.to_string()),
        }
    })
}

/// Named `{key}` placeholders, matching `formatMessage` in
/// `src/i18n/translator.mjs` for object-style values.
pub fn format_message_map(message: &str, values: &HashMap<String, String>) -> String {
    replace_placeholders(message, |key| values.get(key).cloned())
}

pub fn format_message_named(message: &str, values: Option<&HashMap<String, String>>) -> String {
    match values {
        Some(values) => format_message_map(message, values),
        None => message.to_string(),
    }
}

/// `serde_json::Value` object/array variant mirroring JS `formatMessage`.
pub fn format_message_object(message: &str, values: Option<&Value>) -> String {
    let Some(values) = values else {
        return message.to_string();
    };
    replace_placeholders(message, |key| {
        let value = match values {
            Value::Object(map) => map.get(key)?,
            Value::Array(items) => items.get(key.parse::<usize>().ok()?)?,
            _ => return None,
        };
        match value {
            Value::Null => None,
            Value::String(text) => Some(text.clone()),
            other => Some(other.to_string()),
        }
    })
}

#[derive(Debug, Clone)]
struct Pattern {
    regex: Regex,
    ids: Vec<String>,
    value: String,
    weight: usize,
    first_char: Option<char>,
}

#[derive(Debug, Clone)]
struct DynamicTemplate {
    regex: Regex,
    names: Vec<(String, usize)>,
    translation: String,
    weight: usize,
}

pub struct Translator {
    english: HashMap<String, String>,
    templates_raw: HashMap<String, String>,
    patterns: Vec<Pattern>,
    dynamic_templates: Vec<DynamicTemplate>,
}

fn load_json_map(text: &str) -> HashMap<String, String> {
    serde_json::from_str::<HashMap<String, String>>(text).unwrap_or_default()
}

fn is_named_placeholder(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn named_placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{([A-Za-z_][A-Za-z0-9_]*)\}").unwrap())
}

fn numeric_placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{\d+\}").unwrap())
}

fn full_numeric_placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\{\d+\}$").unwrap())
}

fn build_dynamic_template(key: &str, translation: &str) -> Option<DynamicTemplate> {
    if !key.contains('{') {
        return None;
    }
    let mut regex_source = String::from("^");
    let mut names: Vec<(String, usize)> = Vec::new();
    let mut capture_count = 0usize;
    let mut weight = 0usize;
    let mut rest = key;
    while let Some(start) = rest.find('{') {
        let close_rel = rest[start + 1..].find('}')?;
        let close = start + 1 + close_rel;
        let name = &rest[start + 1..close];
        if !is_named_placeholder(name) {
            return None;
        }
        let literal = &rest[..start];
        weight += literal.chars().count();
        regex_source.push_str(&regex::escape(literal));
        regex_source.push_str("(.+?)");
        capture_count += 1;
        if !names.iter().any(|(existing, _)| existing == name) {
            names.push((name.to_string(), capture_count));
        }
        rest = &rest[close + 1..];
    }
    weight += rest.chars().count();
    if weight == 0 {
        return None;
    }
    regex_source.push_str(&regex::escape(rest));
    regex_source.push('$');
    let regex = Regex::new(&regex_source).ok()?;
    Some(DynamicTemplate {
        regex,
        names,
        translation: translation.to_string(),
        weight,
    })
}

impl Translator {
    pub fn english() -> Self {
        Self::new(EN_JSON, TEMPLATES_JSON).with_supplemental(false)
    }

    pub fn zh_tw() -> Self {
        Self::new(ZH_TW_JSON, TEMPLATES_ZH_TW_JSON).with_supplemental(true)
    }

    fn with_supplemental(mut self, zh_tw: bool) -> Self {
        for (key, tw, en) in SUPPLEMENTAL_I18N {
            let normalized = normalize_key(key);
            let translated = if zh_tw { *tw } else { *en };
            self.english.insert(normalized, translated.to_string());
            if let Some(template) = build_dynamic_template(key, translated) {
                self.dynamic_templates.push(template);
            }
        }
        self.dynamic_templates
            .sort_by_key(|template| std::cmp::Reverse(template.weight));
        self
    }

    pub fn new(english_json: &str, templates_json: &str) -> Self {
        let english = load_json_map(english_json);
        let templates_raw = load_json_map(templates_json);
        let mut patterns = Vec::new();
        let placeholder_re = full_numeric_placeholder_re();
        for (key, value) in &templates_raw {
            let normalized = normalize_key(key);
            let mut ids = Vec::new();
            let mut expression = String::new();
            let mut literal = String::new();
            // Split on {n} while keeping the placeholders.
            let mut parts: Vec<String> = Vec::new();
            let mut rest = normalized.as_str();
            while let Some(start) = rest.find('{') {
                if let Some(end_rel) = rest[start..].find('}') {
                    let end = start + end_rel + 1;
                    let token = &rest[start..end];
                    if placeholder_re.is_match(token) {
                        parts.push(rest[..start].to_string());
                        parts.push(token.to_string());
                        rest = &rest[end..];
                        continue;
                    }
                }
                break;
            }
            parts.push(rest.to_string());
            for part in parts {
                if placeholder_re.is_match(&part) {
                    ids.push(part.clone());
                    expression.push_str("(.*?)");
                } else if !part.is_empty() {
                    literal.push_str(&part);
                    expression.push_str(&regex::escape(&part));
                }
            }
            if let Ok(regex) = Regex::new(&format!("^{expression}$")) {
                let weight = key
                    .chars()
                    .filter(|c| !c.is_ascii_digit() && *c != '{' && *c != '}')
                    .count();
                let first_char = normalized.chars().next().filter(|ch| *ch != '{');
                patterns.push(Pattern {
                    regex,
                    ids,
                    value: value.clone(),
                    weight,
                    first_char,
                });
            }
        }
        patterns.sort_by_key(|pattern| std::cmp::Reverse(pattern.weight));
        Self {
            english,
            templates_raw,
            patterns,
            dynamic_templates: Vec::new(),
        }
    }

    /// Look up an exact static translation while preserving surrounding whitespace.
    pub fn lookup_exact(&self, value: &str) -> Option<String> {
        let key = normalize_key(value);
        self.english
            .get(&key)
            .map(|translation| preserve_edge_whitespace(value, translation))
    }

    fn match_dynamic_template(
        &self,
        language: &str,
        value: &str,
        depth: usize,
    ) -> Option<(String, usize)> {
        for template in &self.dynamic_templates {
            let Some(caps) = template.regex.captures(value) else {
                continue;
            };
            let mut result = String::new();
            let mut last = 0usize;
            for m in named_placeholder_re().find_iter(&template.translation) {
                result.push_str(&template.translation[last..m.start()]);
                let raw_name = m.as_str();
                let name = &raw_name[1..raw_name.len() - 1];
                if let Some((_, index)) = template.names.iter().find(|(n, _)| n == name) {
                    if let Some(matched) = caps.get(*index) {
                        let captured = matched.as_str();
                        let translated =
                            translate_dynamic_core(language, self, captured, depth + 1);
                        result.push_str(&translated);
                    } else {
                        result.push_str(m.as_str());
                    }
                } else {
                    result.push_str(m.as_str());
                }
                last = m.end();
            }
            result.push_str(&template.translation[last..]);
            return Some((result, template.weight));
        }
        None
    }

    fn translate_dynamic_template(
        &self,
        language: &str,
        value: &str,
        depth: usize,
    ) -> Option<String> {
        self.match_dynamic_template(language, value, depth)
            .map(|(translated, _)| translated)
    }

    fn match_pattern(&self, key: &str) -> Option<(String, usize)> {
        for pattern in &self.patterns {
            if let Some(first) = pattern.first_char {
                if !key.starts_with(first) {
                    continue;
                }
            }
            if let Some(caps) = pattern.regex.captures(key) {
                let mut output = pattern.value.clone();
                let re = numeric_placeholder_re();
                let mut result = String::new();
                let mut last = 0usize;
                for m in re.find_iter(&output) {
                    result.push_str(&output[last..m.start()]);
                    let id = m.as_str();
                    if let Some(pos) = pattern.ids.iter().position(|item| item == id) {
                        let matched = caps.get(pos + 1).map(|m| m.as_str()).unwrap_or(id);
                        result.push_str(matched);
                    } else {
                        result.push_str(id);
                    }
                    last = m.end();
                }
                result.push_str(&output[last..]);
                output = result;
                return Some((output, pattern.weight));
            }
        }
        None
    }

    pub fn translate(&self, value: &str, values: Option<&[Value]>) -> String {
        if value.chars().count() > 4096 {
            return value.to_string();
        }
        let key = normalize_key(value);
        if let Some(values) = values {
            let source = self
                .english
                .get(&key)
                .cloned()
                .or_else(|| self.templates_raw.get(value).cloned())
                .or_else(|| self.templates_raw.get(&key).cloned())
                .unwrap_or_else(|| value.to_string());
            return format_message(&source, Some(values));
        }
        if let Some(translation) = self.english.get(&key) {
            return preserve_edge_whitespace(value, translation);
        }
        if let Some((output, _)) = self.match_pattern(&key) {
            return output;
        }
        value.to_string()
    }
}

fn preserve_edge_whitespace(value: &str, translation: &str) -> String {
    let leading = if value
        .chars()
        .next()
        .map(|c| c.is_whitespace())
        .unwrap_or(false)
    {
        " "
    } else {
        ""
    };
    let trailing = if value
        .chars()
        .last()
        .map(|c| c.is_whitespace())
        .unwrap_or(false)
    {
        " "
    } else {
        ""
    };
    format!("{leading}{translation}{trailing}")
}

static CURRENT_LANGUAGE: OnceLock<std::sync::RwLock<&'static str>> = OnceLock::new();

fn current_language_lock() -> &'static std::sync::RwLock<&'static str> {
    CURRENT_LANGUAGE.get_or_init(|| std::sync::RwLock::new("zh-CN"))
}

/// Resolve a locale string (e.g. `en-US`, `zh-TW`, `zh-Hant`) to one of the
/// supported dynamic languages. Empty or `system` uses the active language.
pub fn dynamic_locale(locale: &str) -> &'static str {
    let lower = locale.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "system" {
        return current_language();
    }
    if lower.starts_with("zh") {
        if lower.contains("hant")
            || lower.contains("tw")
            || lower.contains("hk")
            || lower.contains("mo")
        {
            return "zh-TW";
        }
        return "zh-CN";
    }
    "en"
}

/// Set the active language used by [`translate_current`].
pub fn set_current_language(locale: &str) {
    let lower = locale.trim().to_ascii_lowercase();
    let resolved = if lower.is_empty() || lower == "system" {
        "zh-CN"
    } else if lower.starts_with("zh") {
        if lower.contains("hant")
            || lower.contains("tw")
            || lower.contains("hk")
            || lower.contains("mo")
        {
            "zh-TW"
        } else {
            "zh-CN"
        }
    } else {
        "en"
    };
    *current_language_lock()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = resolved;
}

/// Convenience wrapper that resolves a saved preference against the system locale.
pub fn set_current_language_for(preference: &str, system_locale: &str) {
    set_current_language(resolve_language(preference, system_locale));
}

pub fn current_language() -> &'static str {
    *current_language_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
}

/// Translate a static or dynamic UI message using the currently selected language.
pub fn translate_current(text: &str) -> String {
    translate_dynamic(current_language(), text)
}

static ENGLISH_TRANSLATOR: OnceLock<Translator> = OnceLock::new();
static ZH_TW_TRANSLATOR: OnceLock<Translator> = OnceLock::new();

fn english_translator() -> &'static Translator {
    ENGLISH_TRANSLATOR.get_or_init(Translator::english)
}

fn zh_tw_translator() -> &'static Translator {
    ZH_TW_TRANSLATOR.get_or_init(Translator::zh_tw)
}

/// Translate a static or dynamic UI message for `zh-CN`, `zh-TW`, or English.
pub fn translate_dynamic(locale: &str, text: &str) -> String {
    let language = dynamic_locale(locale);
    if language == "zh-CN" || text.is_empty() || text.chars().count() > 4096 {
        return text.to_string();
    }
    let translator: &'static Translator = match language {
        "zh-TW" => zh_tw_translator(),
        _ => english_translator(),
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return text.to_string();
    }
    let start = text.len() - text.trim_start().len();
    let leading = &text[..start];
    let trailing = &text[start + trimmed.len()..];
    let translated = translate_dynamic_core(language, translator, trimmed, 0);
    format!("{leading}{translated}{trailing}")
}

const DYNAMIC_PREFIXES: &[(&str, &str, &str)] = &[
    ("NAS 提示", "NAS 提示", "NAS notice"),
    ("降级提示", "降級提示", "Fallback notice"),
    ("检查提示", "檢查提示", "Check notice"),
    ("更新错误", "更新錯誤", "Update error"),
    ("来源包错误", "來源包錯誤", "Source pack error"),
    ("代理测试失败", "代理測試失敗", "Proxy test failed"),
    ("代理连通性正常", "代理連線正常", "Proxy connection OK"),
    ("测试失败", "測試失敗", "Test failed"),
    ("测试成功", "測試成功", "Test succeeded"),
    ("测试通过", "測試通過", "Test passed"),
    ("正在投屏到", "正在投放到", "Casting to"),
    ("正在加载", "正在載入", "Loading"),
    ("正在编辑", "正在編輯", "Editing"),
    ("最近截图", "最近截圖", "Recent screenshot"),
    ("上次检查", "上次檢查", "Last checked"),
    ("上次观看", "上次觀看", "Last watched"),
    ("检查时间", "檢查時間", "Checked at"),
    ("发布页", "發佈頁", "Release page"),
    ("数据目录", "資料目錄", "Data folder"),
    ("当前版本", "目前版本", "Current version"),
    ("当前目标", "目前目標", "Current target"),
    ("当前生效", "目前生效", "Currently active"),
    ("当前解析语言", "目前解析語言", "Resolved language"),
    ("当前画面", "目前畫面", "Current frame"),
    ("当前清晰度", "目前畫質", "Current quality"),
    ("当前来源", "目前來源", "Current source"),
    ("当前", "目前", "Current"),
    ("缓存目录", "快取目錄", "Cache folder"),
    ("保存路径", "儲存路徑", "Save path"),
    ("已切换为", "已切換為", "Switched to"),
    ("已复制", "已複製", "Copied"),
    ("已保存", "已儲存", "Saved"),
    ("播放失败", "播放失敗", "Playback failed"),
    ("下载失败", "下載失敗", "Download failed"),
    ("加载失败", "載入失敗", "Failed to load"),
    ("保存失败", "儲存失敗", "Save failed"),
    ("搜索失败", "搜尋失敗", "Search failed"),
    ("合并失败", "合併失敗", "Merge failed"),
    ("导出失败", "匯出失敗", "Export failed"),
    ("错误", "錯誤", "Error"),
    ("提示", "提示", "Notice"),
    ("警告", "警告", "Warning"),
    ("版本", "版本", "Version"),
    ("模式", "模式", "Mode"),
    ("阶段", "階段", "Stage"),
    ("主题", "主題", "Theme"),
    ("来源", "來源", "Source"),
    ("引用", "引用", "Reference"),
    ("回复", "回覆", "Reply"),
    ("登录 ID", "登入 ID", "Login ID"),
    ("目标号码", "目標號碼", "Target number"),
    ("收藏时间", "收藏時間", "Favorited"),
    ("画质已切换", "畫質已切換", "Quality switched"),
    ("画质", "畫質", "Quality"),
];

fn translate_prefix(language: &str, translator: &Translator, prefix: &str) -> Option<String> {
    let value = prefix.trim();
    if value.is_empty() || value.chars().count() > 32 {
        return None;
    }
    for (zh, tw, en) in DYNAMIC_PREFIXES {
        if value == *zh {
            return Some(match language {
                "zh-TW" => (*tw).to_string(),
                _ => (*en).to_string(),
            });
        }
    }
    if value
        .chars()
        .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    {
        if let Some(found) = translator.lookup_exact(value) {
            return Some(found);
        }
        if let Some(found) = translator.translate_dynamic_template(language, value, 0) {
            return Some(found);
        }
    }
    None
}

fn translate_with_colon_prefix(
    language: &str,
    translator: &Translator,
    text: &str,
    depth: usize,
) -> Option<String> {
    let mut candidate: Option<(usize, char)> = None;
    for (index, ch) in text.char_indices() {
        if ch == '：' {
            candidate = Some((index, ch));
            break;
        }
        if ch == ':' {
            if text[index + 1..].starts_with('/') {
                continue;
            }
            candidate = Some((index, ch));
            break;
        }
    }
    let (index, separator) = candidate?;
    let prefix = &text[..index];
    let translated_prefix = translate_prefix(language, translator, prefix)?;
    let rest = &text[index + separator.len_utf8()..];
    let rest = rest.trim_start();
    if rest.is_empty() {
        let suffix = if language == "en" { ": " } else { "：" };
        return Some(format!("{translated_prefix}{suffix}"));
    }
    let translated_rest = translate_dynamic_core(language, translator, rest, depth + 1);
    let suffix = if language == "en" { ": " } else { "：" };
    Some(format!("{translated_prefix}{suffix}{translated_rest}"))
}

fn translate_segmented(
    language: &str,
    translator: &Translator,
    text: &str,
    depth: usize,
) -> Option<String> {
    const SEPARATOR: &str = " · ";
    if !text.contains(SEPARATOR) {
        return None;
    }
    let parts: Vec<&str> = text.split(SEPARATOR).collect();
    if parts.len() < 2 {
        return None;
    }
    let mut changed = false;
    let mut output = Vec::with_capacity(parts.len());
    for part in parts {
        let trimmed = part.trim();
        let translated = translate_dynamic_core(language, translator, trimmed, depth + 1);
        if translated != trimmed {
            changed = true;
        }
        output.push(translated);
    }
    if changed {
        Some(output.join(SEPARATOR))
    } else {
        None
    }
}

fn regex_episode() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^第\s*(\d+)\s*集$").unwrap())
}

fn regex_episode_total() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^第\s*(\d+)\s*/\s*(\d+)\s*集$").unwrap())
}

fn regex_episode_fraction() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\d+)\s*/\s*(\d+)\s*集$").unwrap())
}

fn regex_item_total() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^第\s*(\d+)\s*/\s*(\d+)\s*部$").unwrap())
}

fn regex_season() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^第\s*(\d+)\s*季$").unwrap())
}

fn regex_page() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^第\s*(\d+)\s*[页頁]$").unwrap())
}

fn regex_watched_episode() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^已看第\s*(\d+)\s*集$").unwrap())
}

fn regex_unwatched() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^未看\s*(\d+)\s*集$").unwrap())
}

fn regex_completed() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^已完成\s*(\d+)\s*/\s*(\d+)$").unwrap())
}

fn regex_watched_fraction() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^已看\s*(\d+)\s*/\s*(\d+)$").unwrap())
}

fn regex_total_count() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^共\s*(\d+)\s*(集|部|条|項|项|个|人|页|頁|則|则)$").unwrap())
}

fn regex_count_unit() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\d+)\s*(集|部|条|項|项|个|人|页|頁|則|则)$").unwrap())
}

fn regex_book_episode() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^《(.+?)》第\s*(\d+)\s*集(.*)$").unwrap())
}

fn unit_english(unit: &str, count: &str) -> &'static str {
    let singular = count == "1";
    match unit {
        "集" => {
            if singular {
                "episode"
            } else {
                "episodes"
            }
        }
        "部" => "series",
        "页" | "頁" => {
            if singular {
                "page"
            } else {
                "pages"
            }
        }
        "人" => {
            if singular {
                "person"
            } else {
                "people"
            }
        }
        _ => {
            if singular {
                "item"
            } else {
                "items"
            }
        }
    }
}

fn unit_traditional(unit: &str) -> &str {
    match unit {
        "条" | "則" | "则" => "則",
        "項" | "项" => "項",
        "个" => "個",
        "页" => "頁",
        other => other,
    }
}

fn translate_number_pattern(language: &str, text: &str) -> Option<String> {
    if let Some(caps) = regex_episode().captures(text) {
        let n = &caps[1];
        return Some(if language == "en" {
            format!("Episode {n}")
        } else {
            format!("第 {n} 集")
        });
    }
    if let Some(caps) = regex_episode_total().captures(text) {
        let (a, b) = (&caps[1], &caps[2]);
        return Some(if language == "en" {
            format!("Episode {a}/{b}")
        } else {
            format!("第 {a}/{b} 集")
        });
    }
    if let Some(caps) = regex_episode_fraction().captures(text) {
        let (a, b) = (&caps[1], &caps[2]);
        return Some(if language == "en" {
            format!("Episode {a}/{b}")
        } else {
            format!("{a}/{b} 集")
        });
    }
    if let Some(caps) = regex_item_total().captures(text) {
        let (a, b) = (&caps[1], &caps[2]);
        return Some(if language == "en" {
            format!("Item {a}/{b}")
        } else {
            format!("第 {a}/{b} 部")
        });
    }
    if let Some(caps) = regex_season().captures(text) {
        let n = &caps[1];
        return Some(if language == "en" {
            format!("Season {n}")
        } else {
            format!("第 {n} 季")
        });
    }
    if let Some(caps) = regex_page().captures(text) {
        let n = &caps[1];
        return Some(if language == "en" {
            format!("Page {n}")
        } else {
            format!("第 {n} 頁")
        });
    }
    if let Some(caps) = regex_watched_episode().captures(text) {
        let n = &caps[1];
        return Some(if language == "en" {
            format!("Watched up to episode {n}")
        } else {
            format!("已看第 {n} 集")
        });
    }
    if let Some(caps) = regex_unwatched().captures(text) {
        let n = &caps[1];
        return Some(if language == "en" {
            format!("{n} unwatched")
        } else {
            format!("未看 {n} 集")
        });
    }
    if let Some(caps) = regex_completed().captures(text) {
        let (a, b) = (&caps[1], &caps[2]);
        return Some(if language == "en" {
            format!("Completed {a}/{b}")
        } else {
            format!("已完成 {a}/{b}")
        });
    }
    if let Some(caps) = regex_watched_fraction().captures(text) {
        let (a, b) = (&caps[1], &caps[2]);
        return Some(if language == "en" {
            format!("Watched {a}/{b}")
        } else {
            format!("已看 {a}/{b}")
        });
    }
    if let Some(caps) = regex_total_count().captures(text) {
        let (n, unit) = (&caps[1], &caps[2]);
        return Some(if language == "en" {
            format!("{n} {}", unit_english(unit, n))
        } else {
            format!("共 {n} {}", unit_traditional(unit))
        });
    }
    if let Some(caps) = regex_count_unit().captures(text) {
        let (n, unit) = (&caps[1], &caps[2]);
        return Some(if language == "en" {
            format!("{n} {}", unit_english(unit, n))
        } else {
            format!("{n} {}", unit_traditional(unit))
        });
    }
    if let Some(caps) = regex_book_episode().captures(text) {
        let (title, n, suffix) = (&caps[1], &caps[2], &caps[3]);
        return Some(if language == "en" {
            format!("{title} · Episode {n}{suffix}")
        } else {
            format!("《{title}》第 {n} 集{suffix}")
        });
    }
    None
}

fn translate_dynamic_core(
    language: &str,
    translator: &Translator,
    text: &str,
    depth: usize,
) -> String {
    if text.is_empty() || depth > 4 {
        return text.to_string();
    }
    if let Some(exact) = translator.lookup_exact(text) {
        return exact;
    }
    if let Some(pattern) = translate_number_pattern(language, text) {
        return pattern;
    }
    // Prefer a complete numeric template match before colon-prefix splitting
    // and per-segment translation so structured messages such as
    // "第 1 大集 · 1–10 集" or "提醒：当前仅已下载 3 集" stay intact.
    let numeric = translator
        .match_pattern(&normalize_key(text))
        .filter(|(translated, _)| translated != text);
    if let Some((via_translator, numeric_weight)) = numeric {
        if !text.contains(" · ") {
            if let Some((template, template_weight)) =
                translator.match_dynamic_template(language, text, depth)
            {
                if template_weight >= numeric_weight && template != text {
                    return template;
                }
            }
        }
        if let Some(prefix) =
            translate_with_colon_prefix(language, translator, &via_translator, depth)
        {
            return prefix;
        }
        if let Some(segments) = translate_segmented(language, translator, &via_translator, depth) {
            return segments;
        }
        return via_translator;
    }
    if let Some(prefix) = translate_with_colon_prefix(language, translator, text, depth) {
        return prefix;
    }
    if let Some(segments) = translate_segmented(language, translator, text, depth) {
        return segments;
    }
    if let Some(template) = translator.translate_dynamic_template(language, text, depth) {
        return template;
    }
    text.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_language_preference_and_locales() {
        assert_eq!(resolve_language("en", "zh-CN"), "en");
        assert_eq!(resolve_language("system", "zh-CN"), "zh-CN");
        assert_eq!(resolve_language("system", "zh-Hant-TW"), "zh-TW");
        assert_eq!(resolve_language("system", "zh_TW.UTF-8"), "zh-TW");
        assert_eq!(resolve_language("system", "en-US"), "en");
        assert_eq!(resolve_language("system", ""), "en");
        let mut env = HashMap::new();
        env.insert("LANG".to_string(), "zh_TW.UTF-8".to_string());
        assert_eq!(system_locale(&env, "en-US", "linux"), "zh_TW.UTF-8");
        assert_eq!(system_locale(&env, "en-US", "darwin"), "en-US");
    }

    #[test]
    fn translator_matches_english_table_and_templates() {
        let translator = Translator::english();
        let en: HashMap<String, String> = load_json_map(EN_JSON);
        assert_eq!(en.len(), 2557);
        assert_eq!(translator.translate("发现短剧", None), en["发现短剧"]);
        assert_eq!(
            translator.translate("  发现短剧  ", None),
            format!(" {} ", en["发现短剧"])
        );
        assert_eq!(
            translator.translate("发现短剧", Some(&[json!(null)])),
            format_message(&en["发现短剧"], Some(&[json!(null)]))
        );
        // Template lookup with placeholders.
        assert_eq!(
            translator.translate("继续观看 {0} 第{1}集", Some(&[json!("测试剧"), json!(3)])),
            "Continue 测试剧, episode 3"
        );
        // Pattern matching works even without values.
        assert_eq!(
            translator.translate("继续观看 测试剧 第3集", None),
            "Continue 测试剧, episode 3"
        );
        // Missing key returns original text.
        assert_eq!(translator.translate("未知文本", None), "未知文本");
    }

    #[test]
    fn zh_tw_translator_loads_complete_table() {
        let translator = Translator::zh_tw();
        let tw: HashMap<String, String> = load_json_map(ZH_TW_JSON);
        assert_eq!(tw.len(), 2557);
        assert_eq!(translator.translate("发现短剧", None), tw["发现短剧"]);
        assert_eq!(
            translator.translate("继续观看 {0} 第{1}集", Some(&[json!("測試劇"), json!(3)])),
            "繼續觀看 測試劇 第 3 集"
        );
    }

    #[test]
    fn new_release_entries_translate_in_english_and_traditional() {
        let entries = [
            (
                "当前 v{version}，已是最新版本",
                "Current v{version}, up to date.",
                "目前 v{version}，已是最新版本",
            ),
            ("官网下载", "Official Download", "官網下載"),
            (
                "官网下载 · 镜像加速",
                "Official Download · Mirror",
                "官網下載 · 鏡像加速",
            ),
            ("GitHub 下载", "GitHub Download", "GitHub 下載"),
            ("编码统一", "Unify codec", "編碼統一"),
            ("编码统一设置保存失败", "Failed to save download codec setting", "編碼統一設定儲存失敗"),
            ("最大并发编码数", "Max Concurrent Encodes", "最大並發編碼數"),
            ("待观看", "To watch", "待觀看"),
            ("搜索观看记录", "Search watch history", "搜尋觀看紀錄"),
            ("没有找到匹配的观看记录", "No matching watch history", "沒有找到符合的觀看紀錄"),
            ("暂无待观看的续作或新集", "No pending sequels or new episodes", "暫無待觀看的續作或新集"),
            ("剧集详情与剧评", "Series details and reviews", "劇集詳情與劇評"),
            ("查看评分与剧评", "View rating and reviews", "查看評分與劇評"),
            ("管理记录", "Manage History", "管理紀錄"),
            ("完成管理", "Done", "完成管理"),
            ("全选当前", "Select All", "全選目前"),
            ("正在删除…", "Deleting...", "正在刪除…"),
            ("删除云端观看记录失败，请重试", "Failed to delete cloud watch history. Please try again.", "刪除雲端觀看紀錄失敗，請重試"),
            ("请选择要删除的云端观看记录", "Please select cloud watch history records to delete.", "請選擇要刪除的雲端觀看紀錄"),
            ("部分或全部云端观看记录未确认删除，请刷新后重试", "Deletion of some or all cloud watch history records could not be confirmed. Refresh and try again.", "部分或全部雲端觀看紀錄未確認刪除，請重新整理後重試"),
            ("删除云端观看记录结果未确认，请刷新后重试", "Could not confirm cloud watch history deletion. Refresh and try again.", "刪除雲端觀看紀錄結果未確認，請重新整理後重試"),
            ("仅读取到部分云端观看记录，未确认删除，请刷新后重试", "Only partial cloud watch history was loaded; deletion could not be confirmed. Refresh and try again.", "僅讀取到部分雲端觀看紀錄，未確認刪除，請重新整理後重試"),
            ("删除云端观看记录后无法核对结果，请刷新重试", "Unable to verify cloud watch history after deletion. Refresh and try again.", "刪除雲端觀看紀錄後無法核對結果，請重新整理重試"),
        ];
        for (key, en, tw) in entries {
            assert_eq!(translate_dynamic("en", key), en, "en: {key}");
            assert_eq!(translate_dynamic("zh-TW", key), tw, "zh-TW: {key}");
        }
        assert_eq!(translate_dynamic("en", "收藏 发现短剧"), "Saved 发现短剧");
        assert_eq!(
            translate_dynamic("en", "已删除 2 条云端观看记录"),
            "Deleted 2 cloud watch history records"
        );
        assert_eq!(translate_dynamic("en", "已选 2 / 5 部"), "Selected 2 / 5");
        assert_eq!(
            translate_dynamic("en", "删除所选 (3)"),
            "Delete Selected (3)"
        );
        assert_eq!(
            translate_dynamic("zh-TW", "已删除 2 条云端观看记录"),
            "已刪除 2 筆雲端觀看紀錄"
        );
        assert_eq!(translate_dynamic("zh-TW", "删除所选 (3)"), "刪除所選 (3)");
    }

    #[test]
    fn formats_placeholders_and_preserves_missing_values() {
        assert_eq!(
            format_message("a {0} b {1} c {2}", Some(&[json!("x"), json!(2)])),
            "a x b 2 c {2}"
        );
        assert_eq!(format_message("plain", None), "plain");
        assert_eq!(
            format_message("safe {version} {0}", Some(&[json!("x")])),
            "safe {version} x"
        );
    }

    #[test]
    fn formats_named_placeholders_like_translator_js() {
        let mut values = HashMap::new();
        values.insert("version".to_string(), "10.1".to_string());
        assert_eq!(
            format_message_map("当前 v{version}，已是最新版本", &values),
            "当前 v10.1，已是最新版本"
        );
        assert_eq!(
            format_message_named("当前 v{version}，已是最新版本", Some(&values)),
            "当前 v10.1，已是最新版本"
        );
        assert_eq!(
            format_message_map("safe {toString} {missing}", &values),
            "safe {toString} {missing}"
        );
        let object = json!({"version": "10.1"});
        assert_eq!(
            format_message_object("当前 v{version}，已是最新版本", Some(&object)),
            "当前 v10.1，已是最新版本"
        );
        assert_eq!(
            format_message_object("safe {toString} {missing}", Some(&object)),
            "safe {toString} {missing}"
        );
        assert_eq!(
            format_message_object("x {0} y {1} z {missing}", Some(&json!(["a", null]))),
            "x a y {1} z {missing}"
        );
        assert_eq!(
            format_message_object("x {version}", Some(&json!("not-an-object"))),
            "x {version}"
        );
        let english = Translator::english().translate("当前 v{version}，已是最新版本", None);
        let zh_tw = Translator::zh_tw().translate("当前 v{version}，已是最新版本", None);
        assert_eq!(english, "Current v{version}, up to date.");
        assert_eq!(zh_tw, "目前 v{version}，已是最新版本");
        assert_eq!(
            format_message_map(&english, &values),
            "Current v10.1, up to date."
        );
        assert_eq!(
            format_message_map(&zh_tw, &values),
            "目前 v10.1，已是最新版本"
        );
    }

    #[test]
    fn grouping_entries_and_templates_translate_trilingually() {
        let entries = [
            ("多集合一", "Group episodes", "多集合一"),
            (
                "大集播放进度",
                "Group playback progress",
                "大集播放進度",
            ),
            ("下一大集", "Next group", "下一大集"),
            (
                "当前大集 · 原集",
                "Current group · Original episodes",
                "目前大集 · 原集",
            ),
            (
                "缓存后续 2 大集",
                "Cache next 2 groups",
                "快取後續 2 大集",
            ),
            ("跨组连播", "Autoplay across groups", "跨組連播"),
            ("组末清已看", "Clear watched after group", "組末清已看"),
            (
                "请填 2 以上的整数",
                "Enter an integer of 2 or more",
                "請填 2 以上的整數",
            ),
            ("切换大集", "Switch group", "切換大集"),
            (
                "连续音画已就绪",
                "Continuous video ready",
                "連續音畫已就緒",
            ),
            ("正在拼接音画", "Joining video and audio", "正在拼接音畫"),
            (
                "已回退到分集播放",
                "Fell back to episode playback",
                "已回退到分集播放",
            ),
            (
                "连续音画读取失败，已切回原集",
                "Failed to read continuous video; switched back to the original episode",
                "連續音畫讀取失敗，已切回原集",
            ),
            (
                "分组设置保存失败",
                "Failed to save grouping setting",
                "分組設定儲存失敗",
            ),
            (
                "没有可释放的原集缓存",
                "No original-episode cache to release",
                "沒有可釋放的原集快取",
            ),
            ("上次清理", "Last cleanup", "上次清理"),
            (
                "每部剧单独设置。组内连续播放，进度条按可播放的原集等分",
                "Set separately for each series. Plays consecutively within a group; the progress bar is divided evenly across playable original episodes.",
                "每部劇單獨設定。組內連續播放，進度條按可播放的原集等分",
            ),
            (
                "优先预取本组剩余内容，再预取后两个大集。最多同时预取两集，会使用网络和磁盘空间",
                "Prefetch the rest of this group first, then the next two groups. Prefetches up to two episodes at a time and uses network and disk space.",
                "優先預取本組剩餘內容，再預取後兩個大集。最多同時預取兩集，會使用網路和磁碟空間",
            ),
            (
                "组内连续播放，开启后自动进入下一大集",
                "Plays consecutively within the group and automatically enters the next group when enabled",
                "組內連續播放，開啟後自動進入下一大集",
            ),
            (
                "按播放顺序为需要转换的分集预转码",
                "Pre-transcode episodes that need conversion in playback order",
                "依播放順序為需要轉換的分集預轉碼",
            ),
            (
                "大集结束时删除本组已播完的原集文件和缓存，跳过的原集保留",
                "Delete files and cache of finished original episodes in this group at group end; skipped original episodes are kept",
                "大集結束時刪除本組已播完的原集檔案和快取，跳過的原集保留",
            ),
            (
                "大集结束后，将永久删除本组已播完的原集下载文件、在线播放缓存和转码缓存。跳过的原集保留。",
                "When the group ends, permanently delete downloaded files, online playback cache, and transcoding cache of finished original episodes in this group. Skipped original episodes are kept.",
                "大集結束後，將永久刪除本組已播完的原集下載檔案、線上播放快取和轉碼快取。跳過的原集保留。",
            ),
        ];
        for (key, en, tw) in entries {
            assert_eq!(translate_dynamic("en-US", key), en, "en: {key}");
            assert_eq!(translate_dynamic("zh-TW", key), tw, "zh-TW: {key}");
        }
        let templates = [
            (
                "第 2 大集 · 11-20 集",
                "Group 2 · Episodes 11-20",
                "第 2 大集 · 11-20 集",
            ),
            (
                "第 2 / 5 大集 · 原第 12 集",
                "Group 2 / 5 · Original episode 12",
                "第 2 / 5 大集 · 原第 12 集",
            ),
            (
                "第 2 大集 · 原第 12 集 · 50%",
                "Group 2 · Original episode 12 · 50%",
                "第 2 大集 · 原第 12 集 · 50%",
            ),
            (
                "连续音画 · 1–10 集",
                "Continuous video · Episodes 1–10",
                "連續音畫 · 1–10 集",
            ),
            (
                "在线预取 1/4 集",
                "Online prefetch 1/4 episodes",
                "線上預取 1/4 集",
            ),
            (
                "后台转码中 2 集",
                "Background transcoding 2 episodes",
                "背景轉碼中 2 集",
            ),
            (
                "另释放拼接临时文件 1.5 GB",
                "Also freed 1.5 GB of temporary join files",
                "另釋放拼接暫存檔案 1.5 GB",
            ),
            ("已释放 1.5 GB", "Freed 1.5 GB", "已釋放 1.5 GB"),
            ("大集 2 · 原12", "Group 2 · Original 12", "大集 2 · 原12"),
            (
                "大集 2/5 · 原第 12 集",
                "Group 2/5 · Original episode 12",
                "大集 2/5 · 原第 12 集",
            ),
        ];
        for (key, en, tw) in templates {
            assert_eq!(translate_dynamic("en-US", key), en, "en: {key}");
            assert_eq!(translate_dynamic("zh-TW", key), tw, "zh-TW: {key}");
        }
        assert_eq!(
            translate_dynamic("en-US", "下载编码器设置无效，请选择自动、显卡加速或仅 CPU"),
            "Invalid download encoder setting; choose Auto, a GPU encoder, or CPU only"
        );
        assert_eq!(translate_dynamic("zh-TW", "取消失败"), "取消失敗");
    }

    struct UniqueKeys;

    impl<'de> serde::Deserialize<'de> for UniqueKeys {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            struct UniqueKeysVisitor;
            impl<'de> serde::de::Visitor<'de> for UniqueKeysVisitor {
                type Value = UniqueKeys;

                fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                    formatter.write_str("a JSON object without duplicate keys")
                }

                fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
                where
                    A: serde::de::MapAccess<'de>,
                {
                    let mut seen = std::collections::HashSet::new();
                    while let Some(key) = map.next_key::<String>()? {
                        if !seen.insert(key.clone()) {
                            return Err(serde::de::Error::custom(format!("duplicate key: {key}")));
                        }
                        let _: String = map.next_value()?;
                    }
                    Ok(UniqueKeys)
                }
            }
            deserializer.deserialize_map(UniqueKeysVisitor)
        }
    }

    #[test]
    fn i18n_assets_have_no_duplicate_keys_and_matching_key_sets() {
        for (name, json) in [
            ("en.json", EN_JSON),
            ("zh-TW.json", ZH_TW_JSON),
            ("templates.json", TEMPLATES_JSON),
            ("templates.zh-TW.json", TEMPLATES_ZH_TW_JSON),
        ] {
            let mut de = serde_json::Deserializer::from_str(json);
            <UniqueKeys as serde::Deserialize>::deserialize(&mut de)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
        }
        let en: HashMap<String, String> = load_json_map(EN_JSON);
        let tw: HashMap<String, String> = load_json_map(ZH_TW_JSON);
        assert_eq!(en.len(), 2557);
        assert_eq!(tw.len(), 2557);
        for key in en.keys() {
            assert!(tw.contains_key(key), "zh-TW missing key: {key}");
        }
        for key in tw.keys() {
            assert!(en.contains_key(key), "en missing key: {key}");
        }
        let templates: HashMap<String, String> = load_json_map(TEMPLATES_JSON);
        let templates_tw: HashMap<String, String> = load_json_map(TEMPLATES_ZH_TW_JSON);
        assert_eq!(templates.len(), 297);
        assert_eq!(templates_tw.len(), 297);
        for key in templates.keys() {
            assert!(
                templates_tw.contains_key(key),
                "zh-TW templates missing key: {key}"
            );
        }
        // Template keys must not collide with SUPPLEMENTAL_I18N either.
        let supplemental: HashMap<String, ()> = SUPPLEMENTAL_I18N
            .iter()
            .map(|(key, _, _)| (normalize_key(key), ()))
            .collect();
        for key in templates.keys() {
            let normalized = normalize_key(key);
            assert!(
                !supplemental.contains_key(&normalized),
                "template conflicts with supplemental: {key}"
            );
        }
    }
    #[test]
    fn supplemental_translation_table_is_complete_and_conflict_free() {
        let base_en: HashMap<String, String> = load_json_map(EN_JSON)
            .into_iter()
            .map(|(k, v)| (normalize_key(&k), v))
            .collect();
        let base_tw: HashMap<String, String> = load_json_map(ZH_TW_JSON)
            .into_iter()
            .map(|(k, v)| (normalize_key(&k), v))
            .collect();
        let mut seen: HashMap<String, (String, String)> = HashMap::new();
        for (key, tw, en) in SUPPLEMENTAL_I18N {
            assert!(!key.trim().is_empty(), "empty supplemental key");
            assert!(!tw.trim().is_empty(), "empty zh-TW value for {key:?}");
            assert!(!en.trim().is_empty(), "empty en-US value for {key:?}");
            let normalized = normalize_key(key);
            if let Some((prev_tw, prev_en)) = seen.get(&normalized) {
                assert_eq!(prev_tw, tw, "duplicate zh-TW conflict for {key:?}");
                assert_eq!(prev_en, en, "duplicate en-US conflict for {key:?}");
            } else {
                seen.insert(normalized.clone(), ((*tw).to_string(), (*en).to_string()));
            }
            if let Some(existing_tw) = base_tw.get(&normalized) {
                assert_eq!(
                    existing_tw, tw,
                    "zh-TW conflict with base table for {key:?}"
                );
            }
            if let Some(existing_en) = base_en.get(&normalized) {
                assert_eq!(
                    existing_en, en,
                    "en-US conflict with base table for {key:?}"
                );
            }
        }
        let english = Translator::english();
        let zh_tw = Translator::zh_tw();
        for (key, tw, en) in SUPPLEMENTAL_I18N {
            assert_eq!(
                english.lookup_exact(key),
                Some(preserve_edge_whitespace(key, en)),
                "missing en-US translation for {key:?}"
            );
            assert_eq!(
                zh_tw.lookup_exact(key),
                Some(preserve_edge_whitespace(key, tw)),
                "missing zh-TW translation for {key:?}"
            );
        }
        assert!(SUPPLEMENTAL_I18N.len() > 600);
    }

    #[test]
    fn dynamic_translation_handles_counts_episodes_and_segments() {
        assert_eq!(translate_dynamic("zh-CN", "第 3 集"), "第 3 集");
        assert_eq!(translate_dynamic("en-US", "第 3 集"), "Episode 3");
        assert_eq!(
            translate_dynamic("en-US", "第 3 集 · 官网"),
            "Episode 3 · Official site"
        );
        assert_eq!(
            translate_dynamic("zh-TW", "第 3 集 · 发现短剧"),
            "第 3 集 · 探索短劇"
        );
        assert_eq!(translate_dynamic("en-US", "共 12 集"), "12 episodes");
        assert_eq!(translate_dynamic("zh-TW", "共 12 集"), "共 12 集");
        assert_eq!(translate_dynamic("en-US", "共 3 部"), "3 series");
        assert_eq!(translate_dynamic("en-US", "共 5 条"), "5 items");
        assert_eq!(translate_dynamic("en-US", "共 2 项"), "2 items");
        assert_eq!(translate_dynamic("zh-TW", "共 2 项"), "共 2 項");
        assert_eq!(translate_dynamic("zh-TW", "共 2 項"), "共 2 項");
        assert_eq!(translate_dynamic("en-US", "共 2 页"), "2 pages");
        assert_eq!(translate_dynamic("en-US", "共 2 頁"), "2 pages");
        assert_eq!(translate_dynamic("zh-TW", "共 2 页"), "共 2 頁");
        assert_eq!(translate_dynamic("en-US", "1 页"), "1 page");
        assert_eq!(translate_dynamic("zh-TW", "共 5 条"), "共 5 則");
        assert_eq!(
            translate_dynamic("en-US", "已看第 4 集"),
            "Watched up to episode 4"
        );
        assert_eq!(translate_dynamic("en-US", "未看 2 集"), "2 unwatched");
        assert_eq!(translate_dynamic("en-US", "已完成 2/5"), "Completed 2/5");
        assert_eq!(translate_dynamic("en-US", "第 2 季"), "Season 2");
        assert_eq!(
            translate_dynamic("en-US", "《发现短剧》第 3 集"),
            "发现短剧 · Episode 3"
        );
    }

    #[test]
    fn dynamic_translation_handles_colon_prefixes_and_templates() {
        assert_eq!(
            translate_dynamic("en-US", "播放失败：官网"),
            "Playback failed: Official site"
        );
        assert_eq!(
            translate_dynamic("zh-TW", "播放失败：官网"),
            "播放失敗：官網"
        );
        assert_eq!(
            translate_dynamic("en-US", "当前清晰度：1080P"),
            "Current quality: 1080P"
        );
        assert_eq!(
            translate_dynamic("en-US", "当前来源：官网"),
            "Current source: Official site"
        );
        assert_eq!(
            translate_dynamic("en-US", "缓存目录：/tmp/cache"),
            "Cache folder: /tmp/cache"
        );
        assert_eq!(
            translate_dynamic("en-US", "保存路径：/tmp/out"),
            "Save path: /tmp/out"
        );
        assert_eq!(
            translate_dynamic("en-US", "已复制：发现短剧"),
            "Copied: Discover"
        );
        assert_eq!(
            translate_dynamic("en-US", "已切换为：官网"),
            "Switched to: Official site"
        );
        assert_eq!(
            translate_dynamic("en-US", "已保存：发现短剧"),
            "Saved: Discover"
        );
        assert_eq!(
            translate_dynamic("en-US", "错误：播放失败：官网"),
            "Error: Playback failed: Official site"
        );
        assert_eq!(
            translate_dynamic("en-US", "已暂停 3 个任务"),
            "Paused 3 tasks"
        );
        assert_eq!(
            translate_dynamic("zh-TW", "已暂停 3 个任务"),
            "已暫停 3 個任務"
        );
        assert_eq!(
            translate_dynamic("en-US", "NAS 提示：最新"),
            "NAS notice: Latest"
        );
        assert_eq!(
            translate_dynamic("en-US", "已复制：https://example.com/a"),
            "Copied: https://example.com/a"
        );
    }

    #[test]
    fn current_language_convenience_wrapper_uses_selected_locale() {
        set_current_language("en-US");
        assert_eq!(current_language(), "en");
        assert_eq!(translate_current("第 3 集"), "Episode 3");
        set_current_language_for("zh-TW", "en-US");
        assert_eq!(current_language(), "zh-TW");
        assert_eq!(translate_current("公告"), "公告");
        assert_eq!(translate_current("播放失败：官网"), "播放失敗：官網");
        set_current_language("zh-CN");
        assert_eq!(translate_current("公告"), "公告");
    }

    #[test]
    fn v10_2_5_to_v10_2_7_strings_translate_in_english_and_traditional() {
        let entries = [
            (
                "当前已开启“纯刷剧模式”，热播推荐、沉浸刷剧与红果账号入口已隐藏；关闭上方“纯刷剧模式”即可恢复显示。",
                "Pure Watch Mode is currently on, hiding Trending, Immersive Feed, and Hongguo Account. Turn off Pure Watch Mode above to restore them.",
                "目前已開啟「純刷劇模式」，熱播推薦、沉浸刷劇與紅果帳號入口已隱藏；關閉上方「純刷劇模式」即可恢復顯示。",
            ),
            (
                "《{0}》在红果账号云端也有观看记录，是否同时删除云端记录？（点“取消”仅移除本机记录）",
                "“{0}” also exists in your Hongguo cloud watch history. Delete the cloud record as well? (Click Cancel to remove only the local record.)",
                "《{0}》在紅果帳號雲端也有觀看紀錄，是否同時刪除雲端紀錄？（點「取消」僅移除本機紀錄）",
            ),
            (
                "已移除《{0}》的本机与红果云端观看记录，视频文件不受影响。",
                "Removed both local and Hongguo cloud watch history for “{0}”. Video files are unaffected.",
                "已移除《{0}》的本機與紅果雲端觀看紀錄，影片檔案不受影響。",
            ),
            (
                "已移除《{0}》的本机观看记录；云端记录未确认删除：{1}",
                "Removed local watch history for “{0}”; cloud deletion could not be confirmed: {1}",
                "已移除《{0}》的本機觀看紀錄；雲端紀錄未確認刪除：{1}",
            ),
            (
                "已移除《{0}》的本机观看记录；云端记录删除失败：{1}",
                "Removed local watch history for “{0}”; cloud deletion failed: {1}",
                "已移除《{0}》的本機觀看紀錄；雲端紀錄刪除失敗：{1}",
            ),
            (
                "请稍后在红果账号页重试",
                "Please try again later on the Hongguo Account page",
                "請稍後在紅果帳號頁重試",
            ),
        ];
        for (key, en, tw) in entries {
            assert_eq!(translate_dynamic("en", key), en, "en: {key}");
            assert_eq!(translate_dynamic("zh-TW", key), tw, "zh-TW: {key}");
        }
        let supplemental = [
            (
                "同时合并弹幕文件（.danmaku.json）",
                "Also merge danmaku files (.danmaku.json)",
                "同時合併彈幕檔案（.danmaku.json）",
            ),
            (
                "（当前分集暂无已下载弹幕）",
                "(No downloaded danmaku for the current episodes)",
                "（目前分集暫無已下載彈幕）",
            ),
            (
                "所选分集暂无可合并的本地弹幕",
                "The selected episodes have no local danmaku available to merge",
                "所選分集暫無可合併的本機彈幕",
            ),
            (
                "已开启自动连播",
                "Auto-play enabled",
                "已開啟自動連播",
            ),
            (
                "已关闭自动连播",
                "Auto-play disabled",
                "已關閉自動連播",
            ),
            (
                "同时删除云端记录",
                "Also delete cloud record",
                "同時刪除雲端紀錄",
            ),
            (
                "仅移除本机记录",
                "Remove local record only",
                "僅移除本機紀錄",
            ),
            (
                "云端观看记录确认",
                "Cloud watch history confirmation",
                "雲端觀看紀錄確認",
            ),
            (
                "ReelShort 为英文海外站，中文关键词可能搜不到内容，建议改用英文剧名或关键词搜索",
                "ReelShort is an English-language overseas site, so Chinese keywords may return no results. Try searching with an English title or keyword.",
                "ReelShort 為英文海外站，中文關鍵字可能搜不到內容，建議改用英文劇名或關鍵字搜尋",
            ),
            (
                "ReelShort 加载超时，请检查网络分流或代理后重试",
                "ReelShort timed out. Check your network routing or proxy and try again.",
                "ReelShort 載入逾時，請檢查網路分流或代理後重試",
            ),
            (
                "ReelShort 连接失败，请检查网络分流或代理设置后重试",
                "ReelShort connection failed. Check your network routing or proxy settings and try again.",
                "ReelShort 連線失敗，請檢查網路分流或代理設定後重試",
            ),
        ];
        for (key, en, tw) in supplemental {
            assert_eq!(translate_dynamic("en", key), en, "en: {key}");
            assert_eq!(translate_dynamic("zh-TW", key), tw, "zh-TW: {key}");
        }
        assert_eq!(
            translate_dynamic("en", "· 已合并弹幕 3 条"),
            " · Danmaku merged: 3"
        );
        assert_eq!(
            translate_dynamic("zh-TW", "· 已合并弹幕 3 条"),
            " · 已合併彈幕 3 則"
        );
        assert_eq!(
            translate_dynamic("en", "弹幕合并失败：boom"),
            "Danmaku merge failed: boom"
        );
        assert_eq!(
            translate_dynamic("en", "（2/5 集含弹幕，无弹幕集数按时长自动隔开）"),
            "(2/5 episodes have danmaku; episodes without danmaku are spaced by duration)"
        );
        assert_eq!(
            translate_dynamic("en", "提醒：当前仅已下载 3 集"),
            "Notice: only 3 episodes downloaded so far"
        );
        assert_eq!(
            translate_dynamic("en", "已检查：共 5 集，当前分集连续完整。"),
            "Checked: 5 episodes; the current selection is continuous."
        );
    }

    #[test]
    fn repeated_dynamic_translation_stays_fast() {
        // Warm up the global translators before timing.
        assert_eq!(
            translate_dynamic("en", "第 3 集 · 官网"),
            "Episode 3 · Official site"
        );
        assert_eq!(
            translate_dynamic("zh-TW", "第 3 集 · 官网"),
            "第 3 集 · 官網"
        );
        let started = std::time::Instant::now();
        for _ in 0..1000 {
            assert_eq!(
                translate_dynamic("en", "第 3 集 · 官网"),
                "Episode 3 · Official site"
            );
            assert_eq!(
                translate_dynamic("en", "播放失败：官网"),
                "Playback failed: Official site"
            );
        }
        let en_ms = started.elapsed().as_secs_f64() * 1000.0;
        let started = std::time::Instant::now();
        for _ in 0..1000 {
            assert_eq!(
                translate_dynamic("zh-TW", "第 3 集 · 官网"),
                "第 3 集 · 官網"
            );
            assert_eq!(
                translate_dynamic("zh-TW", "播放失败：官网"),
                "播放失敗：官網"
            );
        }
        let tw_ms = started.elapsed().as_secs_f64() * 1000.0;
        println!("translate_dynamic 2000 en calls: {en_ms:.3}ms, 2000 zh-TW calls: {tw_ms:.3}ms");
        assert!(
            en_ms < 200.0,
            "1000 en translations took {en_ms:.1}ms (expected < 200ms)"
        );
        assert!(
            tw_ms < 200.0,
            "1000 zh-TW translations took {tw_ms:.1}ms (expected < 200ms)"
        );
    }
}
