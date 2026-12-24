<p align="center">
  <img src="build/icon.png" alt="红果短剧桌面版图标" width="112" height="112">
</p>

<h1 align="center">红果短剧 · 桌面版（Rust 重构版）</h1>

<p align="center">
  <strong>纯 Rust 打造的跨平台短剧桌面客户端：找剧、沉浸刷剧、账号同步、多线程下载与整剧合并一站完成。</strong>
</p>

<p align="center">
  基于原版 Electron + React 桌面端全量重构为纯 Rust 原生应用（<code>egui/eframe</code> + 内置 SQLite）。<br>
  零 Node.js / Electron 运行时依赖 · 完整对齐原版 v10.2.7 全部功能 · 自动无损迁移旧版用户数据。
</p>

<p align="center">
  <a href="https://jaoktom.cv/"><img alt="进入官网高速下载 (jaoktom.cv)" src="docs/assets/btn-download-site-zh.svg" height="52"></a>
  &nbsp;&nbsp;
  <a href="https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest"><img alt="进入 GitHub 附件页" src="docs/assets/btn-download-github-zh.svg" height="52"></a>
</p>

<p align="center">
  <a href="https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest"><img alt="版本 v10.2.7" src="https://img.shields.io/badge/version-v10.2.7-c8383d?style=flat-square"></a>
  <img alt="纯 Rust 原生" src="https://img.shields.io/badge/built_with-Rust_%2B_egui-dea584?style=flat-square&logo=rust&logoColor=white">
  <img alt="四平台支持" src="https://img.shields.io/badge/platforms-Mac_arm64%2Fx64_%C2%B7_Win_x64_%C2%B7_Linux_x64-55746b?style=flat-square">
  <img alt="755 项自动化测试通过" src="https://img.shields.io/badge/tests-755_passing-2f6f62?style=flat-square">
  <a href="LICENSE"><img alt="GPL-3.0 许可证" src="https://img.shields.io/badge/license-GPL--3.0-555555?style=flat-square"></a>
</p>

<p align="center">
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>

<p align="center">
  <a href="#项目来源与重构声明"><strong>重构声明</strong></a> ·
  <a href="#核心功能">核心功能</a> ·
  <a href="#实测性能对比">性能对比</a> ·
  <a href="#项目架构">架构说明</a> ·
  <a href="#下载与安装">下载与安装</a> ·
  <a href="#从源码构建">从源码构建</a> ·
  <a href="#常见问题">常见问题</a> ·
  <a href="#致谢与许可证">致谢与许可</a>
</p>

---

## 项目来源与重构声明

