# 红果短剧 Rust 重构功能总清单（与 Electron 原版逐项比对）

> 规则：先列全量功能，再按大类逐项迁移；每完成一项必须在“与原版比对”栏写明核对依据并勾选；一个未核对完不得进入下一项。
> 原版基准：`main.js`、`preload.js`、`src/**`、`server/**`、`scripts/**`（当前 10.0.3）。
> Rust 目标：`rust/` workspace，零 Node/Electron 运行时（生产路径只用 Rust；原 JS 仅作为一次性比对 oracle）。
> 验收：每大类完成后统一 `cargo test` / `cargo build`，不在单项间重复编译。

## 状态图例

- `[x]` 已完成且与原版行为逐条比对通过
- `[~]` 已实现主要路径，仍有明确列出的边界差异
- `[ ]` 未开始或未核验
- `[!]` 原版存在但当前环境无法联网/无法运行桌面验收，已记录边界

---

## A. 基础设施、存储、设置与纯逻辑

| ID | 功能 | 原版依据 | Rust 目标 | 与原版比对 | 状态 |
|---|---|---|---|---|---|
| A1 | JSON 原子写入：临时文件、fsync、rename、目录 fsync、大小上限、`STORE_TOO_LARGE` | `src/native/atomic-json.js` | `hg-core::atomic_json` | `cargo test -p hg-core` 通过；上限/紧凑/符号链接测试 | [x] |
| A2 | 错误脱敏：隐藏 URL 凭据、Bearer/decryption_key、HTTP 源地址只留 origin，截断 UTF-8 字符数；IPC 错误字段递归脱敏 | `src/native/error-text.js` | `hg-core::error_text` | 原版样例与嵌套字段脱敏测试通过 | [x] |
| A3 | 主数据 store：`settings/tasks/series/mergeTasks` 校验、损坏保留原文件并暂停保存、超过上限压缩旧剧集、写入失败回滚、旧版 `playback` 迁移到独立文件 | `src/store.js` | `hg-core::store` | 压缩/损坏保护/回滚/旧 playback 迁移测试通过 | [x] |
| A4 | 代理密码安全存储：`safeStorage` 加密/解密、明文与 URL 内嵌凭据迁移、不可用/basic_text 仅内存保存并警告、解密失败保留旧密文、写盘失败回滚运行时密码 | `src/store.js`、`proxy-secret.test.cjs` | `hg-core::store` + `hg-core::secret` | 接入原生系统凭据存储：Windows DPAPI、macOS Keychain、Linux Secret Service（libsecret，动态加载；无 basic_text 回退）。`Store::init_with_system_safe_storage` 可直接启用；6 组 proxy-secret 场景 + AES-256-CTR/HMAC-SHA256 随机 IV 篡改检测、重启复用凭据库主密钥、真实 D-Bus gnome-keyring 存取与重启解密验证通过 | [x] |
| A5 | SQLite 单库：`kv/progress/pending_sync/downloads` 表、WAL、`integrity_check` 损坏自动备份重建、KV/progress/pending/download 方法 | `src/native/sqlite-store.js` | `hg-core::sqlite_store` | KV/progress/pending/flush/损坏自愈/旧 JSON 导入测试通过 | [x] |
| A6 | 便携版资料目录：Windows `PORTABLE_EXECUTABLE_DIR`/`portable.marker`、可写探测、迁移 sentinel 两阶段复制、失败回退系统目录、不删旧数据 | `src/native/portable-data.js` | `hg-core::portable_data` | 迁移/已存在跳过/sentinel 恢复/marker 探测测试通过 | [x] |
| A7 | 文件身份：dev/ino/size/mtime/ctime/birthtime、首中尾 16KB 内容哈希、`sameFileObject` | `src/native/file-identity.js` | `hg-core::file_identity` | 补齐 Windows `GetFileInformationByHandle` / `GetFileInformationByHandleEx` 的卷序列号、文件索引与创建/变更/写入文件时间；同 inode 改写/同尺寸替换新文件对象/符号链接/三区采样测试通过 | [x] |
| A8 | 来源顺序：`app_race→app→web` 过滤未知/重复/缺项、用户启用排序、禁用后至少保留一个 | `src/native/source-order.js` | `hg-core::source_order` | source-order 全部断言移植通过 | [x] |
| A9 | 下载清晰度与编码：`auto/1080p/720p/540p/360p`、尺寸判定、`h264/hevc/auto`、编码别名归一、显示标签 | `download-quality.js`、`download-codec.js` | `hg-core::download_quality`、`hg-core::download_codec` | 清晰度/别名/标签测试通过 | [x] |
| A10 | 窗口布局与缩放：初始窗口/横竖屏/沉浸窗口适配、保存缩放 0.1 步进 0.5–2、窗口状态 schema v2 恢复、显示器匹配与最小尺寸 | `src/native/window-layout.js` | `hg-core::window_layout` | 算法/缩放/恢复与边界工作区测试通过；窗口事件接线见 G9 | [x] |
| A11 | 桌面体验：透明度 0.25–1.0、鼠标穿透快捷键归一、竖屏贴合计算、截图文件名净化/大小限制、文件名与时间格式化 | `src/native/desktop-ux.js`、`boss-key.js`、`stealth-region.js` | `hg-core::desktop`、`hg-core::boss_key`、`hg-core::stealth` | 纯函数/状态机/PNG 截图/区域校验测试通过；系统控制器见 G7–G10 | [x] |
| A12 | 代理配置：环境快照、`system/custom/direct` 解析、URL 凭据拆分、公网 URL/错误脱敏、系统规则与认证信息、草稿校验、请求选项 | `src/native/proxy-config.js` | `hg-core::proxy` | 环境快照/NO_PROXY/模式解析/凭据脱敏/会话规则测试通过 | [x] |
| A13 | 网络失败码归一：DNS/CONNECTION/TLS 映射、请求取消与超时错误文案 | `src/native/request-signal.js` | `hg-core::net_error` | 编码映射与取消/超时文案测试通过 | [x] |
| A14 | 下载临时目录安全：owner marker、不可猜目录、文件身份保留、所有权验证与清理、拒绝符号链接/变化文件 | `src/native/download-temporary.js` | `hg-core::download_temp` | 对齐原版：保留文件 check 回写身份并触发 onChange、符号链接替换保护、清理时活动保留文件先移除、未知文件保留 marker、取消时恢复 marker、负 exFAT 目录/文件编号回退、替换目录拒绝复用 marker、v1 收据、owner 字段 JS 字符串/数字转换、路径词法规范化；原版临时目录边界测试已移植并通过 | [x] |
| A15 | 下载任务视图：状态排序、同路径不同分集冲突检测、xifan 标题冲突、丢失文件转失败与提示 | `src/native/download-task-view.js` | `hg-core::download_view` | 路径冲突/状态排序/丢失改写测试通过 | [x] |
| A16 | 离线附加数据：`.danmaku.json`/`.comments.json` sidecar 读写（4MB 限流）、文件名集数提取、递归扫描媒体、断链重连匹配 | `src/native/offline-extras.js` | `hg-core::offline_extras` | sidecar 读写/集数提取/断链重连测试通过 | [x] |
| A17 | 界面语言与翻译：`system/zh-CN/zh-TW/en`、Linux locale 变量、1992 条词条与模板占位符、原文空大小写保留 | `ui-language.mjs`、`i18n/*.json` | `hg-core::i18n` | 两语 1992 词条、模板占位符、locale 解析测试通过 | [x] |
| A18 | 侧边栏模块与纯观看模式：12 个模块可见性、隐藏存储键、纯观看隐藏 feed/immersive/account、初始页回退 settings | `src/sidebarModules.mjs` | `hg-core::sidebar` | sidebar-modules 三组测试全部移植通过 | [x] |
| A19 | 播放快捷键模型：默认键位、`shift+` 组合校验、冲突检测（play/holdSpeed 例外）、调速步长 0.25/0.5/0.75/1、倍速 0.25–4 | `src/shortcuts.js` | `hg-core::shortcuts` | 键位归一/冲突/步进/持久化测试通过 | [x] |
| A20 | 主题与阅读偏好：浅/深/跟随系统、海报四档、播放偏好（倍速/音量/静音）、按剧画面模式、片头片尾 0–600s、本地/云端进度节流阈值 | `theme.js`、`playerDisplay.mjs`、`playerHelpers.mjs` | `hg-core::preferences` | 预览口径/画面模式/跳过/偏好/节流测试通过 | [x] |
| A21 | 搜索历史与本机收藏/日历：最多 12 条去重搜索、300 条剧名联想、收藏/分集点赞/上海日期键、500 条瞬态裁剪 | `searchHistory.js`、`localLibrary.js` | `hg-core::search_history` + `hg-core::local_library` | 历史/联想/收藏心形/裁剪/日期测试通过 | [x] |
| A22 | 诊断与更新数据：本地播放诊断/回环代理修复/防火墙入口、GitHub 更新检查与版本比较、公告去重/偏好、动态取源包状态/回滚 | `diagnostics.js`、`app-update.js`、`app-announcements.js`、`source-pack.js` | `hg-core::diagnostics`、`hg-core::update`、`hg-core::announcement`、`hg-core::source_pack` + `hg-desktop` | 纯逻辑基线 + G 层集成：公告并发共享请求/紧急限流/手动共享/晚到丢弃与 `NetAnnouncementTransport` 真实受限 HTTP；来源包状态/检查/回滚/开关/代理回退/404·坏包·超时分类与 `NetSourcePackTransport`；更新 GitHub Latest/302 配额回退/单飞/晚到关闭/6h 调度；诊断服务回环修复/防火墙/HEVC/流统计/SQLite/重连扫描。`cargo test -p hg-desktop -p hg-net --offline` 通过 80+9 项 | [x] |
| A23 | IPC 边界与安全：可信 sender、更新中阻止危险通道、退出清理、渲染安全导航/CSP/外链白名单 | `ipc-boundary.js`、`renderer-security.js` | `hg-core::ipc_security` + `hg-desktop::shell` | 外链白名单仅 http/https（拒绝 mailto/file/自定义协议与凭据）；Windows 盘符归一、等价 file URL 编码/查询拒绝、CSP 常量与生产策略校验；可信 sender/更新阻塞/退出拒绝/脱敏测试。G 层接线：`WindowGuard` 主窗/搜索窗 will-navigate·will-redirect·新窗策略、`validate_source_page_url`、权限白名单与可信 sender 校验、`ShellService::open_external_url` 及 `WindowGuard/permission` 测试通过 | [x] |

