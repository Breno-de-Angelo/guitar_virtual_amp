//! Renders the app's pages offscreen (egui_kittest + wgpu) to PNG files.
//!
//! Usage: `cargo run -- [OUT_DIR] [FILTER]` from this folder. OUT_DIR
//! defaults to `snapshots/`; FILTER renders only shots whose name contains
//! it. `GVA_SNAPSHOT_TAB=<file.gp5>` adds a Tabs page shot with that tab
//! open and the Loop and Practice toggles clicked. `GVA_SNAPSHOT_LANG=pt`
//! renders in Portuguese (default English).
//!
//! The app runs without audio devices (`AudioSetup::without_audio`), and
//! `XDG_CONFIG_HOME`/`XDG_DATA_HOME` point at a scratch folder so it never
//! reads or writes your real settings and presets.

use std::path::{Path, PathBuf};

use eframe::egui;
use egui_kittest::kittest::Queryable;
use guitar_core::backend::capture::AudioSetup;
use guitar_core::frontend::gui::{AudioApp, Page, VISUALIZER_CHANNEL_SAMPLES};
use guitar_core::shared::i18n::{LanguagePref, tr};
use guitar_core::shared::settings::{AppSettings, PresetRef, StaffView, ThemePref};

const WIDE: egui::Vec2 = egui::vec2(1280.0, 820.0);
/// A typical phone, in dp.
const PHONE: egui::Vec2 = egui::vec2(390.0, 844.0);

struct Shot {
    name: &'static str,
    size: egui::Vec2,
    page: Page,
    theme: ThemePref,
    /// Factory preset to load, or "".
    preset: &'static str,
    /// A test tone fed to the tuner/analyzer, Hz.
    tone_hz: Option<f64>,
}

/// The UI language of every shot, from `GVA_SNAPSHOT_LANG` (`pt` or `en`).
fn language() -> LanguagePref {
    match std::env::var("GVA_SNAPSHOT_LANG").as_deref() {
        Ok("pt") => LanguagePref::Portuguese,
        _ => LanguagePref::English,
    }
}

fn harness(mut settings: AppSettings, size: egui::Vec2, page: Option<Page>) -> (egui_kittest::Harness<'static, AudioApp>, crossbeam::channel::Sender<i16>) {
    settings.ui.language = language();
    let (audio_tx, audio_rx) = crossbeam::channel::bounded(VISUALIZER_CHANNEL_SAMPLES);
    let tx = audio_tx.clone();
    let harness = egui_kittest::Harness::builder().with_size(size).build_eframe(move |_cc| {
        let mut app = AudioApp::new(audio_rx, AudioSetup::without_audio(audio_tx), settings);
        if let Some(page) = page {
            app.set_page(page);
        }
        app
    });
    (harness, tx)
}

fn save(harness: &mut egui_kittest::Harness<'_, AudioApp>, dir: &Path, name: &str) {
    let path = dir.join(format!("{name}.png"));
    harness.render().expect("render").save(&path).expect("write png");
    println!("{}", path.display());
}

fn page_shot(shot: &Shot, dir: &Path) {
    let mut settings = AppSettings::default();
    settings.ui.theme = shot.theme;
    if !shot.preset.is_empty() {
        settings.last_preset = Some(PresetRef::Factory(shot.preset.into()));
    }
    let (mut harness, tx) = harness(settings, shot.size, Some(shot.page));
    for _ in 0..6 {
        if let Some(f) = shot.tone_hz {
            for i in 0..4096 {
                let t = i as f64 / 48_000.0;
                let v = 0.4 * (std::f64::consts::TAU * f * t).sin() + 0.15 * (std::f64::consts::TAU * 2.0 * f * t).sin();
                let _ = tx.try_send((v * 32767.0) as i16);
            }
        }
        harness.step();
    }
    save(&mut harness, dir, shot.name);
}

