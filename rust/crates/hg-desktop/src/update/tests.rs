use super::*;
use crate::system::{CommandOutput, CommandRunner, SpawnedProcess};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

fn wait_until(label: &str, timeout_ms: u64, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {label}");
}

fn json_response(status: u16, value: &Value) -> UpdateHttpResponse {
    UpdateHttpResponse {
        status,
        headers: HashMap::new(),
        body: value.to_string().into_bytes(),
    }
}

// ===== UpdateService =====

enum HttpReply {
    Ready(Result<UpdateHttpResponse, UpdateHttpError>),
    Blocking {
        started: Arc<(Mutex<bool>, Condvar)>,
        release: Arc<(
            Mutex<Option<Result<UpdateHttpResponse, UpdateHttpError>>>,
            Condvar,
        )>,
    },
}

struct FakeUpdateHttp {
    queue: Mutex<VecDeque<HttpReply>>,
    requests: Mutex<Vec<UpdateHttpRequest>>,
}

impl FakeUpdateHttp {
    fn new(replies: Vec<HttpReply>) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(replies.into()),
            requests: Mutex::new(Vec::new()),
        })
    }

    fn ready(response: Result<UpdateHttpResponse, UpdateHttpError>) -> HttpReply {
        HttpReply::Ready(response)
    }

    fn blocking() -> (
        HttpReply,
        Arc<(Mutex<bool>, Condvar)>,
        Arc<(
            Mutex<Option<Result<UpdateHttpResponse, UpdateHttpError>>>,
            Condvar,
        )>,
    ) {
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(None), Condvar::new()));
        (
            HttpReply::Blocking {
                started: started.clone(),
                release: release.clone(),
            },
            started,
            release,
        )
    }
}

impl UpdateHttpClient for FakeUpdateHttp {
    fn get(&self, request: &UpdateHttpRequest) -> Result<UpdateHttpResponse, UpdateHttpError> {
        self.requests.lock().unwrap().push(request.clone());
        let reply = self.queue.lock().unwrap().pop_front();
        match reply {
            Some(HttpReply::Ready(result)) => result,
            Some(HttpReply::Blocking { started, release }) => {
                {
                    let (lock, cvar) = &*started;
                    *lock.lock().unwrap() = true;
                    cvar.notify_all();
                }
                let (lock, cvar) = &*release;
                let mut guard = lock.lock().unwrap();
                while guard.is_none() {
                    guard = cvar.wait(guard).unwrap();
                }
                guard.clone().unwrap()
            }
            None => Err(UpdateHttpError::new("no queued reply")),
        }
    }

    fn download(
        &self,
        _request: &UpdateHttpRequest,
        _destination: &Path,
        _progress: &(dyn Fn(UpdateDownloadProgress) + Send + Sync),
        _cancel: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<u64, UpdateHttpError> {
        Err(UpdateHttpError::new("download not supported by check fake"))
    }
}

fn release_blocking(
    release: &Arc<(
        Mutex<Option<Result<UpdateHttpResponse, UpdateHttpError>>>,
        Condvar,
    )>,
    result: Result<UpdateHttpResponse, UpdateHttpError>,
) {
    let (lock, cvar) = &**release;
    *lock.lock().unwrap() = Some(result);
    cvar.notify_all();
}

fn wait_started(started: &Arc<(Mutex<bool>, Condvar)>) {
    let (lock, cvar) = &**started;
    let mut guard = lock.lock().unwrap();
    while !*guard {
        guard = cvar
            .wait_timeout(guard, Duration::from_millis(50))
            .unwrap()
            .0;
    }
}

struct ServiceHarness {
    service: UpdateService,
    http: Arc<FakeUpdateHttp>,
    enabled: Arc<AtomicBool>,
    fallback: Arc<AtomicBool>,
    trusted: Arc<AtomicBool>,
    opened: Arc<Mutex<Vec<String>>>,
    open_result: Arc<Mutex<Result<(), String>>>,
}

fn service_harness(http: Arc<FakeUpdateHttp>, version: &str) -> ServiceHarness {
    let enabled = Arc::new(AtomicBool::new(true));
    let fallback = Arc::new(AtomicBool::new(false));
    let trusted = Arc::new(AtomicBool::new(true));
    let opened = Arc::new(Mutex::new(Vec::new()));
    let open_result = Arc::new(Mutex::new(Ok(())));
    let enabled_for = enabled.clone();
    let fallback_for = fallback.clone();
    let trusted_for = trusted.clone();
    let opened_for = opened.clone();
    let open_result_for = open_result.clone();
    let service = UpdateService::new(UpdateServiceOptions {
        http: http.clone(),
        current_version: version.to_string(),
        is_preview: false,
        is_packaged: true,
        platform: "darwin".to_string(),
        portable_mode: "default".to_string(),
        portable_dir: String::new(),
        env: HashMap::new(),
        exec_path: "/Applications/红果短剧.app/Contents/MacOS/红果短剧".to_string(),
        is_enabled: Box::new(move || enabled_for.load(Ordering::SeqCst)),
        is_proxy_startup_fallback: Box::new(move || fallback_for.load(Ordering::SeqCst)),
        is_trusted_sender: Box::new(move || trusted_for.load(Ordering::SeqCst)),
        open_external: Box::new(move |url: &str| {
            opened_for.lock().unwrap().push(url.to_string());
            open_result_for.lock().unwrap().clone()
        }),
        now_ms: Box::new(|| 1_800_000_000_000),
    });
    ServiceHarness {
        service,
        http,
        enabled,
        fallback,
        trusted,
        opened,
        open_result,
    }
}

#[test]
fn update_service_gates_disabled_preview_fallback_and_trusted_sender() {
    let http = FakeUpdateHttp::new(vec![]);
    let h = service_harness(http, "1.2.0");
    h.enabled.store(false, Ordering::SeqCst);
    let result = h.service.check_app_update();
    assert_eq!(result["enabled"], false);
    assert_eq!(result["release"], Value::Null);
    assert_eq!(h.http.requests.lock().unwrap().len(), 0);
    assert_eq!(h.service.open_app_update()["success"], false);

    h.enabled.store(true, Ordering::SeqCst);
    h.trusted.store(false, Ordering::SeqCst);
    let result = h.service.check_app_update();
    assert_eq!(result["enabled"], false);
    assert_eq!(result["release"], Value::Null);
    assert_eq!(result.get("error"), None);
    assert_eq!(h.http.requests.lock().unwrap().len(), 0);
    assert_eq!(h.service.open_app_update()["success"], false);

    h.trusted.store(true, Ordering::SeqCst);
    h.fallback.store(true, Ordering::SeqCst);
    let result = h.service.check_app_update();
    assert_eq!(result["enabled"], false);
    assert_eq!(result["release"], Value::Null);
    assert_eq!(result["error"], "请先修复或明确关闭代理。");
    assert_eq!(h.http.requests.lock().unwrap().len(), 0);

    let preview_http = FakeUpdateHttp::new(vec![]);
    let service = UpdateService::new(UpdateServiceOptions {
        http: preview_http.clone(),
        current_version: "1.2.0".to_string(),
        is_preview: true,
        is_packaged: true,
        platform: "darwin".to_string(),
        portable_mode: "default".to_string(),
        portable_dir: String::new(),
        env: HashMap::new(),
        exec_path: "/Applications/Hongguo.app/Contents/MacOS/Hongguo".to_string(),
        is_enabled: Box::new(|| true),
        is_proxy_startup_fallback: Box::new(|| false),
        is_trusted_sender: Box::new(|| true),
        open_external: Box::new(|_| Ok(())),
        now_ms: Box::new(|| 0),
    });
    assert_eq!(
        service.check_app_update(),
        json!({"enabled": false, "release": null})
    );
    assert_eq!(preview_http.requests.lock().unwrap().len(), 0);
}

#[test]
fn update_service_versions_fixed_url_and_quota_free_fallback() {
    let http = FakeUpdateHttp::new(vec![]);
    let h = service_harness(http, "1.2.0");
    let cases = [
        (
            json!({"tag_name": "v1.1.9", "draft": false, "prerelease": false}),
            None,
        ),
        (
            json!({"tag_name": "1.2", "draft": false, "prerelease": false}),
            None,
        ),
        (
            json!({"tag_name": "v1.2.0", "draft": false, "prerelease": false}),
            None,
        ),
        (
            json!({"tag_name": "v1.2.0-beta.1", "draft": false, "prerelease": false}),
            None,
        ),
        (
            json!({"tag_name": "garbage", "draft": false, "prerelease": false}),
            None,
        ),
        (
            json!({"tag_name": "v2.0", "draft": true, "prerelease": false}),
            None,
        ),
        (
            json!({"tag_name": "v2.0", "draft": false, "prerelease": true}),
            None,
        ),
        (
            json!({"tag_name": "v1.2.1", "html_url": "https://evil.invalid/download"}),
            Some((
                "1.2.1",
                "https://github.com/ShuaiLeiLu/honguo-desktop/releases/tag/v1.2.1",
            )),
        ),
        (
            json!({"tag_name": "v2.0"}),
            Some((
                "2.0",
                "https://github.com/ShuaiLeiLu/honguo-desktop/releases/tag/v2.0",
            )),
        ),
    ];
    for (payload, expected) in cases {
        let http = FakeUpdateHttp::new(vec![FakeUpdateHttp::ready(Ok(json_response(
            200, &payload,
        )))]);
        let h = service_harness(http, "1.2.0");
        let result = h.service.check_app_update();
        assert_eq!(result["enabled"], true);
        assert_eq!(result["error"], "");
        match expected {
            None => assert_eq!(result["release"], Value::Null, "{payload}"),
            Some((version, url)) => {
                assert_eq!(result["release"]["version"], version);
                assert_eq!(result["release"]["url"], url);
                assert_eq!(h.service.open_app_update(), json!({"success": true}));
                assert_eq!(h.opened.lock().unwrap().as_slice(), &[url.to_string()]);
            }
        }
        let requests = h.http.requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            1,
            "invalid primary data must not fall back: {payload}"
        );
        assert_eq!(requests[0].url, RELEASE_LATEST_API);
        assert_eq!(requests[0].timeout_ms, 10_000);
        assert_eq!(requests[0].max_redirects, 0);
        assert_eq!(requests[0].max_bytes, 1024 * 1024);
        assert_eq!(
            requests[0].headers.get("Accept").unwrap(),
            "application/vnd.github+json"
        );
        assert_eq!(
            requests[0].headers.get("User-Agent").unwrap(),
            "Hongguo-Drama-Update-Check"
        );
    }