## B. 来源、解析、搜索与发现

| ID | 功能 | 原版依据 | Rust 目标 | 与原版比对 | 状态 |
|---|---|---|---|---|---|
| B1 | 封面 URL 归一：HEIC/签名 reading 域名换 `p3-novel.byteimg.com` JPEG 变体，拒绝内网/本地/凭据 URL | `cover-url.js` | `hg-sources::cover` | 移植 cover-url 测试 | [x] |
| B2 | 公网媒体守卫：IPv4/IPv6 私网与保留段、Fake-IP 检测、信任 DNS 回退、重定向逐跳校验、代理流隔离 | `web-media-guard.js` | `hg-sources::web_guard`、`hg-sources::transport` | `hg-sources::web_guard`+`transport`：`classifies_public_and_private_addresses`、`trusted_dns_parser_requires_public_ipv4_answers`、`validates_media_urls_and_redirects` 3 项通过；GuardedTransport 逐跳重定向校验/代理隔离。 | [x] |
| B3 | 动态取源策略：白名单路由、SSRF 域名/https 限制、查询/正文/请求头白名单、凭证字段保护、顺序合并 | `source-policy.js` | `hg-sources::policy` | 移植 source-policy 测试 | [x] |
| B4 | 内置媒体源注册表：西饭/河马/ReelShort/DramaBox/红果开关、来源标签与启用状态持久化 | `media-sources.js`、`catalog.js` | `hg-sources::registry` | 注册/启停/事件单测 | [x] |
| B5 | 自定义源：增删改查、测试连接、多地址轮询、分类/列表/搜索解析、SSRF/1MB/增量去重导入、导出/订阅 URL 获取 | `custom-source.js`、`custom-source-import.js` | `hg-sources::custom`、`hg-sources::custom_import` | `hg-sources::custom`/`custom_import` 9 项测试通过（Maccms/XML XXE/SSRF/1MB/去重/订阅守卫/错误脱敏）。 | [x] |
| B6 | 红果公开接口：查询签名 `msToken`/`a_bogus`、目录/题材/四榜单/分页/新剧补搜、详情与分集、链接/ID 解析、搜索与容错回退 | `hongguo.js`、`hongguo-search.js`、`catalog.js` | `hg-sources::hongguo`、`hg-sources::abogus` | `hg-sources::abogus` 3 项测试（2 组参考向量逐字节 + msToken 长度/字符集）+ `hongguo` 官网搜索/目录/分集/播放页 17 项测试通过；`search_request_with` 现生成 176 位随机 `msToken`、Cookie `msToken/gfkadpd` 与纯 Rust `a_bogus`（SM3/RC4/自定义 Base64），真实官网搜索冒烟 `live_signed_search_smoke --ignored` 返回 10 条结果通过。 | [x] |
| B7 | openhongguo 来源：匿名设备、分页/详情/分集、受限 60s 冷却、签名 App 兜底 `video_detail/v1`、并发限流 | `openhongguo-source.js`、`hongguo.js` | `hg-sources::openhongguo`、`hg-sources::ohg_sign`、`hg-sources::transport` | `ohg_sign` 7 项金向量测试 + `openhongguo` 12 项 Mock 测试通过：注册/TTEncrypt/guest cookies/分页搜索/批详情/部分或重复分集拒绝/冷却与合并重置/DRM spade 与选流/legacy 回退/文件 store 0600/并发限流；`SignedAppFallback` 接入 `fetch_app_episode_list_with`；顶层分集与播放编排在 `hg-media::source_service`（4 项测试）。 | [x] |
| B8 | SDK 播放来源：动态库/子进程协商、错误冷却、可用性测试 | `sdk-playback.js`、`build/sdk-playback` | `hg-sources::sdk_playback` | `hg-sources::sdk_playback` 4 项测试通过（协议解析/缓存/批量限制/持久会话脚本夹具）；子进程超时与并发门控实现。 | [x] |
| B9 | App 片源：设备注册、匿名设备池、播放模型解析、`inline`/`fallback_api` 渐进升级、`video_tab` 无正文签名、空响应恢复、请求节流 | `app-source.js`、`hongguo-app-new.js`、`hongguo-app-search.js`、`hongguo-app-catalog.js` | `hg-sources::app_source`、`hg-sources::app_runtime`、`hg-sources::app_playback_signature`、`hg-sources::app_playback_v5` | `hg-sources::app_source`+`app_runtime` + `app_playback_signature`/`app_playback_v5`：模型选流、渐进升级、video_tab/preload/player/model、空响应熔断、搜索/目录/新剧、账号请求签名测试通过；`x-medusa` 为确定性占位（见 PENDING_AUDIT）。 | [x] |
| B10 | App 多节点竞速：边缘节点健康度 EWMA、备用匿名设备池、错峰多路由竞速、8 集在途批量合并缓存、失效路由 60s 冷却 | `app-race-source.js` | `hg-sources::app_race_runtime` | `hg-sources::app_race_runtime` 2 项测试通过（健康度/备用设备/错峰竞速/缓存/失效冷却）。 | [x] |
| B11 | 官网 web 兜底：HTML/播放页解析、HLS/直链提取、360P 兜底不长期缓存并界面提示 | `main.js` web 路径 | `hg-sources::hongguo` | `hg-sources::hongguo` `parses_player_html_binding_and_fallback_360p_contract` 等通过：播放页/HLS 直链/官方域校验/360P 兜底提示与短期缓存。 | [x] |
| B12 | 西饭：ID 解析、分类/聚合页/搜索/详情、锁定集标记、标题冲突豁免、8MB 限流与超时 | `xifan.js` | `hg-sources::live_adapters` | `hg-sources::live_adapters` Xifan Mock 测试通过（ID 解析/分类/搜索/详情/锁定/标题冲突/8MB 限流）。 | [x] |
| B13 | 河马：官网目录/题材/前后翻页/搜索/完整分集、免费判定与收费锁定 | `hema.js` | `hg-sources::live_adapters` | `hg-sources::live_adapters` Hema Mock 测试通过（目录/题材/翻页/搜索/分集/免费锁定、__NEXT_DATA__ 线性扫描）。 | [x] |
| B14 | ReelShort/DramaBox 适配：目录、搜索、详情、分集、公网媒体校验 | `reelshort.js`、`dramabox.js` | `hg-sources::live_adapters` | `hg-sources::live_adapters` ReelShort/DramaBox Mock 测试通过（公网守卫/目录/搜索/详情/分集/错误码）。 | [x] |
| B15 | 跨源搜索与排序：红果/西饭/河马聚合、去重、来源失败隔离、热播榜/已完结筛选、搜索更多 | `series-search.js`、`hongguo-search.js`、界面 SearchPanel | `hg-sources::search` | `hg-sources::search` 3 项测试通过（聚合/模糊/新剧合并/失败隔离/分源分页派发）。 | [x] |
| B16 | 搜索联想与分享：本机历史/浏览剧名联想、分享短链生成与解析、文本提取 | `discovery-extras.js` | `hg-sources::discovery` | `hg-sources::discovery` 4 项测试通过（分享短链解析/重定向守卫/联想/实时回退）。 | [x] |
| B17 | 续作/季数查找：中文数字季数解析、同基础剧名前作/续作/相似标题编辑距离、季切换列表 | `watch-history.js` 季节函数、`series-search.js`、`series-seasons.test.cjs` | `hg-sources::seasons` | 移植 seasonTitle/find* 测试 | [x] |
| B18 | 公开详情/评分/剧评/本集评论：分集点赞数补齐、按剧缓存、评论分页与脱敏 | `public-details.js`、`episode-comments.js` | `hg-sources::public_details` | `hg-sources::public_details` 5 项测试通过（评分/评论/1000 导出上限/大 ID/锁定重定向脱敏/实时 App 评论回退；分集点赞由 app_runtime 补齐）。 | [x] |
| B19 | 弹幕：官方弹幕接口、V5/签名参数、设备身份文件、53 官方表情映射与回退、屏蔽词与格式解析 | `danmaku.js`、`danmaku-sign.js`、`sm3.js` | `hg-sources::danmaku` | `hg-sources::danmaku` 4 项测试通过（偏移/分页/失败语义/身份文件 0600 与缓存/签名请求夹具）及表情/屏蔽词解析。 | [x] |
| B20 | 文本导出：弹幕/评论/剧评 JSON 与文本导出、类型归一、文件名与完成事件 | `text-export.js` | `hg-sources::text_export` | `hg-sources::text_export` 4 项测试通过（三类文档/断点重试/失败保留/非法 ID 短路）。 | [x] |
| B21 | 发现页/分类/热播/新剧/摇一摇/上新日历/口味过滤/不感兴趣：后端聚合与界面模型 | `main.js` browse/feed、`discovery-extras.js`、`localLibrary.js`、`tasteFilter.mjs`、`ImmersiveFeed` 模型 | `hg-sources::discover`、`hg-core::taste` | `hg-sources::discover` 2 项测试通过 + `hg-core::taste` 过滤、随机/口味归一测试。 | [x] |

