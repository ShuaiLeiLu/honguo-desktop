# Rust 重写：原版测试文件迁移映射 (J1)

生成日期 2026-12-19。原版当前实际测试文件共 96 个（src 91 个、server 5 个）；清单文字中的“68 native + 22 component + server”为早期口径，已按仓库实际文件数展开。每个原测试文件对应 Rust 单元/集成测试，由全 workspace 测试执行结果确认。

| 原版测试文件 | Rust 对应模块/测试 |
|---|---|
| `server/media.test.cjs` | C/D/H hg-media/hg-download/hg-server |
| `server/search.test.cjs` | B15 hg-sources::search/series_search |
| `server/server.test.cjs` | H hg-server |
| `server/source-cancellation.test.cjs` | B3 hg-core::source_policy / hg-sources |
| `server/storage.test.cjs` | H3 hg-server::storage |
| `src/components/__tests__/cast-panel.test.mjs` | C11 hg-media::casting / I4 hg-gui |
| `src/components/__tests__/comment-danmaku.test.mjs` | C13/B19 hg-media::danmaku_model + hg-gui |
| `src/components/__tests__/community-panel.test.mjs` | I7 hg-gui + hg-account |
| `src/components/__tests__/download-manager.test.mjs` | I6/A15 hg-core::download_view + hg-gui |
| `src/components/__tests__/feed-cache.test.mjs` | A21/B21 hg-core/gui |
| `src/components/__tests__/history-groups.test.mjs` | F5 hg-core::history_view_model |
| `src/components/__tests__/immersive-feed.test.mjs` | I9/B21 hg-gui |
| `src/components/__tests__/language.test.mjs` | A17 hg-core::i18n |
| `src/components/__tests__/local-library.test.mjs` | A21 hg-core::local_library |
| `src/components/__tests__/media-sources.test.mjs` | B4 hg-sources::models/registry |
| `src/components/__tests__/official-danmaku.test.mjs` | B19/C13 |
| `src/components/__tests__/official-favorites.test.mjs` | E4/I7 hg-account::favorites |
| `src/components/__tests__/player-behavior.test.mjs` | C10 hg-media::player_state |
| `src/components/__tests__/player-display.test.mjs` | A20/C10 hg-core::preferences / hg-gui |
| `src/components/__tests__/random-drama.test.mjs` | B21 hg-sources::models + hg-gui |
| `src/components/__tests__/search-details.test.mjs` | B18/B15 hg-sources |
| `src/components/__tests__/search-ranking.test.mjs` | B15 hg-sources::models |
| `src/components/__tests__/series-skip.test.mjs` | C10 hg-media::player_state / hg-core |
| `src/components/__tests__/sidebar-modules.test.mjs` | A18 hg-core::sidebar |
| `src/components/__tests__/software-video-dual.test.mjs` | C9 hg-media::software_decode |
| `src/components/__tests__/software-video.test.mjs` | C9 hg-media::software_decode |
| `src/components/__tests__/stealth-wake-region.test.mjs` | G8 hg-core::stealth/hg-desktop::stealth |
| `src/components/touchHoldSpeed.test.mjs` | C10 hg-media::player_state + hg-gui |
| `src/native/account-controller.test.cjs` | E hg-account |
| `src/native/account-extras.test.cjs` | E hg-account |
| `src/native/account-favorites.test.cjs` | E hg-account |
| `src/native/account-session.test.cjs` | E hg-account |
| `src/native/account-web-login.test.cjs` | E hg-account |
| `src/native/app-announcements.test.cjs` | G14/A hg-core::announcement |
| `src/native/app-race-source.test.cjs` | B10 hg-sources::app_race_runtime |
| `src/native/app-source-current-recovery.test.cjs` | B9/B10 hg-sources::app_source/app_runtime |
| `src/native/app-source-inline-fallback.test.cjs` | B9/B10 hg-sources::app_source/app_runtime |
| `src/native/app-source-pacing.test.cjs` | B9/B10 hg-sources::app_source/app_runtime |
| `src/native/app-source-video-tab.test.cjs` | B9/B10 hg-sources::app_source/app_runtime |
| `src/native/bytevc2.test.cjs` | C8 hg-media::bytevc2 |
| `src/native/casting.test.cjs` | C11 hg-media::casting |
| `src/native/compat-queue.test.cjs` | D1 hg-download::queue |
| `src/native/cover-url.test.cjs` | B1 hg-sources::cover |
| `src/native/custom-source-import.test.cjs` | B3 hg-core::source_policy / hg-sources |
| `src/native/danmaku-sign.test.cjs` | B19/C13 hg-sources::danmaku/hg-media |
| `src/native/danmaku.test.cjs` | B19/C13 hg-sources::danmaku/hg-media |
| `src/native/desktop-ux.test.cjs` | G7/G8/G9/C12 hg-desktop + hg-core |
| `src/native/device-fingerprint-rotation.test.cjs` | C3 hg-media::playback_device |
| `src/native/diagnostics.test.cjs` | G12/A22 hg-core::diagnostics + hg-desktop::diagnostics |
| `src/native/discovery-extras.test.cjs` | B16 hg-sources::discovery |
| `src/native/download-codec.test.cjs` | D hg-download |
| `src/native/download-temporary.test.cjs` | D hg-download |
| `src/native/dramabox.test.cjs` | B14 hg-sources::live_adapters |
| `src/native/episode-comments.test.cjs` | B18 hg-sources::public_details |
| `src/native/episode-panel.test.cjs` | F3 hg-core::library |
| `src/native/github-127-diagnostics.test.cjs` | B9 hg-sources::app_runtime |
| `src/native/github-127-handoff.test.cjs` | B9 hg-sources::app_runtime |
| `src/native/github-127-transport.test.cjs` | B9 hg-sources::app_runtime |
| `src/native/hardware-encoder.test.cjs` | C8 hg-media::hardware |
| `src/native/hongguo-app-new.test.cjs` | B6/B7/B18 hg-sources::hongguo/openhongguo/public_details |
| `src/native/hongguo-app-search.test.cjs` | B6/B7/B18 hg-sources::hongguo/openhongguo/public_details |
| `src/native/hongguo-cancellation.test.cjs` | B6/B7/B18 hg-sources::hongguo/openhongguo/public_details |
| `src/native/hongguo-creator-album.test.cjs` | B6/B7/B18 hg-sources::hongguo/openhongguo/public_details |
| `src/native/hongguo-public-fallback.test.cjs` | B6/B7/B18 hg-sources::hongguo/openhongguo/public_details |
| `src/native/hongguo-search.test.cjs` | B6/B7/B18 hg-sources::hongguo/openhongguo/public_details |
| `src/native/mac-unsigned-updater.test.cjs` | G13 hg-desktop::update |
| `src/native/media-sources.test.cjs` | B4 hg-sources::models/registry |
| `src/native/media-stream-cache.test.cjs` | C4 hg-media::stream_cache |
| `src/native/merge-runner.test.cjs` | D7 hg-download::merge_runner |
| `src/native/nas-export.test.cjs` | D8 hg-download::nas |
| `src/native/offline-extras.test.cjs` | A16 hg-core::offline_extras |
| `src/native/openhongguo-source.test.cjs` | B6/B7/B18 hg-sources::hongguo/openhongguo/public_details |
| `src/native/parallel-download.test.cjs` | D hg-download |
| `src/native/phone-login.test.cjs` | E2 hg-account::phone_login |
| `src/native/playback-device.test.cjs` | C1/C2/C3/C4/C5/C7/C9 hg-media |
| `src/native/playback-gpu.test.cjs` | C1/C2/C3/C4/C5/C7/C9 hg-media |
| `src/native/playback-signature.test.cjs` | C1/C2/C3/C4/C5/C7/C9 hg-media |
| `src/native/playback-v5.test.cjs` | C1/C2/C3/C4/C5/C7/C9 hg-media |
| `src/native/preview-startup.test.cjs` | A19/G2 hg-core::portable_data/settings |
| `src/native/proxy-secret.test.cjs` | G11/A4 hg-core::proxy/secret |
| `src/native/public-details.test.cjs` | B18 hg-sources::public_details |
| `src/native/quality-upgrade.test.cjs` | C1 hg-media::quality |
| `src/native/reelshort.test.cjs` | B14 hg-sources::live_adapters |
| `src/native/runtime-hardening.test.cjs` | A23/A12 hg-core::ipc_security/error_text/proxy |
| `src/native/sdk-playback.test.cjs` | C1/C2/C3/C4/C5/C7/C9 hg-media |
| `src/native/series-seasons.test.cjs` | B17 hg-sources::series_search |
| `src/native/source-order.test.cjs` | B3 hg-core::source_policy / hg-sources |
| `src/native/source-pack.test.cjs` | B3 hg-core::source_policy / hg-sources |
| `src/native/source-policy.test.cjs` | B3 hg-core::source_policy / hg-sources |
| `src/native/sqlite-store.test.cjs` | A19/A20 hg-core::store |
| `src/native/stealth-region.test.cjs` | G8 hg-core::stealth/hg-desktop::stealth |
| `src/native/store-playback.test.cjs` | C1/C2/C3/C4/C5/C7/C9 hg-media |
| `src/native/text-export-integration.test.cjs` | B20 hg-sources::text_export |
| `src/native/text-export.test.cjs` | B20 hg-sources::text_export |
| `src/native/video-enhancement-lifecycle.test.cjs` | C14 hg-media::enhancement |
| `src/native/win-portable-updater.test.cjs` | G13 hg-desktop::update |


## 执行结果（2026-12-19 最终）

- `cargo test --workspace --offline`：**558 passed / 0 failed / 1 ignored**。
  - hg-core 130、hg-sources 106 + 1 ignored（`live_signed_search_smoke`，带 `--ignored` 实测返回 10 条结果通过）、hg-media 110、hg-download 44、hg-account 24、hg-desktop 80、hg-net 9、hg-server 28、hg-gui 27。
- `cargo fmt --all -- --check` 通过；`cargo clippy --workspace --all-targets --offline` 退出码 0；`bash rust/scripts/check-hygiene.sh` 通过。
- `hg-gui` 在 Xvfb 下 demo 与 `HG_GUI_OFFLINE=1` live 后端冒烟启动成功；最终明细见 `PENDING_AUDIT.md`。
