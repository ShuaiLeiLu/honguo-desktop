use hg_server::http_server::{healthcheck, App, ServerOptions};
use hg_server::media::DefaultMedia;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use url::Url;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_signal(_: i32) {
    SHUTDOWN.store(true, Ordering::SeqCst);
}

fn run_healthcheck(arg: Option<String>) -> i32 {
    let raw = arg.unwrap_or_else(|| "http://127.0.0.1:3000/health".to_string());
    let Ok(url) = Url::parse(&raw) else {
        return 1;
    };
    let host = url.host_str().unwrap_or("127.0.0.1");
    let port = url
        .port()
        .unwrap_or(if url.scheme() == "https" { 443 } else { 3000 });
    let path = if url.path().is_empty() {
        "/health"
    } else {
        url.path()
    };
    if healthcheck(host, port, path) {
        0
    } else {
        1
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s.as_str()) == Some("--healthcheck") {
        std::process::exit(run_healthcheck(args.get(2).cloned()));
    }
    let token = std::env::var("HONGGUO_TOKEN").unwrap_or_default();
    let data_root = std::env::var("DATA_DIR").unwrap_or_else(|_| "/data".to_string());
    let download_root = std::env::var("DOWNLOAD_DIR").unwrap_or_else(|_| "/downloads".to_string());
    let host = std::env::var("HOST").unwrap_or_else(|_| "0.0.0.0".to_string());
    let port_raw = std::env::var("PORT").unwrap_or_else(|_| "3000".to_string());
    let port: u16 = match port_raw.trim().parse::<u32>() {
        Ok(value) if (1..=65535).contains(&value) => value as u16,
        _ => {
            eprintln!("端口无效");
            std::process::exit(1);
        }
    };
    let mut options = ServerOptions::new(
        token,
        data_root,
        download_root,
        Arc::new(DefaultMedia::new()),
    );
    options.version = env!("CARGO_PKG_VERSION").to_string();
    let bind = format!("{host}:{port}");
    let app = match App::start(options, &bind) {
        Ok(app) => app,
        Err(error) => {
            eprintln!(
                "{}",
                hg_server::safe_error(&error.message, error.code.as_deref())
            );
            std::process::exit(1);
        }
    };
    println!("Hongguo Web listening on port {port}");
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGTERM, on_signal as *const () as usize);
        libc::signal(libc::SIGINT, on_signal as *const () as usize);
    }
    while !SHUTDOWN.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let code = match app.close() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!(
                "{}",
                hg_server::safe_error(&error.message, error.code.as_deref())
            );
            1
        }
    };
    std::process::exit(code);
}