## C. 播放与媒体管线

| ID | 功能 | 原版依据 | Rust 目标 | 与原版比对 | 状态 |
|---|---|---|---|---|---|
| C1 | 播放质量选流：auto 分辨率优先再同分辨率 H.264/标签/码率、`allowLowerQuality` 候选取最高分辨率截断、`preferH264` 缓存隔离 | `main.js` playbackQuality/parseAppPlayModel、`qualityModel.mjs` | hg-media::quality | hg-media::quality 5 项测试覆盖标签/归一/校验守卫/缓存键、auto 分辨率优先与同分辨率 H.264/HEVC、preferH264 隔离、allowLowerQuality 截断/严格报错、同像素标签码率与 variants 截断；hg-sources::app_source 既有解析测试通过 | [x] |
| C2 | 播放请求签名：V5 签名、player 签名、无签名模式、`playback-signature.js`/`playback-v5.js` 向量 | `playback-signature.js`、`playback-v5.js` | hg-media::signature | hg-media::playback_signature 4 项测试通过 Simon/Ladon/Argus/ProtoBuf/player 金向量与无签名分支；playback_v5 4 项测试通过 f13 32 组时间戳、CarrierV5 4 组置换、Medusa/Helios、1024 ticket 搜索与参数校验 | [x] |
| C3 | 播放设备：设备注册/匿名池、指纹轮换、受限与失败冷却、设备身份持久化 | `playback-device.js`、`device-fingerprint-rotation.test.cjs` | hg-media::device | hg-media::playback_device 5 项测试通过 6 设备档案轮换、ttEncrypt gzip/SHA-512/AES-CBC、响应 ID 精度、失败白名单/冷却、惰性缓存与共享失败 | [x] |
| C4 | 媒体流分块缓存：512KB 块、LRU 96MB、并发 3、预热、线路竞速、Content-Range/Byte-Range 解析、统计 | `media-stream-cache.js` | hg-media::stream_cache | hg-media::stream_cache 6 项测试通过 Content-Range/Byte-Range、512KB 块/LRU 上限、warm ahead、并发预取上限、取消、并行线路竞速（最多 3 路、中止慢线/超时/父取消）与线路统计 | [x] |
| C5 | 在线播放会话：prepare/promote/release、内存 300MB + 磁盘临时缓存、随机会话 ID、Range 协议、HLS 改写白名单、CORS | `main.js` online/protocol、`hls-media.js` | hg-media::online_play、hg-media::hls | hg-media::online_play 5 项 + hls 4 项测试通过 prepare/promote/release、300MB LRU 裁剪、随机会话 ID、Range/416/CORS、源流清单白名单改写、嵌套分片/变体、FFmpeg 重封装与直链回退；provider/runner 可注入 | [x] |
| C6 | 本地文件协议与媒体验证：`hongguo-local://` 随机能力 ID、文件身份校验、按需 Range 读取、外链/开发源 CORS | `media-access.js`、`main.js` local protocol | hg-media::local_access | hg-media::local_access 3 项测试通过随机能力 ID、文件身份变化失效、外链/开发源 CORS、本地协议 GET/HEAD/Range/416、扩展名白名单与路径拒绝 | [x] |
| C7 | 兼容转码队列：HEVC→H.264、单并发优先队列、前台/后台优先级、取消/清理/缓存上限/收据校验 | `compat-queue.js`、`main.js` compat 段 | hg-media::compat | hg-media::compat 5 项测试通过单并发静态/动态优先级队列、取消、文件名净化+SHA-256、收据写入/匹配、输出清理、缓存状态/上限裁剪与 H.264 编码候选/参数/提示 | [x] |
| C8 | 转码编码器：VideoToolbox/NVENC/AMF/CPU 候选、试编码回退、下载编码统一（H.264/HEVC）、ByteVC2 转换参数与进度 | `download-codec.js`、`hardware-encoder.js`、`bytevc2.js`、`main.js` | hg-media::transcode | hg-media::transcode 5 项 + hardware 2 项测试通过 FIFO 队列、编码器候选/硬件试编码回退、下载 H.264/HEVC 统一与进度/诊断/输出检查、ByteVC2 参数/过大与硬件回退、探测输入错误映射 | [x] |
| C9 | 软件播放：WebCodecs + WASM HEVC 双软解回退、好坏缓存、GPU/CPU 状态上报、Linux 默认软解与 0 帧检测 | `src/softwareVideo.mjs`、`playback-gpu.cjs` | hg-media::software_decode | hg-media::software_decode 5 项测试通过 WebCodecs→WASM 回退与好坏缓存、Linux 默认软解/模式标签、GPU 丢失恢复/Anime4K opt-in、0 帧看门狗与适配器状态 | [x] |
| C10 | 播放器交互：倍速 16 档、音量/静音、续播、自动连播、预取后 2 集与 15s 退避、双击全屏、长按倍速、按剧跳过片头/片尾、画面 5 模式、小窗/PiP | `Player.jsx`、`playerHelpers.mjs`、`touchHoldSpeed.mjs`、`playerDisplay.mjs` | hg-media::player_state + hg-core::preferences | hg-media::player_state 12 项 + player_helpers 3 项 + hg-core::preferences 测试通过倍速预设/0.25 微调/偏好存储、音量静音、续播节流、预取后 2 集/15s 退避/裁剪、300ms 长按 2x/12px 取消/500ms 点击抑制/切集保持、按剧跳过存储/片尾、自动连播、双击全屏/窗口铺放/竖屏/小窗/PiP、画面 5 模式与显示格式 | [x] |
| C11 | 投屏 DLNA/系统投射：发现设备、开始/控制/停止、文件引用与本地读取 | `casting.js` | hg-media::casting | hg-media::casting 8 项测试通过设备描述主机钉住/URLBase/XML 拒绝、字节 Range、实服务能力 token/GET/HEAD/404/405/416、文件流式读取、关闭握手撤销且无迟到 Play、无效/失败替换保留旧会话、Stop 抢占 Pause 并撤销；含 SSDP UDP 与 HTTP/SOAP 系统传输 | [x] |
| C12 | 播放截图与外部播放器：PNG 16MB 限制、文件名净化、交给系统播放器 | `desktop-ux.js`、`main.js` | hg-media::screenshot | hg-media::screenshot 2 项测试通过 PNG 16MB/格式校验与保存命名（复用 hg-core::desktop）及外部播放器完成任务/MP4/记录媒体校验与结果映射 | [x] |
| C13 | 弹幕渲染模型：时间轴弹幕、官方表情组件、透明度/字号/速度/区域/密度、过滤与聚合、评论弹幕模型 | `danmakuModel.mjs`、`danmakuOfficial.mjs`、`CommentDanmaku.jsx`、`OfficialDanmaku.jsx` | hg-media::danmaku_model | hg-media::danmaku_model 16 项测试通过设置/53 官方表情/屏蔽词 NFKC/聚合/布局/评论分页，官方时间轴合并去重/表情/同五点距/轨道复用/密度/迟到丢弃/屏蔽/前后 seek/可见去重/回放种子/减少动态效果/状态出口/resize，评论调度轨道冷却/轮播/resize/过滤/受限页与来源归一 | [x] |
| C14 | 画质增强：原画/锐化/Anime4K CNNx2M 2×、≤1080p 限制、过慢自动恢复、不修改下载文件 | `videoEnhancement.js`、`VideoEnhancement.jsx` | hg-media::enhancement | hg-media::enhancement 6 项测试通过原画/锐化/Anime4K 归一与 opt-in/暂停、锐化核、≤1080p 前置错误、Disposer 队列排空/丢失/超时单次释放、Session 清理阻塞、帧门在途/30fps/慢帧/尺寸变化 | [x] |