    let primary_failures = [
        UpdateHttpError::new("network timeout"),
        UpdateHttpError::with_status(403, "HTTP 403"),
        UpdateHttpError::with_status(429, "HTTP 429"),
    ];
    for failure in primary_failures {
        let http = FakeUpdateHttp::new(vec![
            FakeUpdateHttp::ready(Err(failure)),
            FakeUpdateHttp::ready(Ok(json_response(200, &json!({"tag_name": "v2.0"})))),
        ]);
        let h = service_harness(http, "1.2.0");
        let result = h.service.check_app_update();
        assert_eq!(result["release"]["version"], "2.0");
        assert_eq!(result["error"], "");
        let requests = h.http.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].url, RELEASES_LATEST_URL);
        assert_eq!(requests[1].timeout_ms, 10_000);
        assert_eq!(requests[1].max_redirects, 0);
        assert_eq!(requests[1].max_bytes, 1024 * 1024);
        assert_eq!(
            requests[1].headers.get("Accept").unwrap(),
            "application/json"
        );
        assert_eq!(
            requests[1].headers.get("User-Agent").unwrap(),
            "Hongguo-Drama-Update-Check"
        );
    }

    // Primary non-2xx status is also treated as a failure and falls back.
    let http = FakeUpdateHttp::new(vec![
        FakeUpdateHttp::ready(Ok(UpdateHttpResponse {
            status: 403,
            headers: HashMap::new(),
            body: b"rate limited".to_vec(),
        })),
        FakeUpdateHttp::ready(Ok(json_response(200, &json!({"tag_name": "v2.0"})))),
    ]);
    let h = service_harness(http, "1.2.0");
    assert_eq!(h.service.check_app_update()["release"]["version"], "2.0");

    // 302 Location fallback accepted only for the exact official release tag URL.
    let mut headers = HashMap::new();
    headers.insert(
        "location".to_string(),
        "https://github.com/ShuaiLeiLu/honguo-desktop/releases/tag/v2.0".to_string(),
    );
    let http = FakeUpdateHttp::new(vec![
        FakeUpdateHttp::ready(Err(UpdateHttpError::with_status(403, "HTTP 403"))),
        FakeUpdateHttp::ready(Ok(UpdateHttpResponse {
            status: 302,
            headers: headers.clone(),
            body: Vec::new(),
        })),
    ]);
    let h = service_harness(http, "1.2.0");
    let result = h.service.check_app_update();
    assert_eq!(result["release"]["version"], "2.0");
    assert_eq!(
        result["release"]["url"],
        "https://github.com/ShuaiLeiLu/honguo-desktop/releases/tag/v2.0"
    );

    let untrusted_locations = [
        "https://evil.invalid/releases/tag/v2.0",
        "https://github.com/other/repo/releases/tag/v2.0",
        "https://github.com/ShuaiLeiLu/honguo-desktop/releases/tag/v2.0-beta.1",
        "https://github.com/ShuaiLeiLu/honguo-desktop/releases/tag/v2.0?evil=1",
    ];
    for location in untrusted_locations {
        let mut headers = HashMap::new();
        headers.insert("Location".to_string(), location.to_string());
        let http = FakeUpdateHttp::new(vec![
            FakeUpdateHttp::ready(Err(UpdateHttpError::with_status(403, "HTTP 403"))),
            FakeUpdateHttp::ready(Ok(UpdateHttpResponse {
                status: 302,
                headers,
                body: Vec::new(),
            })),
        ]);
        let h = service_harness(http, "1.2.0");
        let result = h.service.check_app_update();
        assert_eq!(result["release"], Value::Null, "{location}");
        assert_eq!(result["error"], CHECK_ERROR);
    }

    // Fallback 200 responses with unsafe or non-new data are rejected.
    for body in [
        json!({"tag_name": "v2.0-beta.1"}),
        json!({"tag_name": "../../evil"}),
        json!({"tag_name": "v2.0", "prerelease": true}),
        json!({"tag_name": "v2.0", "draft": true}),
        json!({"tag_name": "1.2"}),
        Value::String("<html>error</html>".to_string()),
    ] {
        let http = FakeUpdateHttp::new(vec![
            FakeUpdateHttp::ready(Err(UpdateHttpError::with_status(403, "HTTP 403"))),
            FakeUpdateHttp::ready(Ok(json_response(200, &body))),
        ]);
        let h = service_harness(http, "1.2.0");
        let result = h.service.check_app_update();
        assert_eq!(result["release"], Value::Null, "{body}");
    }

    // Network failure after fallback returns the fixed error message and keeps manual release URL.
    let http = FakeUpdateHttp::new(vec![
        FakeUpdateHttp::ready(Err(UpdateHttpError::new("offline"))),
        FakeUpdateHttp::ready(Err(UpdateHttpError::new("offline"))),
    ]);
    let h = service_harness(http, "1.2.0");
    let result = h.service.check_app_update();
    assert_eq!(result["release"], Value::Null);
    assert_eq!(result["error"], CHECK_ERROR);
    assert_eq!(h.service.open_app_update(), json!({"success": true}));
    assert_eq!(
        h.opened.lock().unwrap().as_slice(),
        &[RELEASES_LATEST_URL.to_string()]
    );
    *h.open_result.lock().unwrap() = Err("no browser".to_string());
    let result = h.service.open_app_update();
    assert_eq!(result["success"], false);
    assert_eq!(result["error"], "无法打开浏览器，请稍后重试");
}

