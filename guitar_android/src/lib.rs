#![cfg(target_os = "android")]

use guitar_core::frontend::gui::AudioApp;

#[unsafe(no_mangle)]
fn android_main(app: android_activity::AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("GuitarVirtualAmp"),
    );

    log::info!("Aplicativo Android iniciado.");

    // `dirs::data_dir()` is `None` on Android; TONE3000 downloads and the
    // sign-in session go to the app's private internal storage instead.
    if let Some(path) = app.internal_data_path() {
        guitar_core::shared::paths::set_app_data_dir(path);
    }

    // Use the same background device startup and saved choices as desktop.
    // Settings live in the app's private storage (set above).
    let settings = guitar_core::shared::settings::load_settings();

    let mut options = eframe::NativeOptions::default();
    options.android_app = Some(app);
    if let Err(e) = eframe::run_native(
        "GuitarVirtualAmp",
        options,
        Box::new(|_cc| Ok(Box::new(AudioApp::new_live(settings)))),
    ) {
        log::error!("Erro ao executar eframe no Android: {:?}", e);
    }
}