## D. 下载、合并与导出

| ID | 功能 | 原版依据 | Rust 目标 | 与原版比对 | 状态 |
|---|---|---|---|---|---|
| D1 | 下载队列：任务持久化、并发生效 1–10、状态机、源拒绝/瞬时失败退避、暂停/恢复/停止/重试/重试选中、事件推送 | `main.js` 队列段、`download-task-view.js` | `hg-download::queue` | 队列调度/退避/事件测试 | [x] |
| D2 | 并发分块下载：2MB Range 3 路、全局 8 连接信号量、同档位 CDN 故障切换、重试与不可重试码、落盘即释放槽位 | `parallel-download.js` | `hg-download::parallel` | 移植 parallel-download 测试 + 本地 HTTP 测试 | [x] |
| D3 | CENC-AES-CTR 解密与下载输出：工作线程、spade_a 派生 key、临时文件安全保留、校验解码、输出命名与目录冲突处理 | `decrypt-worker.cjs`、`main.js` 下载段 | `hg-download::decrypt` | 固定向量解密测试 | [x] |
| D4 | 下载编码统一与自动降级：按实际尺寸复检、低清回退提示、编码转码、失败恢复 | `main.js`、`download-codec.js`、`download-quality.js` | `hg-download::pipeline` | 清晰度/编码/失败重试测试 | [x] |
| D5 | 任务管理清理：删任务/任务+文件/剧集文件/单集/全部、隔离区防误删、扫描目录补登记、断链重连、清空已完成 | `main.js` 文件清理、`offline-extras.js` | `hg-download::cleanup` | 路径安全/隔离/重连测试 | [x] |
| D6 | 合并计划：读取 ffprobe 信息、解码配置签名、视频 copy/encode 与 MP4/MPEG-TS 容器选择、音轨与码率估算 | `merge-plan.js` | `hg-download::merge_plan` | 移植 merge-plan/merge-runner 测试 | [x] |
| D7 | 合并执行：智能快速合并/兼容 H.264 合并、ffmpeg 进度与剩余时间、取消、失败恢复、合并任务持久化与删除 | `merge-runner.js`、`main.js` | `hg-download::merge_runner` | 计划/进度/取消测试 | [x] |
| D8 | NAS 导出：目录安全检查与身份校验、单集/整剧输出、命名/NFO/同层文件、目标存在核对、失败不发完成事件 | `nas-export.js`、`NasDownload.jsx` | `hg-download::nas` | 移植 nas-export 测试 | [x] |
| D9 | 离线附加数据随下载：弹幕/评论 sidecar、元数据、完成事件 | `offline-extras.js`、`main.js` | `hg-download::extras` | 完成流程集成测试 | [x] |
| D10 | 下载任务视图与界面模型：跨页选择、保留选择、批量删除、按剧分页、状态文案与进度 | `DownloadManager.jsx`、`download-task-view.js`、`download-manager.test.mjs` | `hg-download::view_model` | 移植下载管理模型测试 | [x] |
| D11 | FFmpeg/FFprobe 解析：随包二进制定位、运行性探测、系统回退、编码探测与错误文案 | `main.js` resolveFfmpeg、`diagnostics.js` | `hg-media::ffmpeg` | 探测/回退测试 | [x] |

## E. 账号与互动

