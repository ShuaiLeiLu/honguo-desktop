# Rust 重构最终核对记录

2026-12-22 · 原版 10.1.0（f60f294）· Rust workspace 全量对齐与代码审核快照

## 结论

- 原清单 [FEATURE_INVENTORY.md](FEATURE_INVENTORY.md) 共 118 行：118 行 `[x]`、0 行 `[~]`、0 行 `[ ]`，并已同步原版 `10.0.4`–`10.1.0` 全部增量功能与修复。
- 生产运行路径为纯 Rust：`hg-gui`（eframe/egui 原生桌面）、`hg-server`（std TCP HTTP）、`hg-desktop`/`hg-net` 桌面与网络服务库；无 Node/Electron 运行时依赖。原 JS 仅作为一次性比对 oracle 与基准对照。
- 全 workspace 最终验证：`cargo test --workspace --offline` **656 passed / 0 failed / 1 ignored**（相对 10.0.3 收官版本再净增 32 项针对 `10.0.4–10.1.0` 的单测与无头 UI 回归测试；ignored 为需联网的 `live_signed_search_smoke`）。
- `cargo fmt --all -- --check` 通过；`cargo clippy --workspace --all-targets --offline` 退出码 0（无 deny 错误）；`bash rust/scripts/check-hygiene.sh` 通过（无冲突标记、禁用宏、JSON 重复键）。
- `hg-gui` 全量 57 项测试 1.61 秒通过，直接未翻译硬编码中文 UI 扫描为 0；本轮未提交或推送任何更改。

## 最终测试分项

| Crate | 测试数 | 主要覆盖 |
|---|---:|---|
| hg-core | 143 | 原子写入/脱敏/Store/A4 系统凭据加密/SQLite/便携与 Electron 旧数据自动无损迁移(含 SQLite WAL/SHM 严格同源)/文件身份/布局/桌面/代理/来源/清晰度/`max_concurrent_transcode`（1–8）/官网下载页 `DOWNLOAD_PAGE_URL`/偏好/三语词库（基础 2,460 + 模板 265 + 补充词条）与 `OnceLock` 缓存动态翻译/观看记录/历史/剧库/进度/诊断/更新/公告/来源包/IPC 安全 |
| hg-sources | 116 + 1 ignored | 封面/公网守卫/策略/内置源/自定义源/官网签名搜索/openhongguo/SDK/App/App 竞速/26 款机型设备档案与动态 `deviceProto`/UA/`reset_playback_state`/`clear_response_cache`/真实 `buildMedusa`（AesV3+xmxor+keyHash+SM3）逐字节黄金向量/web 兜底/西饭/河马/ReelShort/DramaBox/搜索聚合/联想分享/详情评论/弹幕/导出/发现/文本/签名 |
| hg-media | 116 | 选流/签名/26 款设备档案与轮换/流缓存/在线播放会话/本地协议/可配置 1–8 并发编码信号量/FFmpeg 编码器探测缓存与 HEVC 缺失提示（含 `hevc_qsv`/`hevc_mf`/`hevc_vaapi`）/软解/播放器状态/投屏/弹幕模型/画质增强/ffmpeg/SourceService 编排 |
| hg-download | 50 | 队列/并行分块与真实 HTTP 206 `Content-Range` 分块校验（5 MB 多路下载 SHA-256 闭环）/解密/可配置并发编码与 ByteVC2→HEVC 前置检查/清理/合并执行/NAS/附加数据/临时目录安全 |
| hg-account | 35 | 安全会话/SMS 登录/网页登录/真实 `buildMedusa` 账号与创作者目录签名（零占位符）/云端观看记录已删防复活（`is_delete`/`is_deleted`/`delete_status` 与全零 ID 拒绝）、未截断 `full_history`、单条与批量删除（19 位保精 `history_delete_payload`）及完整回读核验边界/收藏夹写后回读/互动/创作者/云进度同步/离线待同步 |
| hg-desktop | 102 | 三平台原生全局热键/三平台原生系统托盘/独立隔离浏览器 CDP 自动捕获 Cookie 网页登录/单实例锁/隐身小窗/窗口控制/诊断/公告/来源包/更新器（`open_download_page` 官网镜像 `jaoktom.cv`、302 与跟随重定向 URL 校验、Windows 便携版 40/12/8 次重试与环境变量清理/错误分类/`CREATE_NO_WINDOW`）/Shell/WindowGuard |
| hg-net | 9 | ProxyManager 超时回退/认证缓存/环境/脱敏/本地真实代理 Basic 认证/重定向与守卫传输 |
| hg-server | 28 | HTTP 路由/Range/UUID 文件/令牌与同源/CSP、下载/合并 API、存储与搜索、Web 静态页、优雅停止 |
| hg-gui | 57 | `10.1.0` 版本对齐/外壳/全部 12 页面/15 设置子页（含最大并发编码数与官网下载入口）/独立 OS 画中画悬浮小窗/非阻塞渐进媒体缓存/流式 PCM 音频管道/后台解码线程画质增强/沉浸刷剧右侧「剧集详情与剧评 \| 评论」双标签抽屉/观看记录搜索与「待观看」筛选/下载管理「编码统一」开关/账号云端观看记录管理与删除确认/更新弹窗官网镜像与当前版本号/原生托盘与三平台全局热键/旧版 Electron 数据自动迁移/全页面三语切换 |

