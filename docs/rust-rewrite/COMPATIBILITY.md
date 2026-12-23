# Compatibility and operation-logic matrix (2026-12-19)

该表逐项对照原版 `preload.js` 暴露的 221 个桌面桥接方法（187 个请求、1 个单向发送、33 个事件订阅，其中 185 个独立 invoke 通道）与 Rust 重写后的实现位置。纯 Rust 版不运行 Electron/Node 生产运行时，改由 `hg-gui` 的 `Backend` trait、`hg-server` HTTP 接口与 `hg-desktop` 原生服务提供等价行为。

## 持久化格式兼容
- `data.json`（settings/tasks/series/mergeTasks/announcement）：`hg-core::store`、`hg-core::settings`；包含旧版内嵌主机凭据迁移、未知字段丢弃、损坏自愈、密码加密存储（`hg-core::secret`：Windows DPAPI、macOS Keychain、Linux libsecret）。
- `data.playback.json`（独立播放进度文件与旧版 playback 映射导入）：`hg-core::store::tests::playback_file_is_separate_and_imports_legacy_playback_map`。
- `hongguo.db`（SQLite KV、进度、待同步队列，损坏备份与旧 JSON 导入）：`hg-core::sqlite_store::tests::imports_legacy_json_without_deleting_originals`。
- 便携版数据迁移与原子 JSON：`hg-core::portable_data`、`hg-core::atomic_json`。
- 19 位 ID（series_id/folder_id/user_id）在账号、收藏、历史、观看记录与持久化中保持字符串精度。

## 语义对照要点
- **参数与返回**：`hg-gui::backend::Backend` 保留原动作字段名（snake_case 兼容原 payload JSON），`hg-server` 保留原路由响应结构；所有返回值与原 JS 一致使用 JSON Value。
- **错误文案**：源解析/取源/下载/账号/诊断/更新错误按原中文文案映射（例如 `SOURCE_UNAVAILABLE`、清晰度未降级、会员/匿名受限、设备 110001 轮换）。
- **取消/并发**：`hg-media::source_service` 单例内 app 请求串行 + 1 秒 pacing、空响应/设备重置轮换、来源去重与按清晰度延迟接受；`hg-download` 支持 Range 并发取消与任务停止回滚；`hg-media::stream_cache` 支持候选竞速取消。
- **事件语义**：原 33 个订阅事件在纯 Rust 中对应 `hg-gui` 状态刷新/页面命令与 `hg-desktop` 状态回调；订阅返回值/取消订阅语义由 Rust 调用方直接持有回调或状态句柄，不经过 IPC 通道。

## 原版 221 个桌面方法逐项映射