#[test]
fn update_service_shares_inflight_request_and_suppresses_late_results() {
    let (reply, started, release) = FakeUpdateHttp::blocking();
    let http = FakeUpdateHttp::new(vec![reply]);
    let h = service_harness(http, "1.2.0");
    let service_a = h.service;
    // UpdateService is not Clone; run two checks via a shared helper by
    // invoking the first check on a helper thread requires ownership. Instead
    // exercise the same service through scoped access by moving the service in
    // an Arc-like static? UpdateService methods take &self, so wrap in thread
    // scope borrowing the local service.
    let (first_result, second_result) = std::thread::scope(|scope| {
        let first = scope.spawn(|| service_a.check_app_update());
        wait_started(&started);
        let second = scope.spawn(|| service_a.check_app_update());
        std::thread::sleep(Duration::from_millis(20));
        release_blocking(
            &release,
            Ok(json_response(200, &json!({"tag_name": "v3.0"}))),
        );
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_eq!(first_result["release"]["version"], "3.0");
    assert_eq!(second_result["release"]["version"], "3.0");
    assert_eq!(h.http.requests.lock().unwrap().len(), 1);

    // Disabled while pending suppresses the late primary result.
    let (reply, started, release) = FakeUpdateHttp::blocking();
    let http = FakeUpdateHttp::new(vec![reply]);
    let h = service_harness(http, "1.2.0");
    let enabled = h.enabled.clone();
    let result = std::thread::scope(|scope| {
        let handle = scope.spawn(|| h.service.check_app_update());
        wait_started(&started);
        enabled.store(false, Ordering::SeqCst);
        release_blocking(
            &release,
            Ok(json_response(200, &json!({"tag_name": "v3.0"}))),
        );
        handle.join().unwrap()
    });
    assert_eq!(result["enabled"], false);
    assert_eq!(result["release"], Value::Null);
    assert_eq!(result["error"], "");
    assert!(h.service.latest_release().is_none());
    let opened = h.service.open_app_update();
    assert_eq!(opened["success"], false);
    assert_eq!(opened["error"], "更新信息已失效，请稍后重试");

    // Disabled while pending during the fallback also suppresses the late result.
    let (reply, started, release) = FakeUpdateHttp::blocking();
    let http = FakeUpdateHttp::new(vec![
        FakeUpdateHttp::ready(Err(UpdateHttpError::with_status(403, "HTTP 403"))),
        reply,
    ]);
    let h = service_harness(http, "1.2.0");
    let enabled = h.enabled.clone();
    let result = std::thread::scope(|scope| {
        let handle = scope.spawn(|| h.service.check_app_update());
        wait_started(&started);
        enabled.store(false, Ordering::SeqCst);
        release_blocking(
            &release,
            Ok(json_response(200, &json!({"tag_name": "v3.0"}))),
        );
        handle.join().unwrap()
    });
    assert_eq!(result["enabled"], false);
    assert_eq!(result["release"], Value::Null);
    assert_eq!(result["error"], "");
    assert!(h.service.latest_release().is_none());
}

#[test]
fn schedule_support_state_and_install_blockers_match_desktop_contract() {
    let schedule = UpdateSchedule::default();
    assert!(schedule.should_check(1_000, false));
    schedule.mark_checked(1_000);
    assert_eq!(schedule.last_check_ms(), Some(1_000));
    assert!(!schedule.should_check(1_000 + CHECK_INTERVAL_MS - 1, false));
    assert!(schedule.should_check(1_000 + CHECK_INTERVAL_MS, false));
    assert!(schedule.should_check(1_000, true));

    let http = FakeUpdateHttp::new(vec![]);
    let h = service_harness(http, "1.2.0");
    let state = h.service.app_update_state();
    assert_eq!(state["supported"], true);
    assert_eq!(state["reason"], "");
    assert_eq!(state["status"], "idle");
    assert_eq!(state["version"], Value::Null);
    assert_eq!(state["percent"], 0);
    assert_eq!(state["error"], "");
    assert_eq!(state["downloaded"], false);

    let linux_http = FakeUpdateHttp::new(vec![]);
    let service = UpdateService::new(UpdateServiceOptions {
        http: linux_http,
        current_version: "1.2.0".to_string(),
        is_preview: false,
        is_packaged: true,
        platform: "linux".to_string(),
        portable_mode: "default".to_string(),
        portable_dir: String::new(),
        env: HashMap::new(),
        exec_path: "/usr/bin/hongguo".to_string(),
        is_enabled: Box::new(|| true),
        is_proxy_startup_fallback: Box::new(|| false),
        is_trusted_sender: Box::new(|| true),
        open_external: Box::new(|_| Ok(())),
        now_ms: Box::new(|| 0),
    });
    assert_eq!(service.app_update_state()["supported"], false);
    assert_eq!(service.app_update_state()["reason"], NON_DARWIN_WIN_REASON);

    let blocker = |pending_update_operations,
                   download_runs,
                   download_queue_len,
                   source_retry_timers,
                   merge_running,
                   compat_preparing,
                   online_preparing,
                   storage_error| {
        install_blocker_reason(&InstallBlockerInput {
            pending_update_operations,
            download_runs,
            download_queue_len,
            source_retry_timers,
            merge_running,
            compat_preparing,
            online_preparing,
            storage_error,
        })
    };
    assert_eq!(
        blocker(true, 0, 0, 0, false, 0, 0, false),
        "正在处理任务或保存设置，请稍后再安装更新。"
    );
    assert_eq!(
        blocker(false, 1, 0, 0, false, 0, 0, false),
        "还有下载或等待重试的任务，请先在下载管理中暂停全部任务，再安装更新。"
    );
    assert_eq!(
        blocker(false, 0, 1, 0, false, 0, 0, false),
        "还有下载或等待重试的任务，请先在下载管理中暂停全部任务，再安装更新。"
    );
    assert_eq!(
        blocker(false, 0, 0, 1, false, 0, 0, false),
        "还有下载或等待重试的任务，请先在下载管理中暂停全部任务，再安装更新。"
    );
    assert_eq!(
        blocker(false, 0, 0, 0, true, 0, 0, false),
        "正在合并或准备视频，请等待完成或取消后再安装。"
    );
    assert_eq!(
        blocker(false, 0, 0, 0, false, 1, 0, false),
        "正在合并或准备视频，请等待完成或取消后再安装。"
    );
    assert_eq!(
        blocker(false, 0, 0, 0, false, 0, 1, false),
        "正在合并或准备视频，请等待完成或取消后再安装。"
    );
    assert_eq!(
        blocker(false, 0, 0, 0, false, 0, 0, true),
        "本地数据保存异常，请先处理保存问题，再安装更新。"
    );
    assert_eq!(blocker(false, 0, 0, 0, false, 0, 0, false), "");
}

// ===== UpdateInstaller =====

enum CheckReply {
    Ready(Result<UpdateCheckResult, String>),
    Deferred(std::sync::mpsc::Receiver<Result<UpdateCheckResult, String>>),
}

enum DownloadEvent {
    Progress(f64),
    DownloadedNotice(Option<String>),
    Finish(Result<UpdateDownloadResult, String>),
}

enum DownloadReply {
    Ready {
        result: Result<UpdateDownloadResult, String>,
        progress: Vec<f64>,
    },
    Deferred(std::sync::mpsc::Receiver<DownloadEvent>),
}

struct FakeUpdateBackend {
    config: Mutex<Option<UpdateBackendConfig>>,
    checks: AtomicUsize,
    downloads: AtomicUsize,
    quits: AtomicUsize,
    close_server: AtomicUsize,
    native_checks: AtomicUsize,
    check_queue: Mutex<VecDeque<CheckReply>>,
    check_senders: Mutex<VecDeque<std::sync::mpsc::Sender<Result<UpdateCheckResult, String>>>>,
    download_queue: Mutex<VecDeque<DownloadReply>>,
    download_senders: Mutex<VecDeque<std::sync::mpsc::Sender<DownloadEvent>>>,
    tokens: Mutex<Vec<Arc<UpdateCancellationToken>>>,
    native_present: AtomicBool,
    native_check_error: Mutex<Option<String>>,
    native_events: Mutex<VecDeque<Result<(), String>>>,
    native_ready_signal: Condvar,
}

impl FakeUpdateBackend {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            config: Mutex::new(None),
            checks: AtomicUsize::new(0),
            downloads: AtomicUsize::new(0),
            quits: AtomicUsize::new(0),
            close_server: AtomicUsize::new(0),
            native_checks: AtomicUsize::new(0),
            check_queue: Mutex::new(VecDeque::new()),
            check_senders: Mutex::new(VecDeque::new()),
            download_queue: Mutex::new(VecDeque::new()),
            download_senders: Mutex::new(VecDeque::new()),
            tokens: Mutex::new(Vec::new()),
            native_present: AtomicBool::new(false),
            native_check_error: Mutex::new(None),
            native_events: Mutex::new(VecDeque::new()),
            native_ready_signal: Condvar::new(),
        })
    }

    fn defer_check(&self) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.check_queue
            .lock()
            .unwrap()
            .push_back(CheckReply::Deferred(rx));
        self.check_senders.lock().unwrap().push_back(tx);
    }

    fn ready_check(&self, result: Result<UpdateCheckResult, String>) {
        self.check_queue
            .lock()
            .unwrap()
            .push_back(CheckReply::Ready(result));
    }

    fn checked(&self, version: &str) {
        let sender = self.check_senders.lock().unwrap().pop_front().unwrap();
        sender
            .send(Ok(UpdateCheckResult {
                version: Some(version.to_string()),
                token: Arc::new(UpdateCancellationToken::new()),
            }))
            .unwrap();
    }

    fn defer_download(&self) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.download_queue
            .lock()
            .unwrap()
            .push_back(DownloadReply::Deferred(rx));
        self.download_senders.lock().unwrap().push_back(tx);
    }

    fn ready_download(&self, result: Result<UpdateDownloadResult, String>, progress: Vec<f64>) {
        self.download_queue
            .lock()
            .unwrap()
            .push_back(DownloadReply::Ready { result, progress });
    }

    fn send_progress(&self, percent: f64) {
        let sender = self.download_senders.lock().unwrap().front().cloned();
        if let Some(sender) = sender {
            let _ = sender.send(DownloadEvent::Progress(percent));
        }
    }

    fn send_downloaded_notice(&self, file: Option<&str>) {
        let sender = self.download_senders.lock().unwrap().front().cloned();
        if let Some(sender) = sender {
            let _ = sender.send(DownloadEvent::DownloadedNotice(
                file.map(|value| value.to_string()),
            ));
        }
    }

    fn finish_download(&self, result: Result<UpdateDownloadResult, String>) {
        let sender = self.download_senders.lock().unwrap().pop_front().unwrap();
        sender.send(DownloadEvent::Finish(result)).unwrap();
    }

    fn emit_native_downloaded(&self) {
        self.native_events.lock().unwrap().push_back(Ok(()));
        self.native_ready_signal.notify_all();
    }

    fn emit_native_error(&self) {
        self.native_events
            .lock()
            .unwrap()
            .push_back(Err("native error".to_string()));
        self.native_ready_signal.notify_all();
    }

    fn token(&self, index: usize) -> Arc<UpdateCancellationToken> {
        self.tokens.lock().unwrap()[index].clone()
    }
}