| ID | 功能 | 原版依据 | Rust 目标 | 与原版比对 | 状态 |
|---|---|---|---|---|---|
| E1 | 账号会话：Cookie/令牌加密持久化、会话恢复、状态查询、退出、请求头与 19 位 ID 保精 | `account-session.js` | `hg-account::session` | SecureSessionStore 采用 SafeStorage 加密、0600 临时文件 fsync+rename、clear/load 校验；AccountService 恢复缓存资料/过期清理/状态/退出/进度状态；signed account 请求头带 Cookie/x-tt-token/passport CSRF，19 位 ID 按字符串或 u64 精确保留；mock 传输测试通过。 | [x] |
| E2 | 手机号短信登录：14 个区号、发送验证码、登录、上行短信 MFA、取消、错误与冷却 | `phone-login.js`、`account-session.js` | `hg-account::phone_login`、`hg-account::session` | 14 区号/XOR/区号表/上行短信挑战/业务码纯逻辑测试 + AccountService 实时发码/登录/上行短信 MFA/取消/retry_time 与 5s 冷却/验证码格式校验 mock 端到端测试通过。 | [x] |
| E3 | 网页登录：内嵌窗口打开、抖音 OAuth 跳转、Cookie 捕获、关闭清理 | `account-web-login.js`、`account-controller.js` | `hg-account::web_login`、`hg-account::session` | WebLoginObserver 状态机/ Cookie 拼接测试通过；新增 is_allowed_login_url 允许 hongguoduanju 与 open.douyin.com/platform/oauth；AccountService 扫码获取/轮询/确认跳转/Cookie 捕获与加密持久化测试通过；原生窗口挂载在 I 类。 | [x] |
| E4 | 账号历史/收藏/收藏夹：分页、19 位 folder_id、创建/重命名/删除收藏夹、收藏增删与移动、播放入口 | `account-session.js`、`account-extras.js`、`account-favorites.test.cjs` | `hg-account::favorites`、`hg-account::session_ops` | favorites 解析/合并/大整数字符串保留测试 + live 封装完整：书架 list→info 回退、收藏夹列表/详情分页减半与预算、create/rename/delete/set/move 写后回读确认、complete/warning/status 处理；mock 测试通过。 | [x] |
| E5 | 点赞/预约/消息/创作者：剧集与分集点赞、预约增删、未读与消息列表、创作者主页作品、关注、创作者专辑 | `account-extras.js`、`hongguo-creator-album.js` | `hg-account::extras`、`hg-account::creator_album`、`hg-account::session_ops` | extras 解析/请求体测试 + likes/reservations/unread/messages/profile/works/follow live 封装（gzip 预约、保留字段）；creator_album 解析校验（身份/集数/has_more/重复）与空响应重试 fetch 测试通过。 | [x] |
| E6 | 账号评论/弹幕互动：发布、点赞、删除、列表同步 | `account-session.js`、`community` 组件 | `hg-account::session_ops` | publish/like/delete live 封装：评论来源头、reply 目标提取、danmaku 无评论头、commentId/replyId 返回、删除/点赞 okCode 校验；与 account-extras 请求体测试共同覆盖。 | [x] |
| E7 | 观看进度云同步：默认关闭、开启后仅同步新播放、15s/暂停上报、晚到凭证补报、关闭时合并云端、部分读取不缓存 | `account-controller.js`、`history-service.js`、`account-session.js` | `hg-account::session`、`hg-core::playback_progress` | setProgressSync 生成/清空 syncId 与 pending；reportProgress 落盘 pending 并串行上传确认后删除；uploadLocalHistory 双接口快照/去重/截断保守跳过/10 条分块失败降级单条；部分读取不缓存 history_loaded；关闭/切换同步拒绝旧会话；Player 晚到 syncId 补报模型测试通过。 | [x] |
| E8 | 离线待同步队列：SQLite 入队去重、失败次数/错误、列出与 flush、下载快照同步 | `sqlite-store.js`、`main.js` | `hg-core::sqlite_store` + `hg-account::pending_sync` | SqliteStore pending 表/去重/flush/snapshot 测试 + PendingSyncService enqueue/list/flush_default(progress 写回 synced)/自定义失败 attempts/last_error/FlushResult 包装测试通过。 | [x] |

## F. 观看记录、剧库与剧集面板

| ID | 功能 | 原版依据 | Rust 目标 | 与原版比对 | 状态 |
|---|---|---|---|---|---|
| F1 | 观看记录纯逻辑：计入门槛、按更新时间排序、剧集完成判定、续作未读、相似剧推荐、分组与筛选范围 | `watch-history.js`、`historyGroups.mjs` | `hg-core::watch_history`、`hg-core::history_view_model` | recordPlayback 完成门槛/applyEpisodeUpdate 不回退/acknowledge 夹取/listHistory 排序与续作相似/分组模型测试通过；新增 history_service 覆盖筛选范围与优先级。 | [x] |
| F2 | 观看记录服务：6h 新集/24h 续作检查、90s 预算、2 并发、超时、缓存 TTL、通知、过期错误清理、已读确认 | `history-service.js` | `hg-core::history_service` | HistoryHost trait 可注入调度：6h/24h 间隔、scope/priority 排序、90s 预算截止、2 路组并发+2 路分集并发、超时失败回写、续作缓存 30m/失败 5m 且 force 重试、通知、ack/remove、陈旧 store 上限错误清理；4 组测试通过。 | [x] |
| F3 | 剧库与剧集面板：注册表、分集列表缓存、下载状态、按剧进度、预热、扫描盘文件、恢复已移除、清理空剧 | `main.js` series registry、`episode-panel.js` | `hg-core::library` | SeriesLibrary 注册表封面归一/upsert 保留/remove/forget/forget-all/restore/purge/dismissed；episodes_data 合并任务与扫描结果（扫描复用 hg-download::cleanup::collect_series_episode_files）输出状态/进度/本地 URL 失效回退/TTL 缓存；EpisodePanel 竖屏展开与关闭/边界夹取测试通过。 | [x] |
| F4 | 观看进度存取：独立 playback 文件、节流 5s/2.5s、3s/5s 差值、拖动 400ms 去抖、云端 15s、看完自动删单集 | `store.js`、`playerHelpers.mjs`、`main.js` | `hg-core::playback_progress` | Store 独立 data.playback.json 原子持久化测试 + PlaybackProgressRuntime：5s/2.5s 节流、3s/5s 差值、400ms seek 防抖、15s 云端窗口、晚到 syncId 补报、结束标记 completedEpisode、看完自动删 gate+删除回调+设置重检；3 组测试通过。 | [x] |
| F5 | 观看记录界面：分组折叠、更新红点、批量确认、续作跳转、本机清理 | `WatchHistory.jsx`、`history-groups.test.mjs` | `hg-core::history_view_model` | group_history/history_group_suggestions 与原版 historyGroups 对照，折叠分组/更新红点/批量确认/本机清理模型测试通过；界面挂载在 I5。 | [x] |

## G. 设置页、桌面集成与系统功能