| # | 原版方法 | 类型 | 原通道 | Rust 对应实现 |
|---|---|---|---|---|
| 1 | `getPublicDetails` | 请求 | `get-public-details` | hg-sources::public_details / danmaku + hg-media::danmaku_model |
| 2 | `getEpisodeComments` | 请求 | `get-episode-comments` | hg-sources::public_details / danmaku + hg-media::danmaku_model |
| 3 | `getEpisodeDanmaku` | 请求 | `get-episode-danmaku` | hg-sources::public_details / danmaku + hg-media::danmaku_model |
| 4 | `onTextExportDone` | 订阅 | `text-export-done` | hg-sources::text_export |
| 5 | `setStealthMode` | 请求 | `set-stealth-mode` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 6 | `getWindowOpacity` | 请求 | `get-window-opacity` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 7 | `setWindowOpacity` | 请求 | `set-window-opacity` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 8 | `onWindowOpacityChanged` | 订阅 | `window-opacity-changed` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 9 | `getMousePassthrough` | 请求 | `get-mouse-passthrough` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 10 | `setMousePassthrough` | 请求 | `set-mouse-passthrough` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 11 | `toggleMousePassthrough` | 请求 | `toggle-mouse-passthrough` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 12 | `setMousePassthroughKey` | 请求 | `set-mouse-passthrough-key` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 13 | `onMousePassthroughState` | 订阅 | `mouse-passthrough-state` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 14 | `setKeepAwake` | 请求 | `set-keep-awake` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 15 | `getPortraitFit` | 请求 | `get-portrait-fit` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 16 | `fitPortraitWindow` | 请求 | `fit-portrait-window` | hg-gui::backend + hg-desktop/hg-core |
| 17 | `onPortraitFitState` | 订阅 | `portrait-fit-state` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 18 | `onWindowLayoutChanged` | 订阅 | `window-layout-changed` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 19 | `saveVideoScreenshot` | 请求 | `save-video-screenshot` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 20 | `hideToTray` | 请求 | `hide-to-tray` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 21 | `setFloatingPlayerAspectRatio` | 发送 | `floating-player-aspect-ratio` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 22 | `getBossKeyState` | 请求 | `get-boss-key-state` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 23 | `setBossKey` | 请求 | `set-boss-key` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 24 | `onBossKeyState` | 订阅 | `boss-key-state` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 25 | `onStealthState` | 订阅 | `stealth-state` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 26 | `checkAnnouncements` | 请求 | `check-announcements` | hg-desktop::announcement + hg-core::announcement |
| 27 | `getCurrentAnnouncement` | 请求 | `get-current-announcement` | hg-desktop::announcement + hg-core::announcement |
| 28 | `acknowledgeAnnouncement` | 请求 | `acknowledge-announcement` | hg-desktop::announcement + hg-core::announcement |
| 29 | `dismissAnnouncement` | 请求 | `dismiss-announcement` | hg-desktop::announcement + hg-core::announcement |
| 30 | `getAnnouncementPreferences` | 请求 | `get-announcement-preferences` | hg-desktop::announcement + hg-core::announcement |
| 31 | `setAnnouncementPreferences` | 请求 | `set-announcement-preferences` | hg-desktop::announcement + hg-core::announcement |
| 32 | `onAnnouncementPreferences` | 订阅 | `announcement-preferences-changed` | hg-desktop::announcement + hg-core::announcement |
| 33 | `getSourcePackStatus` | 请求 | `get-source-pack-status` | hg-core::source_pack/source_order + hg-media::source_service |
| 34 | `setSourcePackEnabled` | 请求 | `set-source-pack-enabled` | hg-core::source_pack/source_order + hg-media::source_service |
| 35 | `checkSourcePack` | 请求 | `check-source-pack` | hg-core::source_pack/source_order + hg-media::source_service |
| 36 | `rollbackSourcePack` | 请求 | `rollback-source-pack` | hg-core::source_pack/source_order + hg-media::source_service |
| 37 | `getPlaybackSourceOrder` | 请求 | `get-playback-source-order` | hg-core::source_pack/source_order + hg-media::source_service |
| 38 | `setPlaybackSourceOrder` | 请求 | `set-playback-source-order` | hg-core::source_pack/source_order + hg-media::source_service |
| 39 | `testPlaybackSource` | 请求 | `test-playback-source` | hg-core::source_pack/source_order + hg-media::source_service |
| 40 | `onSourcePackStatus` | 订阅 | `source-pack-status` | hg-core::source_pack/source_order + hg-media::source_service |
| 41 | `checkAppUpdate` | 请求 | `check-app-update` | hg-desktop::update + hg-gui |
| 42 | `openAppUpdate` | 请求 | `open-app-update` | hg-desktop::update + hg-gui |
| 43 | `getAppUpdateState` | 请求 | `get-app-update-state` | hg-desktop::update + hg-gui |
| 44 | `downloadAppUpdate` | 请求 | `download-app-update` | hg-desktop::update + hg-gui |
| 45 | `cancelAppUpdate` | 请求 | `cancel-app-update` | hg-desktop::update + hg-gui |
| 46 | `installAppUpdate` | 请求 | `install-app-update` | hg-desktop::update + hg-gui |
| 47 | `onAppUpdateState` | 订阅 | `app-update-state` | hg-desktop::update + hg-gui |
| 48 | `onAppUpdatePreference` | 订阅 | `app-update-preference` | hg-desktop::update + hg-gui |
| 49 | `getAppInfo` | 请求 | `get-app-info` | hg-core::settings/preferences/i18n/portable_data + hg-desktop::system + hg-gui |
| 50 | `getPlaybackGpuState` | 请求 | `get-playback-gpu-state` | hg-core::settings/preferences/i18n/portable_data + hg-desktop::system + hg-gui |
| 51 | `onPlaybackGpuState` | 订阅 | `playback-gpu-state` | hg-core::settings/preferences/i18n/portable_data + hg-desktop::system + hg-gui |
| 52 | `setInterfaceLanguage` | 请求 | `set-interface-language` | hg-core::settings/preferences/i18n/portable_data + hg-desktop::system + hg-gui |
| 53 | `openExternalUrl` | 请求 | `open-external-url` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 54 | `hongguoResolve` | 请求 | `hongguo-resolve` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 55 | `hongguoDownloadBatch` | 请求 | `hongguo-download-batch` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 56 | `downloadSeriesToNas` | 请求 | `download-series-to-nas` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 57 | `onNasExportDone` | 订阅 | `nas-export-done` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 58 | `searchSuggest` | 请求 | `search-suggest` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 59 | `resolveShareLink` | 请求 | `resolve-share-link` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 60 | `generateShareLink` | 请求 | `generate-share-link` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 61 | `dislikeSeries` | 请求 | `dislike-series` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 62 | `saveTastePreferences` | 请求 | `save-taste-preferences` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 63 | `searchSeries` | 请求 | `search-series` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 64 | `searchSeriesMore` | 请求 | `search-series-more` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 65 | `findSeriesSequels` | 请求 | `find-series-sequels` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 66 | `searchResolve` | 请求 | `search-resolve` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 67 | `searchWindowShow` | 请求 | `search-window-show` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 68 | `getSeriesList` | 请求 | `get-series-list` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 69 | `forgetSeries` | 请求 | `forget-series` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 70 | `forgetAllSeries` | 请求 | `forget-all-series` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 71 | `removeWatchHistory` | 请求 | `remove-watch-history` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 72 | `cleanupWatchedEpisode` | 请求 | `cleanup-watched-episode` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 73 | `removeSeries` | 请求 | `remove-series` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 74 | `purgeEmptySeries` | 请求 | `purge-empty-series` | hg-gui::backend + hg-desktop/hg-core |
| 75 | `restoreDismissedSeries` | 请求 | `restore-dismissed-series` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 76 | `dismissedCount` | 请求 | `dismissed-count` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 77 | `rescanDownloads` | 请求 | `rescan-downloads` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 78 | `prepareOnlinePlay` | 请求 | `prepare-online-play` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 79 | `promoteOnlinePlay` | 请求 | `promote-online-play` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 80 | `releaseOnlinePlay` | 请求 | `release-online-play` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 81 | `onlineCacheStatus` | 请求 | `online-cache-status` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 82 | `discoverCastDevices` | 请求 | `discover-cast-devices` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 83 | `startCasting` | 请求 | `start-casting` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 84 | `controlCasting` | 请求 | `control-casting` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 85 | `clearSeriesPlaybackCache` | 请求 | `clear-series-playback-cache` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 86 | `clearOnlineCache` | 请求 | `clear-online-cache` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 87 | `onOnlinePlayProgress` | 订阅 | `online-play-progress` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 88 | `transcodeForPlayback` | 请求 | `transcode-for-playback` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 89 | `promoteTranscodeForPlayback` | 请求 | `promote-transcode-for-playback` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 90 | `checkCompatCache` | 请求 | `check-compat-cache` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 91 | `cancelTranscodeForPlayback` | 请求 | `cancel-transcode-for-playback` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 92 | `compatCacheStatus` | 请求 | `compat-cache-status` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 93 | `clearCompatCache` | 请求 | `clear-compat-cache` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 94 | `decodeCapability` | 请求 | `decode-capability` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 95 | `onTranscodeProgress` | 订阅 | `transcode-progress` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 96 | `getCustomSources` | 请求 | `get-custom-sources` | hg-sources::custom/custom_import + hg-core::source_policy |
| 97 | `saveCustomSource` | 请求 | `save-custom-source` | hg-sources::custom/custom_import + hg-core::source_policy |
| 98 | `deleteCustomSource` | 请求 | `delete-custom-source` | hg-sources::custom/custom_import + hg-core::source_policy |
| 99 | `testCustomSource` | 请求 | `test-custom-source` | hg-sources::custom/custom_import + hg-core::source_policy |
| 100 | `pickCustomSourcesImportFile` | 请求 | `pick-custom-sources-import-file` | hg-sources::custom/custom_import + hg-core::source_policy |
| 101 | `previewCustomSourcesImport` | 请求 | `preview-custom-sources-import` | hg-sources::custom/custom_import + hg-core::source_policy |
| 102 | `fetchCustomSourcesImportUrl` | 请求 | `fetch-custom-sources-import-url` | hg-sources::custom/custom_import + hg-core::source_policy |
| 103 | `importCustomSources` | 请求 | `import-custom-sources` | hg-sources::custom/custom_import + hg-core::source_policy |
| 104 | `exportCustomSources` | 请求 | `export-custom-sources` | hg-sources::custom/custom_import + hg-core::source_policy |
| 105 | `getMediaSources` | 请求 | `get-media-sources` | hg-sources::custom/custom_import + hg-core::source_policy |
| 106 | `setBuiltinSourceEnabled` | 请求 | `set-builtin-source-enabled` | hg-sources::custom/custom_import + hg-core::source_policy |
| 107 | `onMediaSourcesChanged` | 订阅 | `media-sources-changed` | hg-sources::custom/custom_import + hg-core::source_policy |
| 108 | `browseCategories` | 请求 | `browse-categories` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 109 | `browseList` | 请求 | `browse-list` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 110 | `playSeries` | 请求 | `play-series` | hg-sources::hongguo/search/discovery/series_search/catalog + hg-media::source_service + hg-gui |
| 111 | `onNavigate` | 订阅 | `navigate` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 112 | `getSeriesProgress` | 请求 | `get-series-progress` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 113 | `warmSeriesProgress` | 请求 | `warm-series-progress` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 114 | `getSeriesEpisodes` | 请求 | `get-series-episodes` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 115 | `downloadSingleEpisode` | 请求 | `download-single-episode` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 116 | `downloadFollowingEpisodes` | 请求 | `download-following-episodes` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 117 | `savePlaybackPosition` | 请求 | `save-playback-position` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 118 | `getPlaybackPosition` | 请求 | `get-playback-position` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 119 | `getWatchHistory` | 请求 | `get-watch-history` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 120 | `refreshWatchHistory` | 请求 | `refresh-watch-history` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 121 | `checkWatchHistoryItem` | 请求 | `check-watch-history-item` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 122 | `acknowledgeWatchUpdates` | 请求 | `acknowledge-watch-updates` | hg-gui::backend + hg-desktop/hg-core |
| 123 | `onWatchHistoryUpdated` | 订阅 | `watch-history-updated` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 124 | `onWatchHistoryProgress` | 订阅 | `watch-history-progress` | hg-core::watch_history/library/playback_progress + hg-download::cleanup |
| 125 | `setProgressSync` | 请求 | `set-progress-sync` | hg-account + hg-core::watch_history |
| 126 | `uploadLocalHistory` | 请求 | `upload-local-history` | hg-account + hg-core::watch_history |
| 127 | `onAccountProgress` | 订阅 | `account-progress` | hg-account + hg-core::watch_history |
| 128 | `getAccountStatus` | 请求 | `get-account-status` | hg-account + hg-core::watch_history |
| 129 | `openAccountWebLogin` | 请求 | `open-account-web-login` | hg-account + hg-core::watch_history |
| 130 | `startAccountLogin` | 请求 | `start-account-login` | hg-account + hg-core::watch_history |
| 131 | `pollAccountLogin` | 请求 | `poll-account-login` | hg-account + hg-core::watch_history |
| 132 | `cancelAccountLogin` | 请求 | `cancel-account-login` | hg-account + hg-core::watch_history |
| 133 | `getAccountLoginRegions` | 请求 | `get-account-login-regions` | hg-account + hg-core::watch_history |
| 134 | `sendAccountSmsCode` | 请求 | `send-account-sms-code` | hg-account + hg-core::watch_history |
| 135 | `loginAccountSms` | 请求 | `login-account-sms` | hg-account + hg-core::watch_history |
| 136 | `verifyAccountSmsMfa` | 请求 | `verify-account-sms-mfa` | hg-account + hg-core::watch_history |
| 137 | `cancelAccountSmsLogin` | 请求 | `cancel-account-sms-login` | hg-account + hg-core::watch_history |
| 138 | `logoutAccount` | 请求 | `logout-account` | hg-account + hg-core::watch_history |
| 139 | `getAccountHistory` | 请求 | `get-account-history` | hg-account + hg-core::watch_history |
| 140 | `getAccountFavorites` | 请求 | `get-account-favorites` | hg-account + hg-core::watch_history |
| 141 | `getAccountFolderFavorites` | 请求 | `get-account-folder-favorites` | hg-account + hg-core::watch_history |
| 142 | `setAccountFavorite` | 请求 | `set-account-favorite` | hg-account + hg-core::watch_history |
| 143 | `moveAccountFavorite` | 请求 | `move-account-favorite` | hg-account + hg-core::watch_history |
| 144 | `createAccountFolder` | 请求 | `create-account-folder` | hg-account + hg-core::watch_history |
| 145 | `renameAccountFolder` | 请求 | `rename-account-folder` | hg-account + hg-core::watch_history |
| 146 | `deleteAccountFolders` | 请求 | `delete-account-folders` | hg-account + hg-core::watch_history |
| 147 | `getAccountLikes` | 请求 | `get-account-likes` | hg-account + hg-core::watch_history |
| 148 | `setSeriesLike` | 请求 | `set-series-like` | hg-gui::backend + hg-desktop/hg-core |
| 149 | `getAccountReservations` | 请求 | `get-account-reservations` | hg-account + hg-core::watch_history |
| 150 | `setSeriesReservation` | 请求 | `set-series-reservation` | hg-gui::backend + hg-desktop/hg-core |
| 151 | `deleteAccountReservations` | 请求 | `delete-account-reservations` | hg-account + hg-core::watch_history |
| 152 | `publishAccountInteraction` | 请求 | `publish-account-interaction` | hg-account + hg-core::watch_history |
| 153 | `likeAccountInteraction` | 请求 | `like-account-interaction` | hg-account + hg-core::watch_history |
| 154 | `deleteAccountInteraction` | 请求 | `delete-account-interaction` | hg-account + hg-core::watch_history |
| 155 | `getAccountMessageUnread` | 请求 | `get-account-message-unread` | hg-account + hg-core::watch_history |
| 156 | `getAccountMessages` | 请求 | `get-account-messages` | hg-account + hg-core::watch_history |
| 157 | `getCreatorProfile` | 请求 | `get-creator-profile` | hg-account + hg-core::watch_history |
| 158 | `getCreatorWorks` | 请求 | `get-creator-works` | hg-account + hg-core::watch_history |
| 159 | `setFollowCreator` | 请求 | `set-follow-creator` | hg-account + hg-core::watch_history |
| 160 | `playAccountFavorite` | 请求 | `play-account-favorite` | hg-account + hg-core::watch_history |
| 161 | `playAccountHistory` | 请求 | `play-account-history` | hg-account + hg-core::watch_history |
| 162 | `onAccountUpdated` | 订阅 | `account-updated` | hg-account + hg-core::watch_history |
| 163 | `getFfmpegStatus` | 请求 | `get-ffmpeg-status` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 164 | `mergeSeries` | 请求 | `merge-series` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 165 | `cancelMerge` | 请求 | `cancel-merge` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 166 | `getMergeTasks` | 请求 | `get-merge-tasks` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 167 | `deleteMergeTask` | 请求 | `delete-merge-task` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 168 | `onMergeProgress` | 订阅 | `merge-progress` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 169 | `onMergeTaskAdded` | 订阅 | `merge-task-added` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 170 | `onMergeCompleted` | 订阅 | `merge-completed` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 171 | `onMergeFailed` | 订阅 | `merge-failed` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 172 | `selectFolder` | 请求 | `select-folder` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 173 | `getWindowLayout` | 请求 | `get-window-layout` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 174 | `setWindowLayout` | 请求 | `set-window-layout` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 175 | `setWindowButtonsVisible` | 请求 | `set-window-buttons-visible` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 176 | `changeWindowZoom` | 请求 | `change-window-zoom` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 177 | `onInterfaceZoomChanged` | 订阅 | `interface-zoom-changed` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 178 | `getAlwaysOnTop` | 请求 | `get-always-on-top` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 179 | `setAlwaysOnTop` | 请求 | `set-always-on-top` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 180 | `setEpisodePanelOpen` | 请求 | `set-episode-panel-open` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 181 | `getSettings` | 请求 | `get-settings` | hg-core::settings/preferences/i18n/portable_data + hg-desktop::system + hg-gui |
| 182 | `saveSettings` | 请求 | `save-settings` | hg-core::settings/preferences/i18n/portable_data + hg-desktop::system + hg-gui |
| 183 | `onStorageError` | 订阅 | `storage-error` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 184 | `getProxyStatus` | 请求 | `get-proxy-status` | hg-desktop::diagnostics + hg-core::proxy/ipc_security + hg-download::cleanup + hg-media::playback_device |
| 185 | `testProxy` | 请求 | `test-proxy` | hg-desktop::diagnostics + hg-core::proxy/ipc_security + hg-download::cleanup + hg-media::playback_device |
| 186 | `relinkDownloads` | 请求 | `relink-downloads` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 187 | `diagnoseLocalPlay` | 请求 | `diagnose-local-play` | hg-desktop::diagnostics + hg-core::proxy/ipc_security + hg-download::cleanup + hg-media::playback_device |
| 188 | `rotateDeviceFingerprint` | 请求 | `rotate-device-fingerprint` | hg-desktop::diagnostics + hg-core::proxy/ipc_security + hg-download::cleanup + hg-media::playback_device |
| 189 | `fixLoopbackProxy` | 请求 | `fix-loopback-proxy` | hg-desktop::diagnostics + hg-core::proxy/ipc_security + hg-download::cleanup + hg-media::playback_device |
| 190 | `openFirewallSettings` | 请求 | `open-firewall-settings` | hg-desktop::diagnostics + hg-core::proxy/ipc_security + hg-download::cleanup + hg-media::playback_device |
| 191 | `getHevcCache` | 请求 | `hevc-cache-get` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 192 | `setHevcCache` | 请求 | `hevc-cache-set` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 193 | `getMediaStreamStats` | 请求 | `media-stream-stats` | hg-media::online_play/hls/casting/transcode/software_decode/stream_cache/ffmpeg/screenshot + hg-gui |
| 194 | `getSqliteStatus` | 请求 | `sqlite-status` | hg-core::sqlite_store + hg-account::pending_sync |
| 195 | `listPendingSync` | 请求 | `sqlite-pending-list` | hg-core::sqlite_store + hg-account::pending_sync |
| 196 | `enqueuePendingSync` | 请求 | `sqlite-pending-enqueue` | hg-core::sqlite_store + hg-account::pending_sync |
| 197 | `flushPendingSync` | 请求 | `sqlite-pending-flush` | hg-core::sqlite_store + hg-account::pending_sync |
| 198 | `getDownloadTasks` | 请求 | `get-download-tasks` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 199 | `deleteTask` | 请求 | `delete-task` | hg-gui::backend + hg-desktop/hg-core |
| 200 | `deleteTasks` | 请求 | `delete-tasks` | hg-gui::backend + hg-desktop/hg-core |
| 201 | `deleteTaskWithFiles` | 请求 | `delete-task` | hg-gui::backend + hg-desktop/hg-core |
| 202 | `deleteTasksWithFiles` | 请求 | `delete-tasks` | hg-gui::backend + hg-desktop/hg-core |
| 203 | `deleteSeriesFiles` | 请求 | `delete-series-files` | hg-gui::backend + hg-desktop/hg-core |
| 204 | `deleteEpisodeFile` | 请求 | `delete-episode-file` | hg-gui::backend + hg-desktop/hg-core |
| 205 | `getStorageUsage` | 请求 | `get-storage-usage` | hg-core::store + hg-desktop::shell |
| 206 | `deleteAllDownloaded` | 请求 | `delete-all-downloaded` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 207 | `stopDownload` | 请求 | `stop-download` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 208 | `retryTask` | 请求 | `retry-task` | hg-gui::backend + hg-desktop/hg-core |
| 209 | `retryTasks` | 请求 | `retry-tasks` | hg-gui::backend + hg-desktop/hg-core |
| 210 | `openFolder` | 请求 | `open-folder` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 211 | `showInFolder` | 请求 | `show-in-folder` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 212 | `openEpisodeExternal` | 请求 | `open-episode-external` | hg-desktop::window/stealth/passthrough/boss_key/tray/power/shell + hg-gui |
| 213 | `pauseAll` | 请求 | `pause-all` | hg-gui::backend + hg-desktop/hg-core |
| 214 | `resumeAll` | 请求 | `resume-all` | hg-gui::backend + hg-desktop/hg-core |
| 215 | `getQueueStatus` | 请求 | `get-queue-status` | hg-gui::backend + hg-desktop/hg-core |
| 216 | `onDownloadProgress` | 订阅 | `download-progress` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 217 | `onDownloadTaskAdded` | 订阅 | `download-task-added` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 218 | `onDownloadCompleted` | 订阅 | `download-completed` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 219 | `onDownloadFailed` | 订阅 | `download-failed` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 220 | `onDownloadStopped` | 订阅 | `download-stopped` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |
| 221 | `onDownloadQueueChanged` | 订阅 | `download-queue-changed` | hg-download::queue/parallel/merge_runner/nas/cleanup + hg-gui |

## 验证记录
- 最终 workspace 回归：`cargo test --workspace --offline` 通过 558 项、0 失败、1 ignored（`hg-sources` 在线签名搜索冒烟，带 `--ignored` 实测通过）；`hg-gui` 27 项、`hg-desktop` 80 项、`hg-net` 9 项全绿。
- 未完全接线边界：`hg-gui` 页面尚未全部调用 `hg-desktop` 控制器（见 `PENDING_AUDIT.md` 的 G4/I4/I8/J6 `[~]` 条目）；本表记录的是实现映射与已通过的单元/集成核对。
- `docs/rust-rewrite/TEST_MAPPING.md` 覆盖原仓库 96 个测试文件（src 91、server 5），逐项对应 Rust 单元/集成测试。
- `docs/rust-rewrite/CHECK_MAPPING.md` 覆盖实际 133 个 `check-*.cjs` 加 `src/components/check-ui-state.cjs` 共 134 个检查脚本。
- 各 crate 测试与最终 workspace 门禁结果见 `docs/rust-rewrite/PENDING_AUDIT.md` 与测试执行记录。