impl UpdateBackend for FakeUpdateBackend {
    fn configure(&self, config: &UpdateBackendConfig) {
        *self.config.lock().unwrap() = Some(config.clone());
    }

    fn check_for_updates(&self) -> Result<UpdateCheckResult, String> {
        self.checks.fetch_add(1, Ordering::SeqCst);
        let reply = self.check_queue.lock().unwrap().pop_front();
        let result = match reply {
            None => Ok(UpdateCheckResult {
                version: Some("1.81.0".to_string()),
                token: Arc::new(UpdateCancellationToken::new()),
            }),
            Some(CheckReply::Ready(result)) => result,
            Some(CheckReply::Deferred(rx)) => rx.recv().unwrap(),
        };
        if let Ok(value) = &result {
            self.tokens.lock().unwrap().push(value.token.clone());
        }
        result
    }

    fn download_update(
        &self,
        token: &Arc<UpdateCancellationToken>,
        progress: &(dyn Fn(f64) + Send + Sync),
    ) -> Result<UpdateDownloadResult, String> {
        self.downloads.fetch_add(1, Ordering::SeqCst);
        let reply = self.download_queue.lock().unwrap().pop_front();
        match reply {
            None => Ok(UpdateDownloadResult {
                files: vec!["/synthetic/update.zip".to_string()],
                downloaded_file: None,
            }),
            Some(DownloadReply::Ready {
                result,
                progress: steps,
            }) => {
                for step in steps {
                    progress(step);
                }
                result
            }
            Some(DownloadReply::Deferred(rx)) => {
                let mut noticed: Option<Option<String>> = None;
                loop {
                    match rx.recv().unwrap() {
                        DownloadEvent::Progress(step) => {
                            let _ = token;
                            progress(step);
                        }
                        DownloadEvent::DownloadedNotice(file) => {
                            noticed = Some(file);
                        }
                        DownloadEvent::Finish(result) => {
                            return result.map(|mut value| {
                                if value.downloaded_file.is_none() {
                                    if let Some(Some(file)) = &noticed {
                                        value.downloaded_file = Some(file.clone());
                                    }
                                }
                                value
                            });
                        }
                    }
                }
            }
        }
    }

