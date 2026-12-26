pub mod model;
#[cfg(target_os = "android")]
mod app;
#[cfg(target_os = "android")]
mod device;
#[cfg(target_os = "android")]
#[allow(unused)]
mod framegen;

/// Điểm vào của ứng dụng Android (thay cho `fn main`).
#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(android: android_activity::AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default().with_max_level(log::LevelFilter::Info),
    );

    let options = eframe::NativeOptions {
        android_app: Some(android.clone()),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Rust Game Monitor",
        options,
        Box::new(move |cc| Ok(Box::new(app::MonitorApp::new(cc, android)))),
    );
    if let Err(e) = result {
        log::error!("Ứng dụng dừng do lỗi: {e}");
    }
}