/// Opens the add-pedal menu, adds a Phaser, drags its Rate knob and opens
/// the shortcuts window.
fn interaction_shots(dir: &Path) {
    let mut settings = AppSettings::default();
    settings.last_preset = Some(PresetRef::Factory("Clean Jazz".into()));
    let (mut harness, _tx) = harness(settings, WIDE, Some(Page::Pedalboard));
    harness.run_steps(3);
    harness.get_by_label(tr("➕ Add pedal", "➕ Adicionar pedal")).click();
    harness.run_steps(3);
    save(&mut harness, dir, "add_menu");
    harness.get_by_label("Phaser").click();
    harness.run_steps(3);
    let center = harness.get_all_by_label("Rate").next().expect("a Rate knob").rect().center() - egui::vec2(0.0, 10.0);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    harness.input_mut().events.push(egui::Event::PointerMoved(center));
    harness.run_steps(1);
    harness.input_mut().events.push(button(center, true));
    harness.run_steps(1);
    for i in 1..=10 {
        harness.input_mut().events.push(egui::Event::PointerMoved(center - egui::vec2(0.0, 6.0 * i as f32)));
        harness.run_steps(1);
    }
    save(&mut harness, dir, "knob_drag");
    harness.input_mut().events.push(button(center - egui::vec2(0.0, 60.0), false));
    harness.key_press(egui::Key::F1);
    harness.run_steps(3);
    save(&mut harness, dir, "shortcuts");
}