    fn has_native_updater(&self) -> bool {
        self.native_present.load(Ordering::SeqCst)
    }

    fn native_check_for_updates(&self) -> Result<(), String> {
        self.native_checks.fetch_add(1, Ordering::SeqCst);
        if let Some(error) = self.native_check_error.lock().unwrap().clone() {
            return Err(error);
        }
        Ok(())
    }

    fn wait_native_update_downloaded(
        &self,
        _token: &Arc<UpdateCancellationToken>,
    ) -> Result<(), String> {
        let mut events = self.native_events.lock().unwrap();
        while events.is_empty() {
            events = self.native_ready_signal.wait(events).unwrap();
        }
        events.pop_front().unwrap()
    }

    fn quit_and_install(&self) -> Result<(), String> {
        self.quits.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn close_server_if_exists(&self) {
        self.close_server.fetch_add(1, Ordering::SeqCst);
    }
}

struct FakeMacSelfReplace {
    calls: Mutex<Vec<(String, String)>>,
    proceed: Mutex<Vec<bool>>,
    fail_next: AtomicBool,
}

impl FakeMacSelfReplace {
    fn new(fail_next: bool) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            proceed: Mutex::new(Vec::new()),
            fail_next: AtomicBool::new(fail_next),
        })
    }
}

impl MacSelfReplace for FakeMacSelfReplace {
    fn should_use(&self) -> bool {
        true
    }

    fn install(
        &self,
        zip_path: &str,
        expected_version: &str,
        can_proceed: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<MacInstallOutcome, MacUpdateError> {
        self.calls
            .lock()
            .unwrap()
            .push((zip_path.to_string(), expected_version.to_string()));
        if self.fail_next.swap(false, Ordering::SeqCst) {
            return Err(MacUpdateError::with_diagnostic(
                "当前安装目录没有写入权限，请前往发布页手动下载安装。",
                "PRIVATE_PATH_LEAK",
            ));
        }
        let proceed = can_proceed();
        self.proceed.lock().unwrap().push(proceed);
        Ok(MacInstallOutcome {
            handed_off: proceed,
        })
    }
}

struct InstallerHarness {
    installer: UpdateInstaller,
    backend: Arc<FakeUpdateBackend>,
    enabled: Arc<AtomicBool>,
    blocker: Arc<Mutex<String>>,
    events: Arc<Mutex<Vec<Value>>>,
    _runner: Arc<DummyRunner>,
}

struct DummyRunner;

impl CommandRunner for DummyRunner {
    fn run(
        &self,
        _program: &str,
        _args: &[String],
        _envs: &[(String, String)],
        _timeout_ms: Option<u64>,
    ) -> Result<CommandOutput, String> {
        Err("not used".to_string())
    }

    fn run_with_input(
        &self,
        _program: &str,
        _args: &[String],
        _input: &str,
        _timeout_ms: Option<u64>,
    ) -> Result<CommandOutput, String> {
        Err("not used".to_string())
    }