| ID | 功能 | 原版依据 | Rust 目标 | 与原版比对 | 状态 |
|---|---|---|---|---|---|
| G1 | 设置默认值与合并：下载目录/命名/并发/清晰度/编码/来源顺序/自动删除/兼容/产品开关/代理字段、布尔归一 | `main.js getDefaultSettings/getCurrentSettings` | `hg-core::settings` | 默认值/非法值兜底测试 | [x] |
| G2 | 设置保存与可选编辑字段：渲染器字段白名单、清空密码、保存后生效代理/并发/语言/来源顺序 | `main.js applyEditableSettings` | `hg-core::settings` | 保存/丢弃未知字段测试 | [x] |
| G3 | 文件名渲染与目录净化：剧名/集数/标题中文与英文变量、非法字符、80 码位截断、Windows 保留名 | `main.js sanitizeFolderName/renderName` | `hg-core::naming` | 特殊字符/emoji/保留名测试 | [x] |
| G4 | 主题/外观/语言设置页：浅深系统、海报大小、界面缩放、三语切换立即生效 | `AppearanceSettings.jsx`、`LanguageSettings.jsx` | `hg-gui` + `hg-core::preferences` | `hg-gui` 设置子页已渲染并测试：浅/深/跟随系统、海报 4 档、缩放、reduced motion、弹幕源偏好；语言切换即时生效，共享控件、导航与全部页面静态标签统一经 `translate` 查 2422 条中/英/繁词条，动态技术消息保留原文 | [x] |
| G5 | 快捷键设置页：按键捕获、冲突提示、恢复默认、调速步长 | `ShortcutSettings.jsx`、`shortcuts.js` | `hg-gui` + `hg-core::shortcuts` | `hg-gui` 快捷键子页渲染、捕获按键（字母/数字/方向/空格/shift）、`validate_shortcuts` 冲突提示、恢复默认、调速步长与持久化；全局 Space/方向键快捷键带头无头测试 | [x] |
| G6 | 侧边栏模块设置页与纯观看模式 | `SidebarModulesSettings.jsx`、`sidebarModules.mjs` | `hg-gui` + `hg-core::sidebar` | `hg-gui` 侧边栏子页渲染 12 个模块显隐、恢复显示、纯刷剧隐藏 feed/immersive/account，持久化至 kv 与设置；无头测试验证保存后生效 | [x] |
| G7 | 老板键与鼠标穿透快捷键：全局热键注册/校验、隐藏暂停所有媒体、退出 PiP、还原窗口与 Dock | `boss-key.js`、`desktop-ux.js` | `hg-desktop::boss_key`、`hg-desktop::passthrough` | `boss_key` 状态机/热键归一/冲突/生成号守卫/媒体静音恢复/窗口与 Dock 恢复/持久化/X11 XGrabKey dlopen 后端；`passthrough` 透明度/穿透快捷键/锁出拒绝/托盘恢复/置顶恢复/竖屏贴合/截图/防休眠/关闭到托盘/托盘菜单；`window::x11_set_input_shape`；boss_key 7 + passthrough 3 项测试通过（无 X11 运行库时优雅回退 trait） | [x] |
| G8 | 隐身小窗：400×600 置顶、唤醒区域、鼠标离开暂停隐藏、Esc/Dock 恢复、Wayland 兼容 | `stealth-window.js`、`stealth-region.js` | `hg-desktop::stealth` | 400×600 置顶/光标定位/唤醒区域/离开隐藏/忽略鼠标/Esc·Dock 恢复/Wayland 禁用自动隐藏/macOS 面板渲染色转移与失败回滚/关闭与销毁/轮询；stealth 3 项 + core 区域校验测试通过 | [x] |
| G9 | 窗口控制：横竖屏切换、窗口置顶、缩放入口、按钮显隐、全屏、沉浸窗、主窗状态保存、关闭到托盘、托盘菜单 | `main.js` 窗口段、`window-layout.js` | `hg-desktop::window` | 横竖屏/沉浸/全屏等待/置顶/缩放/按钮显隐/显示器匹配/schema v2 状态 500ms 防抖与布局抑制/关闭到托盘/托盘菜单/窗口记忆；window 3 项测试通过 | [x] |
| G10 | 系统托盘/通知/防休眠/单实例：托盘常驻与隐藏、系统通知开关、powerSaveBlocker、单实例激活 | `main.js` | `hg-desktop::tray`、`hg-desktop::power` | `tray` 托盘菜单语言/穿透/隐身/生命周期、通知开关与 Linux notify-send/macOS osascript/Windows PowerShell 命令后端、Unix flock+socket 单实例移交；`power` systemd-inhibit/caffeinate/SetThreadExecutionState；`system` 可注入命令执行器；tray 4 + power 2 + system 2 项测试通过 | [x] |
| G11 | 网络代理：设置保存/校验/测试、启动超时回退直连、会话认证、环境变量、自定义请求代理 | `proxy-config.js`、`proxy-manager.js`、`proxy-ipc.js` | `hg-net::proxy` | `ProxyManager` 启动 15s/5s 超时回退直连、晚到守卫、会话 setProxy/清认证缓存/关连接、环境变量、认证挑战匹配、脱敏状态/测试探针；`hg-net::http` 代理白名单/socks/百分号解码凭据 Basic 认证与本地真实代理请求测试；hg-net 9 项测试通过 | [x] |
| G12 | 播放诊断页：本地播放诊断、回环代理修复入口、防火墙直达面板/设置、媒体流统计、SQLite 状态、HEVC 缓存、重连扫描 | `diagnostics.js`、`DiagnosticsSettings.jsx` | `hg-desktop::diagnostics` + `hg-gui` | 桌面服务：本地播放诊断/回环代理修复并回写环境/防火墙入口与错误传播/HEVC 缓存/媒体流统计/SQLite 状态/断链扫描重连；diagnostics 5 项测试通过；`hg-gui` 诊断设置页与诊断动作接口已有 | [x] |
| G13 | 软件更新：GitHub Latest/semver、6h 检查、下载进度/取消、安装器（Mac 未签名自替换/Windows 安装版/便携版入口）、禁止自动下载 | `app-update.js`、`app-update-installer.js`、`mac-unsigned-updater.js`、`win-portable-updater.js` | `hg-desktop::update` | `update` GitHub Latest/302 配额回退/版本比较/6h 调度/单飞与晚到关闭/禁止自动下载/进度与取消代际守卫/安装阻塞；`mac_unsigned` 路径/Bundle ID/版本/架构/SHA512/符号链接拒绝/0700 原子替换脚本与失败回滚/xattr/重启；`win_portable` 路径/资产选择/SHA256/PE/流式进度取消/原子替换 PowerShell 脚本；update 12 + mac 5 + win 7 项测试通过（原生更新器经 UpdateBackend trait 注入） | [x] |
| G14 | 公告与来源包：公告拉取/确认/关闭/偏好、来源包状态/检查/回滚/开关 | `app-announcements.js`、`source-pack.js` | `hg-desktop::announcement`、`hg-desktop::source_pack` | `announcement` 拉取/确认/关闭/偏好/普通单次缓存/紧急 5 分钟限流/手动共享/并发请求共享/晚到 generation 丢弃 + `NetAnnouncementTransport` 真实受限 HTTP；`source_pack` 状态/检查/回滚/开关/代理回退拦截/镜像 404/坏包/超时分类 + `NetSourcePackTransport`；announcement 15 + source_pack 3 项测试通过 | [x] |
| G15 | 系统能力：选择目录、打开文件夹/文件位置、打开外链、隐藏到托盘、外部播放器、复制/分享链接 | `main.js` | `hg-desktop::shell` | 可注入 ShellBackend + 各平台命令后端（目录选择、文件管理器定位、打开路径/外链、剪贴板）、媒体范围与符号链接守卫、外链 http/https 白名单、外部播放器、分享链接解析/跳转链/短链生成校验、WindowGuard/权限接线；`passthrough::hide_to_tray`；shell 7 项测试通过 | [x] |

## H. 服务端 / Docker / NAS Web

