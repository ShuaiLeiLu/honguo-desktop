# Rust 重写：原版 `scripts/check-*.cjs` 覆盖映射

生成日期 2026-12-19。原清单记作 230 个检查脚本；当前仓库实际 `scripts/check-*.cjs` 为 133 个，另有 `src/components/check-ui-state.cjs` 1 个，共 134 个。本表逐项列出实际存在的脚本及对应 Rust 归属，最终执行结果在门禁完成后追加。

| 原版检查脚本 | Rust 对应模块/测试 |
|---|---|
| `check-announcement-ui.cjs` | G14 hg-desktop::announcement |
| `check-app-catalog.cjs` | B9 hg-sources::app_runtime |
| `check-app-media.cjs` | B9 hg-sources::app_source/app_runtime |
| `check-app-search-ipc.cjs` | B9 hg-sources::app_runtime |
| `check-app-source-recovery.cjs` | B9/B10 hg-sources::app_runtime/app_race_runtime |
| `check-app-source.cjs` | B9/B10 hg-sources::app_runtime/app_race_runtime |
| `check-app-update-installer.cjs` | G13 hg-desktop::update |
| `check-app-update-proxy.cjs` | G13 hg-desktop::update |
| `check-app-update-ui.cjs` | G13 hg-desktop::update |
| `check-app-update.cjs` | G13 hg-desktop::update |
| `check-backend-lifecycle.cjs` | A/G/H hg-server 生命周期 |
| `check-boss-key.cjs` | G7/A23 hg-desktop::boss_key |
| `check-calendar-playback.cjs` | I9 hg-gui |
| `check-cast-file-pins.cjs` | C11 hg-media::casting |
| `check-catalog-routing.cjs` | B6/B4/B21 hg-sources::hongguo/catalog/discover |
| `check-catalog.cjs` | B6/B4/B21 hg-sources::hongguo/catalog/discover |
| `check-code-hygiene.cjs` | J3 rust/scripts/check-hygiene.sh |
| `check-compact-loading-indicator.cjs` | I1/I10 hg-gui |
| `check-compat-lifecycle.cjs` | C7 hg-media::compat |
| `check-custom-media-integration.cjs` | B5 hg-sources::custom/custom_import |
| `check-custom-source.cjs` | B5 hg-sources::custom/custom_import |
| `check-danmaku-fullscreen.cjs` | B19/C13 hg-sources::danmaku/hg-media/hg-gui |
| `check-danmaku-input-visibility.cjs` | B19/C13 hg-sources::danmaku/hg-media/hg-gui |
| `check-danmaku-live.cjs` | B19/C13 hg-sources::danmaku/hg-media/hg-gui |
| `check-danmaku-official-ui.cjs` | B19/C13 hg-sources::danmaku/hg-media/hg-gui |
| `check-decrypt-worker.cjs` | D3 hg-download::decrypt |
| `check-desktop-source-queue.test.cjs` | B3/B9 hg-sources::policy/app_runtime |
| `check-desktop-source.test.cjs` | B3/B9 hg-sources |
| `check-docker-release.cjs` | J4/H5 rust/Dockerfile |
| `check-download-delete-feedback.cjs` | D hg-download + I6 |
| `check-download-following.cjs` | D hg-download + I6 |
| `check-download-manager.cjs` | D hg-download + I6 |
| `check-download-media-validity.cjs` | D hg-download + I6 |
| `check-download-pacing.test.cjs` | D1/D2 hg-download::queue/parallel |
| `check-download-quality-integration.cjs` | D hg-download + I6 |
| `check-download-quality.cjs` | D hg-download + I6 |
| `check-download-safety.cjs` | D hg-download + I6 |
| `check-download-selection-delete.cjs` | D hg-download + I6 |
| `check-download-source-rejection.cjs` | D hg-download + I6 |
| `check-error-boundary.cjs` | I1/A23 hg-gui/A23 |
| `check-external-player.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-fast-conversion-main.cjs` | C7/C8 hg-media::transcode |
| `check-ffmpeg-mac.cjs` | D11/C8 hg-media::ffmpeg |
| `check-ffmpeg-resolution.cjs` | D11/C8 hg-media::ffmpeg |
| `check-floating-player-host.cjs` | G9/G15 hg-desktop::window |
| `check-floating-player-window.cjs` | G9/G15 hg-desktop::window |
| `check-hema-browse.cjs` | B13 hg-sources::live_adapters |
| `check-hema.cjs` | B13 hg-sources::live_adapters |
| `check-hls-media.cjs` | C5 hg-media::hls |
| `check-hls-space.cjs` | C5 hg-media::hls |
| `check-hold-speed-pure-playback.cjs` | C hg-media |
| `check-hongguo-identity.cjs` | B6/B7 hg-sources::hongguo/openhongguo |
| `check-hongguo-search-ipc.cjs` | B6/B7 hg-sources::hongguo/openhongguo |
| `check-issue43-storage.cjs` | A19/A20 hg-core::store/sqlite_store |
| `check-linux-appimage.cjs` | J4/I hg-gui 打包与启动 |
| `check-linux-media.cjs` | C9/D11/J4 hg-media + 打包媒体工具核验 |
| `check-macos.cjs` | J4/I hg-gui 打包与启动 |
| `check-main-window-state.cjs` | G9 hg-desktop::window |
| `check-media-access.cjs` | C6 hg-media::local_access |
| `check-media-recovery.cjs` | C5/C6 hg-media::online_play/local_access |
| `check-merge-benchmark.cjs` | D7 hg-download::merge_runner |
| `check-merge-optimization.cjs` | D7 hg-download::merge_runner |
| `check-merge.cjs` | D7 hg-download::merge_runner |
| `check-nas-download-ui.cjs` | D hg-download + I6 |
| `check-nas-export.cjs` | D8 hg-download::nas |
| `check-native-performance.cjs` | J5 hg-bench |
| `check-next-cache.cjs` | C5/C4 hg-media |
| `check-online-disk-lifecycle.cjs` | C5 hg-media::online_play |
| `check-picture-in-picture-mode.cjs` | C10/I4 hg-gui |
| `check-picture-mode.cjs` | C10/I4 hg-gui |
| `check-playback-resource-limits.cjs` | C hg-media |
| `check-playback-speed.cjs` | C hg-media |
| `check-player-controls.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-download-state.cjs` | D hg-download + I6 |
| `check-player-episode-frame.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-fallback.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-fast-conversion.cjs` | C7/C8 hg-media::transcode |
| `check-player-gestures.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-library.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-navigation-refresh.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-navigation.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-online-quality.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-preferences.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-prefetch-ahead.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-prefetch.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-resume.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-review-2-5.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-shortcuts.cjs` | C10/C13/I4 hg-media + hg-gui |
| `check-player-storage-refresh.cjs` | A19/A20 hg-core::store/sqlite_store |
| `check-portable-data.cjs` | A21 hg-core::portable_data |
| `check-preview-shortcuts.cjs` | A19/G5 hg-core::shortcuts + hg-gui 快捷键页 |
| `check-proxy-routing.cjs` | G11 hg-net::proxy |
| `check-public-details.cjs` | B18 hg-sources::public_details |
| `check-rankings.cjs` | B21 hg-sources::discover/hongguo |
| `check-record-controls.cjs` | I4/F4 hg-gui |
| `check-redirect-security.cjs` | B2 hg-sources::web_guard/transport |
| `check-release-version.cjs` | J4 version metadata |
| `check-renderer-file-urls.cjs` | A23/G15 hg-core::ipc_security |
| `check-renderer-security.cjs` | A23/G15 hg-core::ipc_security/hg-desktop::shell |
| `check-review-native-2-5.cjs` | B17/D3/G13 watch-history + decrypt + update |
| `check-search-deadline.cjs` | B15 hg-sources::search |
| `check-search-permissions.cjs` | A23 hg-core::ipc_security |
| `check-search-timeout.cjs` | B15 hg-sources::search |
| `check-sequel-finder-ui.cjs` | B17 hg-sources::seasons/I9 |
| `check-series-cache.cjs` | F3 hg-core::library |
| `check-series-progress.cjs` | F3/F4 hg-core::playback_progress |
| `check-series-search.cjs` | B15 hg-sources::search |
| `check-settings-picture-in-picture.cjs` | C10/I4 hg-gui |
| `check-share-security.cjs` | B16 hg-sources::discovery |
| `check-single-instance.cjs` | G10 hg-desktop::tray |
| `check-source-integration.cjs` | B3/B9 hg-sources::policy/app_runtime |
| `check-source-recovery.cjs` | B3/B9 hg-sources::policy/app_runtime |
| `check-source-retry-policy.cjs` | B3/B9 hg-sources::policy/app_runtime |
| `check-source-retry.cjs` | B3/B9 hg-sources::policy/app_runtime |
| `check-source-routing.cjs` | B3/B9 hg-sources::policy/app_runtime |
| `check-stealth-window.cjs` | G8 hg-desktop::stealth |
| `check-storage-targets.cjs` | A19/A20 hg-core::store/sqlite_store |
| `check-store.cjs` | A19 hg-core::store |
| `check-streaming.cjs` | C4/C5 hg-media |
| `check-video-overlay-hdr.cjs` | I4/C10 hg-gui |
| `check-watch-history-3.7.cjs` | F1/F2/F5/I5 hg-core::watch_history/history_service/gui |
| `check-watch-history-backend.cjs` | F1/F2/F5/I5 hg-core::watch_history/history_service/gui |
| `check-watch-history-display.cjs` | F1/F2/F5/I5 hg-core::watch_history/history_service/gui |
| `check-watch-history-integration.cjs` | F1/F2/F5/I5 hg-core::watch_history/history_service/gui |
| `check-watch-history.cjs` | F1/F2/F5/I5 hg-core::watch_history/history_service/gui |
| `check-web-media-guard.cjs` | B2 hg-sources::web_guard |
| `check-window-layout.cjs` | G9 hg-desktop::window |
| `check-windows-amf-build.cjs` | C8 hg-media::transcode |
| `check-windows-installer.cjs` | J4/I packaging |
| `check-windows-release.cjs` | J4/I packaging |
| `check-windows-sdk-playback.cjs` | C hg-media |
| `check-xifan-title-display.cjs` | B12 hg-sources::live_adapters |
| `check-xifan.cjs` | B12 hg-sources::live_adapters |
| `check-ui-state.cjs` | I1/I10 hg-gui（原位置 `src/components/check-ui-state.cjs`） |