    fn spawn(
        &self,
        _program: &str,
        _args: &[String],
        _envs: &[(String, String)],
    ) -> Result<Arc<dyn SpawnedProcess>, String> {
        Err("not used".to_string())
    }
}

fn installer_harness_with_mac(
    backend: Arc<FakeUpdateBackend>,
    mac: Option<Arc<dyn MacSelfReplace>>,
) -> InstallerHarness {
    let enabled = Arc::new(AtomicBool::new(true));
    let blocker = Arc::new(Mutex::new(String::new()));
    let events = Arc::new(Mutex::new(Vec::new()));
    let enabled_for = enabled.clone();
    let blocker_for = blocker.clone();
    let events_for = events.clone();
    let installer = UpdateInstaller::new(UpdateInstallerOptions {
        backend: backend.clone(),
        current_version: "1.80.0".to_string(),
        is_enabled: Box::new(move || enabled_for.load(Ordering::SeqCst)),
        install_blocker: Box::new(move || blocker_for.lock().unwrap().clone()),
        emit: Box::new(move |state: &Value| {
            events_for.lock().unwrap().push(state.clone());
        }),
        mac_self_replace: mac,
    });
    InstallerHarness {
        installer,
        backend,
        enabled,
        blocker,
        events,
        _runner: Arc::new(DummyRunner),
    }
}

fn installer_harness(backend: Arc<FakeUpdateBackend>) -> InstallerHarness {
    installer_harness_with_mac(backend, None)
}

fn ready_download(harness: &InstallerHarness) -> Value {
    let result = harness.installer.download("1.81");
    assert_eq!(result["success"], true, "{result}");
    result
}

#[test]
fn installer_configures_no_auto_download_progress_and_explicit_install() {
    let backend = FakeUpdateBackend::new();
    backend.defer_check();
    backend.ready_download(
        Ok(UpdateDownloadResult {
            files: vec!["/synthetic/update.zip".to_string()],
            downloaded_file: None,
        }),
        vec![],
    );
    let harness = installer_harness(backend.clone());
    let config = backend.config.lock().unwrap().clone().unwrap();
    assert!(!config.auto_download);
    assert!(!config.auto_install_on_app_quit);
    assert!(!config.allow_downgrade);
    assert!(!config.allow_prerelease);
    assert!(config.disable_web_installer);
    assert!(config.disable_differential_download);
    assert_eq!(config.feed_provider, "github");
    assert_eq!(config.feed_owner, "ShuaiLeiLu");
    assert_eq!(config.feed_repo, "honguo-desktop");
    assert_eq!(harness.installer.get_state()["supported"], true);
    assert_eq!(harness.installer.get_state()["status"], "idle");

    let before_download = harness.installer.install();
    assert_eq!(before_download["success"], false);
    assert_eq!(before_download["error"], "请先完成更新下载。");

    let worker = harness.installer.clone();
    let handle = std::thread::spawn(move || worker.download("1.81"));
    wait_until("check", 2_000, || {
        backend.checks.load(Ordering::SeqCst) == 1
    });
    let duplicate_worker = harness.installer.clone();
    let duplicate = std::thread::spawn(move || duplicate_worker.download("1.81"));
    std::thread::sleep(Duration::from_millis(20));
    backend.checked("1.81.0");
    wait_until("download", 2_000, || {
        backend.downloads.load(Ordering::SeqCst) == 1
    });
    let first = handle.join().unwrap();
    let second = duplicate.join().unwrap();
    assert_eq!(first["success"], true);
    assert_eq!(second["success"], true);
    assert_eq!(backend.checks.load(Ordering::SeqCst), 1);
    assert_eq!(backend.downloads.load(Ordering::SeqCst), 1);
    assert_eq!(backend.quits.load(Ordering::SeqCst), 0);
    let state = harness.installer.get_state();
    assert_eq!(state["status"], "downloaded");
    assert_eq!(state["version"], "1.81");
    assert_eq!(state["percent"], 100);
    assert_eq!(state["downloaded"], true);
    assert!(!harness
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|event| event["status"] == "installing"));

    // Downloading the same verified version again is a no-op.
    let again = harness.installer.download("1.81");
    assert_eq!(again["success"], true);
    assert_eq!(backend.checks.load(Ordering::SeqCst), 1);

    // Install blocker leaves state downloaded and does not quit.
    *harness.blocker.lock().unwrap() = "请先暂停下载".to_string();
    let blocked = harness.installer.install();
    assert_eq!(blocked["success"], false);
    assert_eq!(blocked["error"], "请先暂停下载");
    assert_eq!(harness.installer.get_state()["status"], "downloaded");
    assert_eq!(backend.quits.load(Ordering::SeqCst), 0);
    *harness.blocker.lock().unwrap() = String::new();
    let installed = harness.installer.install();
    assert_eq!(installed["success"], true);
    assert_eq!(installed["state"]["status"], "installing");
    let second_click = harness.installer.install();
    assert_eq!(second_click["success"], false);
    wait_until("quit", 2_000, || backend.quits.load(Ordering::SeqCst) == 1);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(backend.quits.load(Ordering::SeqCst), 1);
}

#[test]
fn installer_rejects_changed_versions_and_sanitizes_download_failures() {
    for version in ["1.80.0", "1.79.0", "1.82.0", "1.81.0-beta.1"] {
        let backend = FakeUpdateBackend::new();
        backend.ready_check(Ok(UpdateCheckResult {
            version: Some(version.to_string()),
            token: Arc::new(UpdateCancellationToken::new()),
        }));
        let harness = installer_harness(backend.clone());
        let result = harness.installer.download("1.81");
        assert_eq!(result["success"], false, "{version}");
        assert_eq!(result["error"], "新版信息已变化，请重新检查更新。");
        assert_eq!(backend.downloads.load(Ordering::SeqCst), 0);
        assert_eq!(harness.installer.get_state()["status"], "error");
    }

    let backend = FakeUpdateBackend::new();
    backend.ready_download(Err("sha512 mismatch: PRIVATE_URL".to_string()), vec![]);
    let harness = installer_harness(backend.clone());
    let result = harness.installer.download("1.81");
    assert_eq!(result["success"], false);
    assert_eq!(result["error"], DOWNLOAD_ERROR);
    assert_eq!(harness.installer.get_state()["status"], "error");
    assert_eq!(harness.installer.install()["success"], false);
    let emitted = serde_json::to_string(&*harness.events.lock().unwrap()).unwrap();
    assert!(!emitted.contains("PRIVATE_URL"));
    assert!(!emitted.contains("sha512 mismatch"));
    assert_eq!(backend.quits.load(Ordering::SeqCst), 0);

    let disabled_backend = FakeUpdateBackend::new();
    let disabled = installer_harness(disabled_backend.clone());
    disabled.enabled.store(false, Ordering::SeqCst);
    let result = disabled.installer.download("1.81");
    assert_eq!(result["success"], false);
    assert_eq!(result["error"], UPDATES_DISABLED);
    assert_eq!(disabled_backend.checks.load(Ordering::SeqCst), 0);
}

