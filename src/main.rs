#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod catalogue;
mod game;
mod installer;
mod models;
mod storage;
mod theme;
mod ui;

use std::fs;
use std::panic;

use chrono::Utc;
use tracing_subscriber::EnvFilter;

use crate::models::WindowChromeMode;

fn install_panic_logger() {
    let default_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let dir = storage::data_dir();
        let _ = fs::create_dir_all(&dir);
        let log_path = dir.join("last_panic.txt");
        let report = format!(
            "[{}] {}\n",
            Utc::now().to_rfc3339(),
            info
        );
        let _ = fs::write(log_path, report);
        default_hook(info);
    }));
}

fn main() -> eframe::Result<()> {
    install_panic_logger();

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if cfg!(debug_assertions) {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(false)
            .try_init();
    } else {
        // Avoid Windows GUI closed-stderr-pipe panics when launched without a console.
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(false)
            .with_writer(std::io::sink)
            .try_init();
    }

    let settings = storage::load_settings();
    let native_decorations = settings.window_chrome == WindowChromeMode::Native;

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("SM64CoopDX Mod Manager")
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([980.0, 640.0])
        .with_decorations(native_decorations)
        .with_transparent(false)
        .with_resizable(true);

    if let Some(icon) = theme::load_window_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "SM64CoopDX Mod Manager",
        options,
        Box::new(|cc| Ok(Box::new(app::ModManagerApp::new(cc)))),
    )
}