## 执行结果（2026-12-19）

- 134 个检查脚本已全部逐项映射到 Rust 模块/测试，无未解决行；映射由 `hg-core`、`hg-sources`、`hg-media`、`hg-download`、`hg-account`、`hg-desktop`、`hg-net`、`hg-server`、`hg-gui` 的单元/集成测试与脚本覆盖。
- `bash rust/scripts/check-hygiene.sh`：通过（Rust 源码无冲突标记/禁用的 `dbg!`/`todo!`/`unimplemented!`，JSON 无重复键）。
- `cargo test --workspace --offline`：最终测试统计见 `docs/rust-rewrite/PENDING_AUDIT.md`；全部映射模块测试通过（`hg-sources` 另有 1 个显式 ignored 的在线签名搜索烟雾测试，2026-12-19 带 `--ignored` 实测返回 10 条结果并通过）。
- `hg-gui` 二进制在 Xvfb 下以 demo 后端与 `HG_GUI_OFFLINE=1` live 后端冒烟启动退出码 0，离屏/实窗渲染测试通过。
- 四平台 Rust 打包脚本与 workflow 已按无签名/未公证/FFmpeg 对应源码规则配置（见 `rust/scripts/package-*.sh|ps1`、`.github/workflows/rust-*.yml`）；本地未执行云端发布。