#[test]
fn installer_progress_clamps_and_cancellation_races_are_ignored() {
    let backend = FakeUpdateBackend::new();
    backend.defer_check();
    backend.defer_download();
    let harness = installer_harness(backend.clone());
    let worker = harness.installer.clone();
    let handle = std::thread::spawn(move || worker.download("1.81"));
    wait_until("check", 2_000, || {
        backend.checks.load(Ordering::SeqCst) == 1
    });
    backend.checked("1.81.0");
    wait_until("download", 2_000, || {
        backend.downloads.load(Ordering::SeqCst) == 1
    });
    backend.send_progress(46.7);
    wait_until("progress 46", 2_000, || {
        harness.installer.get_state()["percent"] == 46
    });
    backend.send_progress(200.0);
    wait_until("progress 100", 2_000, || {
        harness.installer.get_state()["percent"] == 100
    });
    backend.send_progress(-5.0);
    wait_until("progress 0", 2_000, || {
        harness.installer.get_state()["percent"] == 0
    });
    backend.finish_download(Ok(UpdateDownloadResult {
        files: vec!["/synthetic/update.zip".to_string()],
        downloaded_file: None,
    }));
    let result = handle.join().unwrap();
    assert_eq!(result["success"], true);
    assert_eq!(harness.installer.get_state()["percent"], 100);
    assert_eq!(harness.installer.get_state()["status"], "downloaded");

    // Cancel while check is in flight: late check result token is cancelled.
    let backend = FakeUpdateBackend::new();
    backend.defer_check();
    let harness = installer_harness(backend.clone());
    let worker = harness.installer.clone();
    let handle = std::thread::spawn(move || worker.download("1.81"));
    wait_until("check", 2_000, || {
        backend.checks.load(Ordering::SeqCst) == 1
    });
    harness.enabled.store(false, Ordering::SeqCst);
    let cancelled = harness.installer.cancel();
    assert_eq!(cancelled["success"], true);
    assert_eq!(harness.installer.get_state()["status"], "idle");
    backend.checked("1.81.0");
    let result = handle.join().unwrap();
    assert_eq!(result["success"], false);
    assert_eq!(result["error"], UPDATE_CANCELLED);
    assert_eq!(backend.downloads.load(Ordering::SeqCst), 0);
    assert!(backend.token(0).is_cancelled());

    // Cancel while download is in flight: late events cannot install or mark ready.
    let backend = FakeUpdateBackend::new();
    backend.defer_check();
    backend.defer_download();
    let harness = installer_harness(backend.clone());
    let worker = harness.installer.clone();
    let handle = std::thread::spawn(move || worker.download("1.81"));
    wait_until("check", 2_000, || {
        backend.checks.load(Ordering::SeqCst) == 1
    });
    backend.checked("1.81.0");
    wait_until("download", 2_000, || {
        backend.downloads.load(Ordering::SeqCst) == 1
    });
    harness.enabled.store(false, Ordering::SeqCst);
    harness.installer.cancel();
    assert!(backend.token(0).is_cancelled());
    backend.send_downloaded_notice(Some("/synthetic/late.zip"));
    assert_eq!(harness.installer.get_state()["status"], "idle");
    assert_eq!(harness.installer.get_state()["downloaded"], false);
    assert_eq!(harness.installer.install()["success"], false);
    backend.finish_download(Ok(UpdateDownloadResult {
        files: vec!["/synthetic/late.zip".to_string()],
        downloaded_file: Some("/synthetic/late.zip".to_string()),
    }));
    let result = handle.join().unwrap();
    assert_eq!(result["success"], false);
    assert_eq!(result["error"], UPDATE_CANCELLED);
    assert_eq!(harness.installer.get_state()["status"], "idle");
    assert_eq!(harness.installer.install()["success"], false);
}

#[test]
fn installer_manual_cancel_drains_old_operation_before_queued_retry() {
    let backend = FakeUpdateBackend::new();
    backend.defer_check();
    backend.defer_download();
    backend.defer_check();
    backend.defer_download();
    let harness = installer_harness(backend.clone());
    let old_worker = harness.installer.clone();
    let old = std::thread::spawn(move || old_worker.download("1.81"));
    wait_until("first check", 2_000, || {
        backend.checks.load(Ordering::SeqCst) == 1
    });
    backend.checked("1.81.0");
    wait_until("first download", 2_000, || {
        backend.downloads.load(Ordering::SeqCst) == 1
    });
    let cancelled = harness.installer.cancel();
    assert_eq!(cancelled["success"], true);
    assert!(backend.token(0).is_cancelled());
    let retry_worker = harness.installer.clone();
    let retry = std::thread::spawn(move || retry_worker.download("1.81"));
    std::thread::sleep(Duration::from_millis(20));
    // Late progress and downloaded notices on the cancelled operation are ignored.
    backend.send_progress(99.0);
    backend.send_downloaded_notice(Some("/synthetic/late.zip"));
    assert_eq!(harness.installer.get_state()["status"], "idle");
    assert_eq!(harness.installer.install()["success"], false);
    assert_eq!(backend.checks.load(Ordering::SeqCst), 1);
    backend.finish_download(Err("cancelled".to_string()));
    let old_result = old.join().unwrap();
    assert_eq!(old_result["success"], false);
    assert_eq!(old_result["error"], UPDATE_CANCELLED);
    wait_until("retry check", 2_000, || {
        backend.checks.load(Ordering::SeqCst) == 2
    });
    backend.checked("1.81.0");
    wait_until("retry download", 2_000, || {
        backend.downloads.load(Ordering::SeqCst) == 2
    });
    backend.send_downloaded_notice(Some("/synthetic/retry.zip"));
    assert_eq!(harness.installer.get_state()["status"], "downloading");
    assert_eq!(harness.installer.install()["success"], false);
    backend.finish_download(Ok(UpdateDownloadResult {
        files: Vec::new(),
        downloaded_file: None,
    }));
    let retry_result = retry.join().unwrap();
    assert_eq!(retry_result["success"], true);
    assert_eq!(harness.installer.get_state()["status"], "downloaded");
    assert_eq!(harness.installer.get_state()["version"], "1.81");

    // Cancelling a queued retry while the old operation is still draining never starts it.
    let backend = FakeUpdateBackend::new();
    backend.defer_check();
    let harness = installer_harness(backend.clone());
    let first_worker = harness.installer.clone();
    let first = std::thread::spawn(move || first_worker.download("1.81"));
    wait_until("check", 2_000, || {
        backend.checks.load(Ordering::SeqCst) == 1
    });
    harness.installer.cancel();
    let queued_worker = harness.installer.clone();
    let queued = std::thread::spawn(move || queued_worker.download("1.81"));
    std::thread::sleep(Duration::from_millis(20));
    harness.installer.cancel();
    backend.checked("1.81.0");
    let first_result = first.join().unwrap();
    let queued_result = queued.join().unwrap();
    assert_eq!(first_result["success"], false);
    assert_eq!(queued_result["success"], false);
    assert_eq!(queued_result["error"], UPDATE_CANCELLED);
    assert_eq!(backend.checks.load(Ordering::SeqCst), 1);
    assert_eq!(backend.downloads.load(Ordering::SeqCst), 0);
    assert!(backend.token(0).is_cancelled());
}

#[test]
fn installer_mac_self_replace_bypasses_native_and_retries_after_error() {
    let backend = FakeUpdateBackend::new();
    backend.native_present.store(true, Ordering::SeqCst);
    backend.ready_download(
        Ok(UpdateDownloadResult {
            files: Vec::new(),
            downloaded_file: Some("/tmp/verified-1.81.zip".to_string()),
        }),
        vec![],
    );
    let mac = FakeMacSelfReplace::new(true);
    let harness = installer_harness_with_mac(backend.clone(), Some(mac.clone()));
    ready_download(&harness);
    let install = harness.installer.install();
    assert_eq!(install["success"], true);
    wait_until("self replace error", 2_000, || {
        harness.installer.get_state()["status"] == "error"
    });
    let state = harness.installer.get_state();
    assert_eq!(
        state["error"],
        "当前安装目录没有写入权限，请前往发布页手动下载安装。"
    );
    let serialized = serde_json::to_string(&state).unwrap();
    assert!(!serialized.contains("PRIVATE_PATH_LEAK"));
    let second = harness.installer.install();
    assert_eq!(second["success"], true);
    wait_until("second self replace", 2_000, || {
        mac.calls.lock().unwrap().len() == 2
    });
    let calls = mac.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec![
            ("/tmp/verified-1.81.zip".to_string(), "1.81".to_string()),
            ("/tmp/verified-1.81.zip".to_string(), "1.81".to_string())
        ]
    );
    assert_eq!(mac.proceed.lock().unwrap().as_slice(), &[true]);
    assert_eq!(backend.close_server.load(Ordering::SeqCst), 2);
    assert_eq!(backend.native_checks.load(Ordering::SeqCst), 0);
    assert_eq!(backend.quits.load(Ordering::SeqCst), 0);
}