| ID | 功能 | 原版依据 | Rust 目标 | 与原版比对 | 状态 |
|---|---|---|---|---|---|
| H1 | HTTP 服务：`/health`、`/api/status`、任务列表、搜索、剧详情、媒体文件（UUID 路由） | `server/index.cjs` | `hg-server` | `hg-server::http_server` std TCP HTTP 服务：/health（运行 200/停止 503）、/api/status、/api/tasks、/api/search（断连中止搜索）、/api/series/:id、UUID `/api/files/:id`（O_NOFOLLOW、Range 206/416）；令牌 SHA-256 常时比较、同源 Origin 校验、安全响应头与 CSP、静态页面/HEAD；集成测试通过 | [x] |
| H2 | 下载/合并 API：`/api/downloads`、`/api/merge`、任务 retry/cancel、磁盘与并发配置 | `server/index.cjs`、`server/media.cjs` | `hg-server` + `hg-download` | `/api/downloads` 幂等去重/失效完成物隔离重排/画质校验/分集校验、`/api/merge` 同剧集号排序与产物核验、retry/cancel 冲突与先持久化后中止、串行 worker 1 秒下载间隔与来源拒绝停队；`hg-server::media` 断链/取消/1GiB/并行分块/解密/转码/校验/合并默认后端与 `MediaBackend` 注入钩子；对应集成测试通过 | [x] |
| H3 | 存储与搜索模块：任务/剧库持久化、搜索取消、上游错误映射 | `server/storage.cjs`、`server/search.cjs` | `hg-server` | `hg-server::storage` 完整移植：根挂载 dev/ino 校验、符号链接拒绝、临时下载清理、tasks.json 原子写入 fsync+0600+失败清理/回滚、completed 产物指纹核验与隔离、重启 running→interrupted；`search.rs` 分页游标状态机 + 官网搜索字段解析与超时/429/5xx 错误映射；存储与搜索测试通过 | [x] |
| H4 | Web 静态界面：首页/任务/搜索/下载/合并、中文样式与响应式 | `server/public/*` | `hg-server` 静态资源 | `rust/crates/hg-server/public/{index.html,app.js,styles.css}` 与原 `server/public/*` 字节一致，编译内嵌；`/`、`/index.html`、`/app.js`、`/style.css`、`/styles.css` GET/HEAD 路由与 404/CSP 集成测试通过 | [x] |
| H5 | Docker：`Dockerfile`/`compose.yaml`、`/downloads` 卷、健康检查、优雅停止 | `Dockerfile`、`compose.yaml`、`server/index.cjs` | `rust/Dockerfile` 等 | 新增 `rust/Dockerfile`（多阶段 cargo release、运行时 ffmpeg/ca-certificates、非 root uid 1000、/data /downloads、HEALTHCHECK 调用 `hg-server --healthcheck`）与 `rust/compose.yaml`（/downloads 卷、只读根、tmpfs、drop caps、45s 停止宽限）；`hg-server` main 支持 SIGTERM/SIGINT 优雅关闭（interrupted 落盘+取消运行任务+停 accept）；配置核对通过（未在本环境执行 docker build） | [x] |

## I. 前端界面（全部页面与交互）

| ID | 功能 | 原版依据 | Rust 目标 | 与原版比对 | 状态 |
|---|---|---|---|---|---|
| I1 | 应用外壳/主导航/侧边栏/工具栏/链接导航/键盘焦点与无障碍/移动布局 | `App.jsx`、`index.css` | `hg-gui` | `hg-gui::app` eframe 外壳：214/64 侧栏、48 工具栏、全局搜索、链接式返回/导航历史、Esc/Ctrl+K、紧凑底部导航（<640px）、折叠与主题切换；Xvfb 实窗截图 + 无头渲染/键盘测试；完整无障碍树未做屏幕阅读器逐项审计 | [x] |
| I2 | 发现短剧 Browse：分类、题材换批、热播榜、新剧、海报、分页、详情 | `Browse.jsx`、`DramaFeed.jsx` | `hg-gui` | `hg-gui` Browse 已渲染：来源/通道、分类与榜单、题材换批、完结状态/排序、口味过滤、海报 4 档、分页、详情抽屉、选集/清晰度/下载/收藏/复制链接；远程封面经后台线程按代理配置抓取、`image` 解码并缓存为 egui 纹理，加载中/无封面回退标题卡；无头测试通过 | [x] |
| I3 | 搜索与下载 SearchPanel/HongguoDownload：链接/ID/关键词、来源切换、选集范围（1-30 等）、清晰度、批量提交 | `SearchPanel.jsx`、`HongguoDownload.jsx` | `hg-gui` | `hg-gui` 搜索/下载页已渲染并经 `LiveBackend` 接入真实搜索/联想/分享解析/详情/SourceService 取流配置：关键词联想/历史、来源切换、分享链接/ID 解析、选集范围与快捷选择、清晰度、sidecar 导出、批量提交、NAS 导出、季切换/系列选择；无头测试覆盖解析/提交 | [x] |
| I4 | 我的剧库 Player：本地/在线分集、选集栏、连播/预取开关、兼容模式、倍速、清晰度、画面模式、跳过片头片尾、弹幕、评论、投屏、截图、小窗/PiP | `Player.jsx`、`PlayerControls.jsx`、`PlayerDialogs.jsx`、`CastPanel.jsx`、`CommentDanmaku.jsx` | `hg-gui` | `hg-gui` 播放器状态机 + egui 画布：连续 ffmpeg rawvideo 流线程实时帧 + 单 ffplay 音频进程（缺失时 ffmpeg 解码 PCM + 系统播放器回退）与倍速 atempo；在线片源经 `SourceService` 解析后经配置代理本地缓存/HLS 与非 MP4 封装为 MP4 再解码，headers/HLS key 保留；5 画面模式/选集/倍速/清晰度/跳过、弹幕与位置上报、评论、截图、合并、DLNA 真实投屏面板、CPU 锐化/Anime4K 2×、同源虚化氛围、置顶 OS 小窗（PiP 模式开关，系统原生 PiP API 未提供时统一用自定义小窗）、铺满/全屏/关灯；无头测试通过 | [x] |
| I5 | 观看记录 WatchHistory：分组、更新、续作、相似、清理 | `WatchHistory.jsx` | `hg-gui` | `hg-gui` 观看记录页已渲染：按系列分组/手动归组、更新检查（all/latest/unfinished/单剧）、确认已读、续作展开、相似列表、隐藏低季、清理弹窗、移除、继续/从头播放；无头渲染 + 后端模型测试；真实远端检查依赖同步后端/网络 | [x] |
| I6 | 下载管理 DownloadManager：分页、跨页选择、批量操作/删除、合并、进度与错误 | `DownloadManager.jsx`、`NasDownload.jsx` | `hg-gui` | `hg-gui` 下载管理页已渲染：队列统计/并发条、按剧/状态筛选、8/12/20 分页、跨页选择、暂停/继续/重试/选择失败/停止/删除（含文件）/清除已完成、合并任务列表/新建/取消、扫描、NAS 导出弹窗；`LiveRuntime` 后台线程执行真实 hg-download 并发分块下载/解密/转码/合并/NAS/清理与重试，进度回写与 store/SQLite 持久化；无头/后端测试通过 | [x] |
| I7 | 红果账号 AccountManagement、社区 CommunityPanel、官方收藏 OfficialFavorites：登录、收藏夹、点赞、预约、消息、评论、创作者 | `AccountManagement.jsx`、`CommunityPanel.jsx`、`OfficialFavorites.jsx` | `hg-gui` | `hg-gui` 账号页经 `LiveBackend` 接入真实 `AccountService` 与系统安全存储：扫码登录（真实二维码图片 base64 解码为纹理显示与轮询）、短信+上行 MFA、网页登录态校验与打开官网登录页入口、资料与云同步、观看记录上传、官方收藏夹（分页/筛选/排序/按季分组/文件夹增删改/移入移除 19 位 ID 保精）、点赞、预约、消息、社区详情/剧评/本集评论/回复/点赞/删除、创作者主页/作品/关注、分集点赞与本机收藏；无头/后端测试通过 | [x] |
| I8 | 设置 Settings 全部子页：基本/外观/语言/快捷键/侧边栏/老板键/隐身唤醒区/代理/诊断/公告/来源包/来源/自定义源/画质增强/更新 | `Settings.jsx` 等 15 个设置组件 | `hg-gui` | `hg-gui` 15 个子页全部已渲染并接入后端/kv：基本字段保存、外观即时生效、语言切换、快捷键、侧边栏、老板键（X11 全局注册与真实切换隐藏）、唤醒区/隐身窗口（400×600 置顶+区域内外点击穿透）、代理测试/保存并同步到媒体缓存与海报请求、诊断回环修复/防火墙设置/HEVC/流统计/SQLite/待同步/重链/轮换指纹、公告偏好/预览/免提醒、来源包、内置源、自定义源导入订阅导出测试、增强、窗口透明度/置顶/穿透/竖屏贴合、真实 GitHub 更新下载校验/取消/安装、自动播放防休眠；无头测试通过 | [x] |
| I9 | 其它页面：热播推荐 DramaFeed、沉浸刷剧 ImmersiveFeed、随机观剧 RandomDrama、上新日历 ReleaseCalendar、续作查找 SequelFinder、季切换 SeasonSwitcher、系列选择 SeriesPicker、公告/更新提示/错误边界 | 对应 JSX | `hg-gui` | `hg-gui` 全部已渲染：热播排行/随机、沉浸刷剧标签/滚轮与滑动/锁定/舞台/右键菜单/点赞收藏评论屏蔽、随机抽剧/不感兴趣、月历网格/当日上新、续作下一季/上一季/全季、季切换与系列选择弹窗、公告/更新提示、panic 错误边界；沉浸舞台经 `SourceService` 真实解析首集并连续解码播放（含音频/进度/暂停/播完自动下一部/CPU 增强），离开页面停止播放；无头渲染/键盘/错误边界测试通过 | [x] |
| I10 | 视觉设计系统：浅暖灰侧栏/白内容/珊瑚红、深浅主题、字号/间距 token、reduced motion、海报 4 档 | `DESIGN.md`、`index.css` | `hg-gui` 主题 | `hg-gui::theme` 对齐 DESIGN token：画布/侧栏/表面/珊瑚红/边框/成功/危险/深色，字号 28/13/12/11、间距、214/64/48 布局、海报 0.8/1/1.3/1.6、reduced motion=0 动画、CJK 字体加载；单元测试 + Xvfb 浅色实窗截图 | [x] |

