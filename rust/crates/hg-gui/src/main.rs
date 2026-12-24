//! Binary entry for the pure-Rust egui/eframe desktop application.

use hg_desktop::tray::{FileLockSingleInstance, SingleInstanceBackend};
use hg_gui::app::HgGuiApp;
use hg_gui::backend::{Backend, LiveBackend};
use hg_gui::media::FfmpegEngine;
use hg_gui::theme::install_fonts;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

fn build_backend() -> Box<dyn Backend> {
    Box::new(LiveBackend::new())
}

fn main() -> eframe::Result<()> {
    let allow_multi = std::env::var("HG_GUI_ALLOW_MULTI").ok().as_deref() == Some("1");
    let activate = Arc::new(AtomicBool::new(false));
    let single_instance = if allow_multi {
        None
    } else {
        let lock =
            FileLockSingleInstance::new(hg_gui::util::data_dir().join("single-instance.lock"));
        let signal = Arc::clone(&activate);
        let on_activate: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            signal.store(true, Ordering::SeqCst);
        });
        match lock.acquire(on_activate) {
            Ok(true) => Some(lock),
            Ok(false) => {
                let _ = lock.notify_existing();
                return Ok(());
            }
            Err(_) => None,
        }
    };
    let backend = build_backend();
    let mut app = HgGuiApp::new(backend, Box::new(FfmpegEngine::new()));
    if single_instance.is_some() {
        app.set_single_instance_signal(activate);
    }
    let app_title = app
        .app_info
        .get("appName")
        .and_then(|v| v.as_str())
        .unwrap_or("红果短剧")
        .to_string();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1480.0, 760.0])
            .with_min_inner_size([340.0, 440.0])
            .with_title(app_title.clone())
            .with_app_id("hongguo-drama-rust"),
        ..Default::default()
    };
    let result = eframe::run_native(
        &app_title,
        options,
        Box::new(move |cc| {
            install_fonts(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    );
    drop(single_instance);
    result
}