#[test]
fn installer_native_updater_guards_retry_block_cancel_and_sync_failure() {
    // Native error on first attempt resets readiness; retry prepares once and quits once.
    let backend = FakeUpdateBackend::new();
    backend.native_present.store(true, Ordering::SeqCst);
    let harness = installer_harness(backend.clone());
    ready_download(&harness);
    assert_eq!(harness.installer.install()["success"], true);
    wait_until("native check", 2_000, || {
        backend.native_checks.load(Ordering::SeqCst) == 1
    });
    assert_eq!(backend.quits.load(Ordering::SeqCst), 0);
    backend.emit_native_error();
    wait_until("install error", 2_000, || {
        harness.installer.get_state()["status"] == "error"
    });
    assert_eq!(harness.installer.get_state()["error"], MANUAL_INSTALL_ERROR);
    ready_download(&harness);
    assert_eq!(harness.installer.install()["success"], true);
    wait_until("native check retry", 2_000, || {
        backend.native_checks.load(Ordering::SeqCst) == 2
    });
    backend.emit_native_downloaded();
    wait_until("native quit", 2_000, || {
        backend.quits.load(Ordering::SeqCst) == 1
    });
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(backend.native_checks.load(Ordering::SeqCst), 2);
    assert_eq!(backend.quits.load(Ordering::SeqCst), 1);

    // Busy state at native readiness rechecks blocker and does not quit.
    let backend = FakeUpdateBackend::new();
    backend.native_present.store(true, Ordering::SeqCst);
    let harness = installer_harness(backend.clone());
    ready_download(&harness);
    assert_eq!(harness.installer.install()["success"], true);
    wait_until("native check", 2_000, || {
        backend.native_checks.load(Ordering::SeqCst) == 1
    });
    *harness.blocker.lock().unwrap() = "正在保存设置".to_string();
    backend.emit_native_downloaded();
    wait_until("blocked readiness", 2_000, || {
        harness.installer.get_state()["status"] == "downloaded"
    });
    assert_eq!(harness.installer.get_state()["error"], "正在保存设置");
    assert_eq!(backend.quits.load(Ordering::SeqCst), 0);
    *harness.blocker.lock().unwrap() = String::new();
    assert_eq!(harness.installer.install()["success"], true);
    wait_until("quit after block", 2_000, || {
        backend.quits.load(Ordering::SeqCst) == 1
    });
    assert_eq!(backend.native_checks.load(Ordering::SeqCst), 1);

    // Cancellation prevents a late native readiness event from quitting.
    let backend = FakeUpdateBackend::new();
    backend.native_present.store(true, Ordering::SeqCst);
    let harness = installer_harness(backend.clone());
    ready_download(&harness);
    assert_eq!(harness.installer.install()["success"], true);
    wait_until("native check", 2_000, || {
        backend.native_checks.load(Ordering::SeqCst) == 1
    });
    harness.enabled.store(false, Ordering::SeqCst);
    harness.installer.cancel();
    backend.emit_native_downloaded();
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(backend.quits.load(Ordering::SeqCst), 0);
    assert_eq!(harness.installer.get_state()["status"], "idle");

    // Synchronous native preparation failure revokes deferred installation.
    let backend = FakeUpdateBackend::new();
    backend.native_present.store(true, Ordering::SeqCst);
    *backend.native_check_error.lock().unwrap() =
        Some("native preparation unavailable".to_string());
    let harness = installer_harness(backend.clone());
    ready_download(&harness);
    assert_eq!(harness.installer.install()["success"], true);
    wait_until("sync native failure", 2_000, || {
        harness.installer.get_state()["status"] == "error"
    });
    assert_eq!(harness.installer.get_state()["error"], START_INSTALL_ERROR);
    backend.emit_native_downloaded();
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(backend.quits.load(Ordering::SeqCst), 0);
}

#[test]
fn installer_sync_check_failure_releases_operation_for_retry() {
    let backend = FakeUpdateBackend::new();
    backend.ready_check(Err("synchronous check failure".to_string()));
    backend.ready_check(Ok(UpdateCheckResult {
        version: Some("1.81.0".to_string()),
        token: Arc::new(UpdateCancellationToken::new()),
    }));
    let harness = installer_harness(backend.clone());
    let first = harness.installer.download("1.81");
    assert_eq!(first["success"], false);
    assert_eq!(first["error"], DOWNLOAD_ERROR);
    let second = harness.installer.download("1.81");
    assert_eq!(second["success"], true);
    assert_eq!(backend.checks.load(Ordering::SeqCst), 2);
    assert_eq!(backend.downloads.load(Ordering::SeqCst), 1);
    assert_eq!(harness.installer.get_state()["status"], "downloaded");
}

#[test]
fn reqwest_update_client_handles_no_redirect_get_and_stream_download() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        for index in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let mut request = Vec::new();
            loop {
                let read = stream.read(&mut buffer).unwrap_or(0);
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let response = if index == 0 {
                "HTTP/1.1 302 Found\r\nLocation: https://example.invalid/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
            } else {
                let body = "binary-update-payload";
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
            };
            let _ = stream.write_all(response.as_bytes());
        }
    });
    let client = ReqwestUpdateHttpClient::new(hg_net::http::ProxyMode::Direct);
    let mut request = UpdateHttpRequest::get(&format!("http://{address}/check"));
    request.max_redirects = 0;
    request.timeout_ms = 5_000;
    let response = client.get(&request).unwrap();
    assert_eq!(response.status, 302);
    assert_eq!(
        response.header("location"),
        Some("https://example.invalid/x")
    );
    let root = std::env::temp_dir().join(format!(
        "hg-update-download-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let destination = root.join("update.bin");
    let mut download_request = UpdateHttpRequest::get(&format!("http://{address}/download"));
    download_request.timeout_ms = 5_000;
    let progress_events = Mutex::new(Vec::new());
    let progress = |progress: UpdateDownloadProgress| {
        progress_events.lock().unwrap().push(progress);
    };
    let cancel = || false;
    let received = client
        .download(&download_request, &destination, &progress, &cancel)
        .unwrap();
    assert_eq!(received, 21);
    assert_eq!(
        std::fs::read(&destination).unwrap(),
        b"binary-update-payload"
    );
    let events = progress_events.lock().unwrap();
    assert_eq!(events.last().unwrap().received, 21);
    assert_eq!(events.last().unwrap().total, Some(21));
    handle.join().unwrap();
    let _ = std::fs::remove_dir_all(root);
}