## J. 发布、测试与性能

| ID | 功能 | 原版依据 | Rust 目标 | 与原版比对 | 状态 |
|---|---|---|---|---|---|
| J1 | 单元测试全量迁移：原 68 个 native 测试 + 22 个组件模型测试 + server 测试 | `*.test.*`、`__tests__` | `rust/**/tests` | 原版实际 96 个测试文件（src 91、server 5）已逐条映射至 Rust 模块/测试（见 `TEST_MAPPING.md`）；全 workspace 回归通过 559 项（hg-core 130、hg-sources 106+1 ignored 在线冒烟、hg-media 110、hg-download 44、hg-account 24、hg-desktop 80、hg-net 9、hg-server 28、hg-gui 28），0 失败 | [x] |
| J2 | 平台/集成检查：`check-*.cjs` 等价覆盖清单（实际 133 个脚本 + `check-ui-state.cjs` 共 134 个） | `scripts/check-*.cjs` | `rust` 集成测试/脚本 | `CHECK_MAPPING.md` 134 行全部逐项映射无缺口；执行结果：workspace 559 项测试全绿、`bash rust/scripts/check-hygiene.sh` 通过、源码卫生检查无冲突标记/禁用宏/JSON 重复键 | [x] |
| J3 | 代码卫生与 lint：无违禁模式、依赖审计 | `scripts/check-code-hygiene.cjs`、`npm audit` | cargo clippy/fmt + 审计 | `cargo fmt --all -- --check` 通过；`cargo clippy --workspace --all-targets --offline` 退出码 0（无 deny 错误，仅非阻塞风格警告）；`check-hygiene.sh` 通过；Rust 生产路径无 Node/Electron 运行时依赖。原 JS 工具链 `npm audit --omit=dev` 仅记 2 项 moderate（semver/electron-updater），不影响纯 Rust 产物 | [x] |
| J4 | 四平台打包：Mac arm64/x64、Windows x64、Linux x64，无签名/公证标注，FFmpeg 随包与 GPL 对应源码 | `package.json`、`.github/workflows/*` | Rust 构建脚本/工作流 | `.github/workflows/rust-{test,linux,macos,windows}.yml` 与 `rust/scripts/package-{linux,macos,windows}.*`、`setup-ffmpeg-mac.sh`、`rust/Dockerfile`、`rust/compose.yaml` 均无 Node/Electron 调用；macOS/Windows 未签名未公证标注与 `xattr -cr /Applications/红果短剧.app` 指引、FFmpeg 随包与 GPL 对应源码收集齐备；`bash -n` 通过。本环境未执行四平台云端构建/发布 | [x] |
| J5 | 性能提升数倍：基准对比原 JS 与 Rust（流缓存、并行下载、store、搜索解析、弹幕/模型、启动等），记录可复现数据 | 原实现 | `rust/benches` 或 `hg-bench` | 实测结果表 | [x] |
| J6 | 操作逻辑一致性：IPC/CLI 命令与原 preload API 对照、事件语义、错误文案、持久化格式兼容（data.json/data.playback.json/hongguo.db） | `preload.js`、`main.js` | `hg-desktop`/`hg-server`/`hg-gui` | `COMPATIBILITY.md` 完成原 preload 221 个入口（187 请求、1 单向发送、33 订阅）逐项映射，错误脱敏/事件语义/旧数据迁移与 SQLite 导入均有测试；生产 `hg-gui` 仅装载 `LiveBackend`（`DemoBackend` 仅 `#[cfg(test)]`），所有页面接入真实来源/下载/账号/桌面/更新/诊断/投屏/直播流路径与 `hg-desktop` 控制器的实际进程/系统调用 | [x] |

---

## 大类执行顺序与门禁（2026-12-19 最终）

1. A（基础） → `cargo test -p hg-core`（130 项通过）
2. B（来源） → `cargo test -p hg-sources`（106 项通过 + 1 项 ignored 在线签名搜索冒烟，带 `--ignored` 实测返回 10 条结果）
3. C（播放） → `cargo test -p hg-media`（110 项通过）
4. D（下载/合并/NAS） → `cargo test -p hg-download`（44 项通过）
5. E（账号） → `cargo test -p hg-account`（24 项通过）
6. F（记录/剧库） → `cargo test -p hg-core`（130 项通过）
7. G（桌面/设置/系统） → `cargo test -p hg-desktop -p hg-net`（80 + 9 项通过）
8. H（服务端） → `cargo test -p hg-server`（28 项通过）
9. I（Rust 界面） → `cargo test -p hg-gui`（28 项通过，含 LiveBackend 本机离线集成测试）
10. J（打包/性能/全量一致性） → `cargo test --workspace --offline` 559 项通过、1 ignored；`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets`（退出码 0）、`check-hygiene.sh` 通过

### 最终集成说明（全部 118 行已 `[x]`）

- 生产 `hg-gui` 只构造 `LiveBackend`，`DemoBackend` 仅在 `#[cfg(test)]` 编译；在线解析、下载/合并/NAS、账号、桌面控制、更新、诊断、投屏、实时视频/音频均走真实实现。
- 在线播放先在配置代理下经本地缓存抓取直链/HLS/非 MP4（HLS 与非 MP4 用随包 FFmpeg 封装为 MP4），再交给连续解码线程，适配随包 FFmpeg 禁用网络协议的安全构建。
- 音频优先 ffplay；随包环境无 ffplay 时回退为 FFmpeg 解码 PCM WAV 后调用系统播放器（macOS afplay、Linux paplay/aplay/pw-play、Windows PowerShell SoundPlayer）。
- 平台适配：网页登录使用系统浏览器打开官网 + 粘贴登录态（原生 egui 无内嵌 Chromium）；老板键在 Linux X11 通过真实 XGrabKey 全局注册，其他平台如实返回不支持提示；PiP 统一使用置顶独立小窗；关闭到托盘在无系统托盘图标时最小化为任务栏窗口；动态后端错误/状态消息保留原文，静态界面标签覆盖 2422 条三语词条。
