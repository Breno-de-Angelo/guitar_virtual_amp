// Release builds are GUI apps on Windows: no console window behind them.
// Debug builds keep the console for the log.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::error::Error;

use guitar_core::{frontend::gui::AudioApp, shared::settings::load_settings};

fn main() -> Result<(), Box<dyn Error>> {
    let settings = load_settings();

    // Window size/position persistence is handled by eframe's "persistence"
    // feature (see Cargo.toml), keyed off this app id -- no app code needed
    // beyond enabling the feature and leaving `persist_window` at its default.
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Guitar Virtual Amp")
            .with_inner_size([1180.0, 780.0])
            .with_min_inner_size([360.0, 480.0])
            // Matches the binary name, which is the name of the .desktop
            // file the Linux packages install (Wayland finds the icon by it).
            .with_app_id("guitar_desktop")
            .with_icon(app_icon()),
        ..Default::default()
    };
    eframe::run_native(
        "Guitar Virtual Amp",
        options,
        Box::new(|_cc| Ok(Box::new(AudioApp::new_live(settings)))),
    )?;
    Ok(())
}

/// The window and taskbar icon (`scripts/render_icons.py` draws it).
fn app_icon() -> std::sync::Arc<eframe::egui::IconData> {
    let png = include_bytes!("../../packaging/icons/256x256.png");
    std::sync::Arc::new(eframe::icon_data::from_png_bytes(png).expect("the bundled icon is a valid PNG"))
}