## 本轮深度补齐与代码审核修复清单

1. **消除全部签名占位符（WP1）**：彻底移除 `hg-sources/src/app_runtime.rs` 的 `account_medusa_placeholder`、`hg-account/src/http.rs` 的 `build_medusa_placeholder` 以及 `hg-account/src/creator_album.rs` 的空 `x-medusa`，全部换为与原版 `src/native/app-source.js` 逐字节一致的真实 `buildMedusa`（AesV3 + xmxor + keyHash + SM3），同步修正 `x-gorgon` RC4、`x-helios` 许可证与 32 位随机范围、GET/POST 方法区分。
2. **三平台原生桌面能力全补齐并全接线（WP2 + WP5）**：
   - 全局老板键与鼠标穿透热键：Linux X11 + Windows `RegisterHotKey`（含 `PeekMessageW` 队列预建）+ macOS Carbon `RegisterEventHotKey` 全平台实现并通过离线跨平台类型核验；含双向冲突检测与保存失败回滚；
   - 原生系统托盘：Linux AppIndicator/GtkStatusIcon + Windows `Shell_NotifyIconW`（唯一窗口类名）+ macOS `NSStatusBar`（18×18 图标缩放与引用计数安全）；开启托盘关闭时真正隐藏主窗口而非仅最小化；
   - 自动网页登录窗口：隔离 0700 临时 profile 启动独立窗口 + 纯 Rust RFC6455 WebSocket 轮询 CDP 自动捕获 `sessionid`/`sessionid_ss` 并自动完成登录和关闭窗口（不再强制手动粘贴 Cookie，仅在折叠区保留无浏览器备用入口）；
   - 单实例锁与旧版 Electron 数据无损自动迁移：`resolve_runtime_data_dir` + `ensure_legacy_data_migrated`（确保 `hongguo.db` 与 `-wal`/`-shm` 严格同源、原子落盘、绝不修改原 Electron 文件）。
3. **流畅媒体流、低延迟音频与独立系统画中画（WP3 + WP6）**：
   - 在线播放改用非阻塞 `prepare_media_async` + 512 MB LRU 渐进缓存（faststart MP4 约 105 ms 首帧起播），彻底消除切集阻塞 UI；
   - 随包禁用 `ffplay` 环境下改为流式 PCM 管道音频（Linux `pw-cat`/`paplay`/`aplay` 60–103 ms 起播、零临时 WAV 文件；macOS/Windows 低延迟滚动分片）；
   - 锐化 / Anime4K 2× 与氛围模糊全部迁入后台解码线程（定点数复用缓冲，640×360 锐化 905 FPS、Anime4K 2× 174 FPS），切换增强无需重启解码进程；
   - 通过 `egui::Context::show_viewport_immediate` 弹出独立置顶可缩放 OS 画中画悬浮小窗，退出小窗不影响主窗口。
4. **全量三语与性能瓶颈彻底清理（WP4 + WP7 + WP8 + WP9 + WP10）**：
   - `hg-core::i18n` 扩充至 3,137 条静态词条 + `translate_dynamic` 动态格式化翻译，并用 `OnceLock` 单例缓存 `Translator` 与热路径正则（修复切换英文/繁体后单帧卡顿数秒的性能缺陷，2,000 次翻译仅 ~22 ms）；全部 GUI 页面扫描 0 处直接未翻译中文；
   - 修复实测暴露的 `hg-download::parallel::request_media_http` HTTP 206 `Content-Range` 分块校验条件反置 Bug，实测 24 MiB 多路并发下载达 `1,624.73 MB/s`（2.11× 提速）；
   - 修复 `LiveBackend` 离线模式未短路首帧网络请求及 Linux 首选 19 MB 大字体问题，`hg-gui` 冷启动从 `24.46 s` 降至 `1.44 s`、Peak RSS 从 `243.7 MB` 降至 `139.7 MB`。

## 映射与基准

- [TEST_MAPPING.md](TEST_MAPPING.md)：原版 96 个测试文件逐文件映射。
- [CHECK_MAPPING.md](CHECK_MAPPING.md)：原版 134 个检查脚本逐项映射。
- [COMPATIBILITY.md](COMPATIBILITY.md)：原 `preload.js` 221 个入口逐方法映射与旧数据兼容记录。
- [BENCHMARKS.md](BENCHMARKS.md)：2026-12-21 最新全维度实测对比（算法 1.31×–13.71×、并发下载 2.11×、CPU 增强 174–905 FPS、冷启动 1.44 s / 139.7 MB RSS）。

## 发行与平台约束说明

- `.github/workflows/rust-{test,linux,macos,windows}.yml`、`rust/scripts/package-{linux,macos,windows}.*`、`setup-ffmpeg-mac.sh`、`rust/Dockerfile`、`rust/compose.yaml` 无 Node/Electron 调用。
- 本机为 Linux arm64 环境，Windows / macOS 平台原生模块已做离线类型与符号核验，但最终安装包构建须按 `AGENTS.md` 规则在 GitHub Actions 四平台云端流水线执行并直传 Draft Release。
- 本轮未执行 `git commit` 或 `git push`，遵循 `AGENTS.md` 发行与推送规则。