> [!NOTE]
> **从原版本重构而来**
>
> 本 Rust 版本系基于原版 Electron + React + Node.js 桌面项目 **[`jackotom/hongguo-drama`](https://github.com/jackotom/hongguo-drama)**（已完整对齐至 **v10.2.7**）进行的全量纯 Rust 原生重构。
>
> - **功能与操作 100% 对齐**：原版全部 118 项桌面功能、多源取流与签名协议、账号云同步及桌面交互均已在 [`rust/`](rust/) 工作区中以纯 Rust 完整复现，生产路径零 Node/Electron 运行时依赖。
> - **旧版数据无缝迁移**：从原版 Electron 升级至 Rust 版时，首次启动自动探测并原子复制旧版 `userData`（`data.json`、`hongguo.db` 及同源 `-wal`/`-shm`、账号会话、来源包等），**绝不修改或删除原版文件**。
> - **延续开源许可与上游致谢**：继续遵循原项目 **[GPL-3.0](LICENSE)** 协议并完整保留所有上游项目与贡献者署名；原版 Electron 源码仍保留在仓库根目录供行为对照与性能基准复现，详细功能映射与核对记录见 [`docs/rust-rewrite/`](docs/rust-rewrite/)。

---

## 核心功能

| 模块 | 核心能力 |
|---|---|
| **统一找剧与自定义源** | 在同一界面搜索红果、西饭、河马与自定义播放源；支持分类筛选、热播榜、搜索联想、分享链接 / 19 位剧集 ID 解析、上下季检索，以及自定义源批量导入导出（兼容苹果 CMS V10 XML 与 HLS）。 |
| **原生播放与沉浸刷剧** | 26 款设备指纹多节点竞速取源（含 5 节点匿名设备注册容灾）、512 MB LRU 渐进式媒体缓存、低延迟流式 PCM 音频回退、后台线程定点数锐化与 Anime4K 2× 超分、**多集合一分组与连续音画无缝拼接**、0.25×–4× 倍速、按剧跳过片头片尾、红果官方 PNG 弹幕表情、关灯模式、5 种竖屏画面铺放（含同源虚化氛围）、播放页与沉浸页双入口小窗模式、沉浸刷剧锁定本剧自动连播，以及右侧 **「剧集详情与剧评 \| 评论」** 双标签抽屉。 |
| **红果账号与云端同步** | 支持扫码登录（自动轮询）、手机号短信登录（含上行短信 MFA）与独立隔离窗口自动捕获 Cookie 的官网登录；真实昵称与头像自动从 App 补全；云端观看进度与历史双写同步（防已删记录复活 + 本地删除可选同步删云端 + 单条/批量删除严格回读核验）、官方收藏夹增删改与移动、我的点赞/预约/消息、发表评论/弹幕与关注创作者。 |
| **多线程下载与合并** | 多路 HTTP Range 并发分块下载与 CDN 故障切换、后处理背压限流、清晰度选择、可配置 **1–8 路最大并发编码数**、**下载/合并/ByteVC2 显卡硬件编码加速与编码器探测**（`NVENC` / `AMF` / `QSV` / `MediaFoundation` / `VideoToolbox` / `VAAPI` + 自动回退 CPU）、独立与同步弹幕导出（含实时进度/暂停/继续/取消/打开目录）、断链扫描重连、NAS 导出，以及智能快速 / GPU 加速 H.264 兼容整剧 MP4 合并（支持**合并前缺集检查与整剧弹幕同步合并**）。 |
| **跨平台原生桌面能力** | 独立置顶可缩放 OS 画中画悬浮小窗、横竖屏布局、窗口透明度与鼠标穿透、三平台原生全局老板键与穿透热键（Linux X11 / Windows `RegisterHotKey` / macOS Carbon）、三平台原生系统托盘真隐藏与菜单恢复、单实例锁、隐身小窗、播放防休眠、PNG 截图及一键播放诊断。 |
| **三语界面与便捷更新** | 自动跟随系统语言（**简体中文 / 繁體中文 / English**），静态与动态消息全覆盖；内置检查更新支持官网镜像（`jaoktom.cv`）与 GitHub Release 双入口，以及 macOS 未签名自替换与 Windows 便携版安全替换。 |

---

## 实测性能对比

实测环境：Linux arm64（Node `v22.23.1` vs Rust Release 构建，3 轮中位数；可通过 `node rust/bench-system-compare.mjs` 一键复现）：

| 测试项 | 原版 JS | Rust 重构版 | 实测表现 / 提速 |
|---|---:|---:|---:|
| 弹幕评论签名（`X-Gorgon` / `X-Ladon` / `X-Argus`，5,000 次） | 463.46 ms | **33.81 ms** | **13.71×** |
| 集数范围解析（21 组范围 × 50,000 次） | 52.35 ms | **9.78 ms** | **5.35×** |
| 观看记录列表与续作/相似归组（500 轮 × 200 行） | 1,756.05 ms | **652.73 ms** | **2.69×** |
| 24 MiB 多路 Range 并发下载（3 × 2 MiB，SHA-256 全验） | 31.18 ms (`769.7 MB/s`) | **14.77 ms (`1,624.7 MB/s`)** | **2.11×** |
| 搜索规范化 / 排序 / 去重（2,500 轮 × 500 行） | 514.27 ms | **393.76 ms** | **1.31×** |
| 后台线程 CPU 锐化（640×360 RGBA） | *(原版为 WebGPU)* | **905.6 FPS** | 后台实时零卡 UI |
| 后台线程 CPU Anime4K 2× + 锐化（输出 1280×720） | *(原版为 WebGPU)* | **174.5 FPS** | 后台实时零卡 UI |
| `hg-gui` 完整桌面冷启动与 Peak RSS（Xvfb 渲染 5 帧退出） | *(本机无 Electron 二进制)* | **1.44 s · 139.7 MB** | 原生单二进制 |

完整基准方法与核对记录见 [docs/rust-rewrite/BENCHMARKS.md](docs/rust-rewrite/BENCHMARKS.md) 与 [docs/rust-rewrite/PENDING_AUDIT.md](docs/rust-rewrite/PENDING_AUDIT.md)。

---

## 项目架构

纯 Rust 重构代码位于 [`rust/`](rust/) 工作区，按职责拆分为 10 个独立 Crate：

```text
rust/crates/
├── hg-gui       # 原生 eframe/egui 桌面界面、独立 OS 画中画小窗、渐进媒体缓存与流式音频引擎
├── hg-desktop   # 三平台原生全局热键、原生系统托盘、自动捕获 Cookie 网页登录窗、更新器与隐身小窗
├── hg-core      # 设置、原子存储、内置 SQLite、旧版 Electron 自动迁移、三语动态词库、观看记录与剧库模型
├── hg-sources   # 红果/西饭/河马/自定义源适配器、26 款机型档案、真实 Medusa/V5/openhongguo 协议签名
├── hg-media     # 画质选流、分块 LRU 流缓存、HLS 封装、1–8 路并发编码统一与 HEVC 探测、DLNA 投屏与弹幕
├── hg-download  # 下载队列、多路 Range 并发引擎、CENC 解密、合并执行器、NAS 导出与弹幕/评论 sidecar
├── hg-account   # 系统凭据加密会话、扫码/短信/官网登录、云端历史删除与核验、官方收藏夹与社区互动
├── hg-net       # ProxyManager（系统/自定义/直连代理）、启动回退、凭据脱敏与安全 HTTP 传输
├── hg-server    # 独立纯 Rust HTTP API 与 Web 静态服务（std TCP、Range 流传输、令牌校验）
└── hg-bench     # 可复现的算法、SQLite、并发下载与画质增强基准套件
```

---

## 下载与安装

> [!IMPORTANT]
> - **推荐 · 官网高速下载页：** **[https://jaoktom.cv/](https://jaoktom.cv/)** *（国内镜像加速 + 四平台一键选包）*
> - **备用 · GitHub 最新附件页：** **[进入最新 Release 附件页](https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest)** · [全部历史版本](https://github.com/ShuaiLeiLu/honguo-desktop/releases) *（含 `SHA256SUMS.txt` 校验文件）*

四平台安装包统一由 GitHub Actions 云端构建并直传发行页（**均为未签名／未公证版本**）：

| 平台 | 下载入口 | 安装包类型与说明 |
|---|---|---|
| **Apple 芯片 Mac**（M1–M4，macOS 13+） | **[官网下载](https://jaoktom.cv/)** · [GitHub 附件](https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest) | `DMG` / `ZIP`（`mac-arm64`），未签名，首次打开见下方指南 |
| **Intel Mac**（x64，macOS 13+） | **[官网下载](https://jaoktom.cv/)** · [GitHub 附件](https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest) | `DMG` / `ZIP`（`mac-x64`），未签名，首次打开见下方指南 |
| **Windows x64** | **[官网下载](https://jaoktom.cv/)** · [GitHub 附件](https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest) | `安装版` / `便携 ZIP`，EXE 未签名 |
| **Linux x64** | **[官网下载](https://jaoktom.cv/)** · [GitHub 附件](https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest) | `AppImage`，赋予执行权限后运行 |

> **Android 手机 APK／Android TV 版：** 请前往 [N3urda/hongguoTV](https://github.com/N3urda/hongguoTV) 下载。该项目独立维护；版本、兼容性与测试状态以该项目发布页为准，不计入本项目的四平台附件或验收。

### 首次启动与系统提示

> [!WARNING]
> **macOS 用户必看（未签名／未公证版）**
>
> 首次打开时 macOS 可能提示 **「“红果短剧”已损坏，无法打开」** 或 **「无法验证开发者」**，并非文件损坏：
> 1. 打开 `.dmg`，将 **红果短剧.app** 拖入 **应用程序（Applications）**。
> 2. 打开 **终端（Terminal）** 执行：
>    ```sh
>    xattr -cr /Applications/红果短剧.app
>    ```
> 3. 重新双击打开；如仍被拦截，请前往 **系统设置 → 隐私与安全性** 点击 **仍要打开**。

- **Windows**：遇 Microsoft Defender SmartScreen 拦截弹窗时，点击 **「更多信息」→「仍要运行」**。
- **Linux**：执行 `chmod +x Hongguo-*.AppImage && ./Hongguo-*.AppImage`。

---

## 从源码构建

### 环境依赖

- **Rust 稳定版工具链**（`cargo` / `rustc`，Edition 2021）
- **FFmpeg 与 FFprobe**（已加入 `PATH` 或使用随包媒体脚本构建）
- **Linux 编译依赖**：`pkg-config`、`libx11-dev`、`libxcursor-dev`、`libxi-dev`、`libxrandr-dev`、`libgl1-mesa-dev`、`libegl1-mesa-dev`、`libwayland-dev`、`libxkbcommon-dev`、`libdbus-1-dev`、`libgtk-3-dev`

### 编译、运行与测试（Rust 版）

```sh
git clone https://github.com/ShuaiLeiLu/honguo-desktop.git
cd honguo-desktop/rust

# 启动纯 Rust 原生桌面客户端（推荐 release 模式）
cargo run --release -p hg-gui

# 启动纯 Rust 独立 HTTP 服务端
cargo run --release -p hg-server

# 运行全工作区 656 项自动化测试
cargo test --workspace --offline

# 格式、静态检查与源码卫生门禁
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline
bash scripts/check-hygiene.sh
```

### 复现性能基准

```sh
cd rust && cargo build --release --offline -p hg-bench -p hg-gui
cd .. && node rust/bench-system-compare.mjs
```

<details>
<summary>展开：原版 Electron + React 构建与 FFmpeg GPLv3 对应源码说明</summary>

仓库根目录仍保留原版 Electron + React + Node.js（需要 Node.js 22.12+）源码作为行为与性能基准参照：

```sh
npm ci
npm run dev
```

四平台打包脚本位于 [`rust/scripts/`](rust/scripts/) 与 [`.github/workflows/rust-*.yml`](.github/workflows/)；FFmpeg/x264 GPLv3 对应源码清单与打包规范见 [docs/RELEASING.md](docs/RELEASING.md)、[build/ffmpeg/MACOS-NOTICE.txt](build/ffmpeg/MACOS-NOTICE.txt) 与 [scripts/build-ffmpeg-source-mac.sh](scripts/build-ffmpeg-source-mac.sh)。

</details>

---

## 播放快捷键

| 按键 | 操作 |
|---|---|
| `空格` | 播放 / 暂停（长按 `Shift + 空格` 临时 2× 倍速） |
| `←` / `→` | 后退 / 前进 5 秒 |
| `↑` / `↓` | 上一集 / 下一集（沉浸刷剧模式为上一部 / 下一部） |
| `A` | 开启 / 关闭自动连播 |
| `S` / `D` | 按步长降低 / 提高倍速（默认 0.25×） |
| `F` | 切换全屏 |
| `M` | 静音 / 取消静音 |
| `Esc` | 退出画中画 / 竖屏填满窗口，或关闭弹窗与菜单 |

以上快捷键以及全局老板键、鼠标穿透热键均可在 **「设置」** 中自定义并检测冲突。

---

## 界面预览

![红果短剧：发现短剧界面](docs/screenshots/macos-v9.9.1-discover.png)

---

## 常见问题

<details>
<summary><strong>1. 从原版 Electron 升级过来，旧数据会丢失吗？</strong></summary>

不会。Rust 版首次启动会自动检测原版 Electron 的 `userData` 目录（`hongguo-downloader`），以原子方式无损复制白名单数据文件（`data.json`、`data.playback.json`、`hongguo.db` 及同源 `-wal`/`-shm`、`account-session.json`、`source-packs.json`、`danmaku-client.json`），且绝不修改或删除原版目录中的任何文件。

</details>

<details>
<summary><strong>2. 设置、观看记录和下载文件保存在哪里？</strong></summary>

- **视频下载目录**：保存在「设置」中指定的文件夹，按来源与剧名分目录组织。
- **应用数据目录**：
  - macOS：`~/Library/Application Support/hongguo-drama-rust/`（自动从 `hongguo-downloader/` 迁移）
  - Windows 安装版：`%APPDATA%\hongguo-drama-rust\`（自动从 `hongguo-downloader\` 迁移）
  - Windows 便携版：程序所在目录的 `data\`
  - Linux：`~/.local/share/hongguo-drama-rust/`（自动从 `~/.config/hongguo-downloader/` 迁移）
  - 可通过环境变量 `HG_GUI_DATA_DIR` 覆盖数据目录。

</details>

<details>
<summary><strong>3. 为什么部分分集锁定、画质不同或提示不支持 HEVC 编码？</strong></summary>

片源可用性与最高分辨率取决于上游平台，软件不提供任何付费解锁或绕过机制。若在 Windows/Linux 使用内置 FFmpeg 并选择「统一 HEVC」遇非 HEVC / ByteVC2 片源时提示缺少 HEVC 编码器，请在设置或下载管理工具栏切换为「统一 H.264」或关闭「编码统一」。

</details>

<details>
<summary><strong>4. 如何反馈问题？</strong></summary>

请前往 [Issues](https://github.com/ShuaiLeiLu/honguo-desktop/issues) 附带应用版本号、操作系统与芯片架构、片源名称、复现步骤与错误提示；提交前请隐去账号 Cookie、代理凭据及个人文件路径。

</details>

---

## 免责声明

本项目是由个人开发者独立维护的非官方桌面客户端，仅供学习研究与个人技术交流，与红果短剧及其运营主体不存在隶属、合作、代言或官方授权关系。项目中提及的第三方名称与商标仅用于说明适配对象，不代表相关权利人的认可或背书。

- **第三方接口与内容**：内容获取自各平台公开或第三方接口，视频、图片与文字的著作权归原权利人所有；本项目的开源许可证仅适用于软件源代码，不构成对任何第三方内容、服务或账号的授权。
- **使用边界**：使用者须遵守适用法律法规与平台服务条款，不得用于绕过付费/访问控制/DRM，或进行未经授权的传播与商业用途。
- **责任与权利反馈**：本项目按现状提供，不作额外保证。如权利人认为本项目涉及侵权，请通过 [Issue](https://github.com/ShuaiLeiLu/honguo-desktop/issues) 提供说明与权属依据，维护者将在核实后及时处理。

---

## 致谢与许可证

本项目延续原项目的 **[GPL-3.0](LICENSE)** 开源许可证。

- **重构来源**：本 Rust 版本重构自原版 Electron 桌面客户端 **[jackotom/hongguo-drama](https://github.com/jackotom/hongguo-drama)**。
- **上游项目与算法参考**：
  - [327044572/hongguo-downloader](https://github.com/327044572/hongguo-downloader)（原始上游项目）
  - [zhenyong97/hongguo-downloader](https://github.com/zhenyong97/hongguo-downloader)（Mac 移植直接基础）
  - [N3urda/hongguoTV](https://github.com/N3urda/hongguoTV) & [woshishiq1/drpys](https://github.com/woshishiq1/drpys)（App 片源与 V5 签名算法参考，详见 [算法来源声明](src/native/licenses/NOTICE.txt)）
  - [Hululu007/drpy-node](https://github.com/Hululu007/drpy-node)（西饭接口参考）
- **历史贡献者与第三方声明**：完整贡献者名单、PR/Issue 致谢与组件许可详见 [CONTRIBUTORS.md](CONTRIBUTORS.md)、[NOTICE](NOTICE) 与 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。