fn tab_shot(dir: &Path, tab: PathBuf, name: &str, size: egui::Vec2, view: StaffView) {
    let mut settings = AppSettings::default();
    settings.last_tab = Some(tab);
    settings.ui.staff_view = view;
    let (mut harness, _tx) = harness(settings, size, Some(Page::Tabs));
    // The tab loads on a worker thread.
    for _ in 0..30 {
        harness.step();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    harness.get_by_label("🔁 Loop").click();
    harness.step();
    harness.get_by_label(tr("🎯 Practice", "🎯 Prática")).click();
    harness.run_steps(4);
    save(&mut harness, dir, name);
}

/// The Transcribe form's "My guitar" row: closed, opened, then recording
/// (no audio here, so it warns that there is no signal).
fn calibration_shots(dir: &Path) {
    let mut settings = AppSettings::default();
    settings.transcription_tone = true;
    let (mut harness, _tx) = harness(settings, WIDE, Some(Page::Tabs));
    harness.run_steps(3);
    harness.state_mut().show_transcription_form("", "");
    harness.run_steps(3);
    harness.get_by_label_contains(tr("⚙ Options", "⚙ Opções")).click();
    harness.run_steps(3);
    save(&mut harness, dir, "transcribe_calibration");
    harness.get_by_label(tr("Calibrate...", "Calibrar...")).click();
    harness.run_steps(3);
    save(&mut harness, dir, "transcribe_calibration_open");
    harness.get_by_label(tr("⏺ Record", "⏺ Gravar")).click();
    for _ in 0..50 {
        harness.step();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    save(&mut harness, dir, "transcribe_calibration_recording");
}

/// Searches YouTube for `query` from the Tabs page's search bar (needs the
/// network and `GVA_YTDLP` or yt-dlp on PATH), then plays the first result's
/// preview.
fn youtube_shot(dir: &Path, query: &str) {
    let (mut harness, _tx) = harness(AppSettings::default(), WIDE, Some(Page::Tabs));
    harness.run_steps(3);
    harness.get_all_by_role(egui::accesskit::Role::TextInput).next().expect("the search field").type_text(query);
    harness.key_press(egui::Key::Enter);
    let wait = |harness: &mut egui_kittest::Harness<'_, AudioApp>, until: &dyn Fn(&egui_kittest::Harness<'_, AudioApp>) -> bool| {
        for _ in 0..300 {
            harness.step();
            if until(harness) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // Thumbnails.
        for _ in 0..20 {
            harness.step();
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    };
    wait(&mut harness, &|h| h.query_by_label(tr("More results", "Mais resultados")).is_some());
    save(&mut harness, dir, "transcribe_youtube");
    // The lowest ▶ on the page is a result row's (the top bar has one too):
    // take the first row's, the highest of those below the search field.
    let field_y = harness.get_all_by_role(egui::accesskit::Role::TextInput).next().unwrap().rect().bottom();
    let play = harness
        .get_all_by_label("▶")
        .filter(|n| n.rect().top() > field_y)
        .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .expect("a result's play button");
    play.click();
    wait(&mut harness, &|h| h.query_by_label("⏸").is_some());
    save(&mut harness, dir, "transcribe_youtube_preview");
}

/// Fills the scratch data folder with presets of each kind, a tab folder
/// and a transcribed tab, and points `settings` at them, for the shots of
/// the Presets and Tabs pages with something to list.
fn seed_library(scratch: &Path, settings: &mut AppSettings) {
    use guitar_core::shared::preset::{Preset, sanitize_file_stem, save_to_file, user_preset_dir};
    use guitar_core::shared::tab::repository::{TabMetadata, default_repository_dir, save_metadata};
    use guitar_core::shared::tab::tone::{ESTIMATED_TAG, TRACK_TAG_PREFIX};
    let presets = user_preset_dir().expect("preset folder");
    let factory = |name: &str| {
        guitar_core::shared::factory_presets::factory_presets().into_iter().find(|p| p.name == name).expect("factory preset").pedals
    };
    let own = |name: &str, base: &str, artist: Option<&str>| Preset {
        name: name.into(),
        author: None,
        pedals: factory(base),
        tags: Vec::new(),
        song: None,
        artist: artist.map(Into::into),
    };
    let mut files = vec![
        ("my_crunch".to_string(), own("My Crunch", "Blues Crunch", None)),
        ("floyd_lead".to_string(), own("Gilmour Lead", "Rock Lead", Some("Pink Floyd"))),
    ];
    for (artist, song, tracks) in
        [("Pink Floyd", "Comfortably Numb", ["Guitarra base (IA)", "Guitarra solo (IA)"]), ("Metallica", "One", ["Guitarra base (IA)", "Guitarra solo (IA)"])]
    {
        for track in tracks {
            for (label, base) in [("timbre estimado", "Classic Rock Rhythm"), ("Rock Lead + EQ", "Rock Lead")] {
                let stem = sanitize_file_stem(&format!("{song}_{track}_{label}"));
                files.push((
                    stem,
                    Preset {
                        name: format!("{song} - {track} ({label})"),
                        author: Some("estimativa automática".into()),
                        pedals: factory(base),
                        tags: vec![ESTIMATED_TAG.into(), format!("{TRACK_TAG_PREFIX}{track}")],
                        song: Some(song.into()),
                        artist: Some(artist.into()),
                    },
                ));
            }
        }
    }
    for (stem, preset) in &files {
        save_to_file(preset, &presets.join(format!("{stem}.json"))).expect("write preset");
    }
    let library = scratch.join("tabs");
    std::fs::create_dir_all(library.join("Rock nacional")).expect("tab folder");
    let mut library_files = Vec::new();
    for name in ["Pink Floyd - Comfortably Numb.gp5", "Metallica - Master of Puppets.gp", "Rock nacional/Legião Urbana - Tempo Perdido.gp5", "Pink Floyd - Wish You Were Here.gp"] {
        let path = library.join(name);
        std::fs::write(&path, b"x").expect("write tab");
        library_files.push(path);
    }
    let repo = default_repository_dir().expect("repository folder");
    std::fs::create_dir_all(&repo).expect("repository folder");
    let transcribed = repo.join("metallica_one_1a2b3c.gp5");
    std::fs::write(&transcribed, b"x").expect("write tab");
    let meta = TabMetadata { title: "One".into(), artist: "Metallica".into(), origin: "transcription".into(), ..Default::default() };
    save_metadata(&transcribed, &meta).expect("write sidecar");
    settings.tab_library_dir = Some(library);
    settings.recent_tabs = vec![transcribed, library_files[0].clone(), library_files[2].clone()];
}

/// The Tabs and Presets pages with a library to list: the start page, a
/// search typed in it, and the presets of every kind.
fn library_shots(dir: &Path, scratch: &Path, filter: &str) {
    let mut settings = AppSettings::default();
    seed_library(scratch, &mut settings);
    let estimated = guitar_core::shared::preset::user_preset_dir()
        .expect("preset folder")
        .join(format!("{}.json", guitar_core::shared::preset::sanitize_file_stem("Comfortably Numb_Guitarra solo (IA)_timbre estimado")));
    for (name, size, page) in [("tabs_library", WIDE, Page::Tabs), ("tabs_library_phone", PHONE, Page::Tabs), ("presets_library", WIDE, Page::Presets)] {
        if !name.contains(filter) {
            continue;
        }
        let mut settings = settings.clone();
        if page == Page::Presets {
            settings.last_preset = Some(PresetRef::User(estimated.clone()));
        }
        let (mut harness, _tx) = harness(settings, size, Some(page));
        // The lists are read on worker threads.
        for _ in 0..10 {
            harness.step();
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        save(&mut harness, dir, name);
    }
    if "tabs_search".contains(filter) {
        let (mut harness, _tx) = harness(settings, WIDE, Some(Page::Tabs));
        harness.run_steps(3);
        harness.get_all_by_role(egui::accesskit::Role::TextInput).next().expect("the search field").click();
        harness.run_steps(2);
        harness.get_all_by_role(egui::accesskit::Role::TextInput).next().expect("the search field").type_text("pink floyd");
        for _ in 0..10 {
            harness.step();
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        save(&mut harness, dir, "tabs_search");
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().unwrap_or_else(|| "snapshots".into()));
    let filter = args.next().unwrap_or_default();
    std::fs::create_dir_all(&dir).expect("create output dir");
    let scratch = std::env::temp_dir().join(format!("gva_ui_snapshots_{}", std::process::id()));
    // SAFETY: single-threaded here, before the app (and any thread) starts.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", scratch.join("config"));
        std::env::set_var("XDG_DATA_HOME", scratch.join("data"));
    }

    let shots = [
        Shot { name: "pedals_dark", size: WIDE, page: Page::Pedalboard, theme: ThemePref::Dark, preset: "Metal High Gain", tone_hz: None },
        Shot { name: "pedals_light", size: WIDE, page: Page::Pedalboard, theme: ThemePref::Light, preset: "Ambient Ping-Pong", tone_hz: None },
        Shot { name: "pedals_empty", size: WIDE, page: Page::Pedalboard, theme: ThemePref::Dark, preset: "", tone_hz: None },
        Shot { name: "pedals_phone", size: PHONE, page: Page::Pedalboard, theme: ThemePref::Dark, preset: "Blues Crunch", tone_hz: None },
        Shot { name: "presets", size: WIDE, page: Page::Presets, theme: ThemePref::Dark, preset: "Rock Lead", tone_hz: None },
        Shot { name: "tuner", size: WIDE, page: Page::Tuner, theme: ThemePref::Dark, preset: "", tone_hz: Some(111.0) },
        Shot { name: "tuner_phone", size: PHONE, page: Page::Tuner, theme: ThemePref::Dark, preset: "", tone_hz: Some(146.0) },
        Shot { name: "tabs", size: WIDE, page: Page::Tabs, theme: ThemePref::Dark, preset: "", tone_hz: None },
        Shot { name: "analyzer", size: WIDE, page: Page::Analyzer, theme: ThemePref::Dark, preset: "", tone_hz: Some(220.0) },
        Shot { name: "settings", size: WIDE, page: Page::Settings, theme: ThemePref::Dark, preset: "", tone_hz: None },
        Shot { name: "spotify", size: WIDE, page: Page::Spotify, theme: ThemePref::Dark, preset: "", tone_hz: None },
        Shot { name: "presets_phone", size: PHONE, page: Page::Presets, theme: ThemePref::Dark, preset: "Rock Lead", tone_hz: None },
        Shot { name: "tabs_phone", size: PHONE, page: Page::Tabs, theme: ThemePref::Dark, preset: "", tone_hz: None },
        Shot { name: "settings_phone", size: PHONE, page: Page::Settings, theme: ThemePref::Dark, preset: "", tone_hz: None },
        Shot { name: "analyzer_phone", size: PHONE, page: Page::Analyzer, theme: ThemePref::Dark, preset: "", tone_hz: Some(220.0) },
    ];
    for shot in shots.iter().filter(|s| s.name.contains(&filter)) {
        page_shot(shot, &dir);
    }
    if "add_menu knob_drag shortcuts".contains(&filter) || filter.is_empty() {
        interaction_shots(&dir);
    }
    if "transcribe_calibration_open_recording".contains(&filter) || filter.is_empty() {
        calibration_shots(&dir);
    }
    if "tabs_library_phone tabs_search presets_library".contains(&filter) || filter.is_empty() {
        library_shots(&dir, &scratch, &filter);
    }
    if let Ok(tab) = std::env::var("GVA_SNAPSHOT_TAB") {
        for (name, size, view) in [
            ("tabs_loaded", WIDE, StaffView::Tab),
            ("tabs_loaded_phone", PHONE, StaffView::Tab),
            ("tabs_loaded_notation", WIDE, StaffView::Notation),
            ("tabs_loaded_both", WIDE, StaffView::Both),
            ("tabs_loaded_both_phone", PHONE, StaffView::Both),
        ] {
            if name.contains(&filter) {
                tab_shot(&dir, PathBuf::from(&tab), name, size, view);
            }
        }
    }
    if let Ok(query) = std::env::var("GVA_SNAPSHOT_YOUTUBE")
        && "transcribe_youtube_preview".contains(&filter)
    {
        youtube_shot(&dir, &query);
    }
    let _ = std::fs::remove_dir_all(&scratch);
}
