//! Renders the app's pages offscreen (egui_kittest + wgpu) to PNG files.
//!
//! Usage: `cargo run -- [OUT_DIR] [FILTER]` from this folder. OUT_DIR
//! defaults to `snapshots/`; FILTER renders only shots whose name contains
//! it. `GVA_SNAPSHOT_TAB=<file.gp5>` adds a Tabs page shot with that tab
//! open and the Loop and Practice toggles clicked. `GVA_SNAPSHOT_LANG=pt`
//! renders in Portuguese (default English). The `site` filter renders
//! the download page's screenshots instead (`site_shots`). Use
//! `OUT_DIR preset_board "Factory name"` for a single board at desktop
//! and phone sizes in both themes.
//! `midi` exercises MIDI learn on the Settings page in both languages, themes and all three sizes.
//! the download page's screenshots instead (`site_shots`). `onboarding` or
//! `onboarding_<substring>` opts into the setup wizard matrix instead.
//! `practice_inputs` renders played bass and drum studies and their settings, no tab file needed.
//!
//! The app runs without audio devices (`AudioSetup::without_audio`), and
//! `XDG_CONFIG_HOME`/`XDG_DATA_HOME` point at a scratch folder so it never
//! reads or writes your real settings and presets.

mod matrix;
mod practice_timing;
mod practice_focus;
mod file_tone;
mod tab_editor;
mod looper;
mod onboarding;
mod technique;
mod practice_inputs;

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
/// A small tablet or half-width desktop window, between the two above.
const MID: egui::Vec2 = egui::vec2(720.0, 820.0);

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

type HarnessAndInput = (egui_kittest::Harness<'static, AudioApp>, crossbeam::channel::Sender<i16>);

fn harness(settings: AppSettings, size: egui::Vec2, page: Option<Page>) -> HarnessAndInput {
    harness_with(settings, size, page, 1.0, false)
}

/// `ppp` pixels per point; `clean` hides the no-audio-device banner (the
/// website's shots, where it would read as an error in the app).
fn harness_with(
    mut settings: AppSettings,
    size: egui::Vec2,
    page: Option<Page>,
    ppp: f32,
    clean: bool,
) -> (egui_kittest::Harness<'static, AudioApp>, crossbeam::channel::Sender<i16>) {
    if settings.ui.language == LanguagePref::System {
        settings.ui.language = language();
    }
    // Every non-wizard capture is a returning user's session: no first-run setup.
    settings.onboarding_done = true;
    let (audio_tx, audio_rx) = crossbeam::channel::bounded(VISUALIZER_CHANNEL_SAMPLES);
    let tx = audio_tx.clone();
    let harness = egui_kittest::Harness::builder().with_size(size).with_pixels_per_point(ppp).build_eframe(move |_cc| {
        let mut app = AudioApp::new(audio_rx, AudioSetup::without_audio(audio_tx), settings);
        if clean {
            app.clear_device_error();
        }
        if let Some(page) = page {
            app.set_page(page);
        }
        app
    });
    (harness, tx)
}

/// Configure a fresh app before build_eframe draws its first frame.
fn offline_harness(
    mut settings: AppSettings,
    size: egui::Vec2,
    ppp: f32,
    configure: impl FnOnce(&mut AudioApp),
) -> HarnessAndInput {
    settings.ui.language = language();
    let (audio_tx, audio_rx) = crossbeam::channel::bounded(VISUALIZER_CHANNEL_SAMPLES);
    let tx = audio_tx.clone();
    let harness = egui_kittest::Harness::builder().with_size(size).with_pixels_per_point(ppp).build_eframe(move |_cc| {
        let mut app = AudioApp::new(audio_rx, AudioSetup::without_audio(audio_tx), settings);
        configure(&mut app);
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
    page_shot_with(shot, dir, AppSettings::default(), 1.0, false);
}

fn page_shot_with(shot: &Shot, dir: &Path, mut settings: AppSettings, ppp: f32, clean: bool) {
    settings.ui.theme = shot.theme;
    if !shot.preset.is_empty() {
        settings.last_preset = Some(PresetRef::Factory(shot.preset.into()));
    }
    let (mut harness, tx) = harness_with(settings, shot.size, Some(shot.page), ppp, clean);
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

/// Render populated, local-only Spotify views and exercise one real tab handoff.
fn spotify_extras_shots(dir: &Path, scratch: &Path) {
    let tabs = scratch.join("tabs");
    std::fs::create_dir_all(&tabs).expect("fixture tab folder");
    let tab = demo_tab_named(&tabs, "Copper Skies", "Harbor Lights");
    demo_tab_named(&tabs, "Paper Satellites", "Small Hours");
    for scene in ["liked", "search", "devices", "lookup", "permission", "ready", "queued", "order"] {
        for (theme, theme_name) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
            for (size, size_name) in [(WIDE, "wide"), (PHONE, "phone"), (MID, "720")] {
                let name = format!("spotify_extras_{scene}_{theme_name}_{size_name}");
                let mut settings = AppSettings::default();
                settings.ui.theme = theme;
                settings.tab_library_dir = Some(tabs.clone());
                // Don't open the Spotify page until its fixture is in place.
                let (mut harness, _tx) = harness_with(settings, size, None, 1.0, true);
                harness.state_mut().show_spotify_snapshot(scene);
                harness.run_steps(3);
                if scene == "ready" {
                    harness.get_by_label(tr("With local tabs", "Com tab local")).click();
                    // The local-only worker checks which fixture paths still exist.
                    for _ in 0..120 {
                        harness.step();
                        if harness.query_by_label(tr("With a tab: 2 of 4 loaded", "Com tab: 2 de 4 carregadas")).is_some() { break; }
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    assert!(harness.query_by_label("Second Window").is_none());
                    assert!(harness.query_by_label("West of the Bridge").is_none());
                    assert!(harness.query_by_label(tr("Find local tab", "Buscar tab local")).is_none());
                }

                let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                let title = match scene {
                    "order" => tr("Upcoming songs: 4 · repeats included", "Músicas a seguir: 4 · inclui repetições"),
                    "queued" => tr("Added to the Spotify queue: Second Window.", "Adicionada à fila do Spotify: Second Window."),
                    "ready" => tr("With a tab: 2 of 4 loaded", "Com tab: 2 de 4 carregadas"),
                    "liked" => tr("Load more", "Carregar mais"),
                    "search" => tr("Find tracks", "Ver músicas"),
                    "devices" => "Studio Monitor",
                    "lookup" => tr("Filter local filenames", "Filtrar nomes de arquivos locais"),
                    _ => tr("Connect to Spotify again", "Conectar de novo com o Spotify"),
                };
                assert!(
                    harness.query_all_by_label_contains(title).any(|node| viewport.contains(node.rect().center())),
                    "{name}: expected {title:?} in the viewport",
                );
                if scene == "order" {
                    assert!(viewport.contains_rect(harness.get_by_label("#1 · Second Window").rect()));
                    if size == WIDE {
                        let ys: Vec<_> = ["#1 · Second Window", "#2 · Copper Skies", "#3 · Second Window", "#4 · Paper Satellites"].iter().map(|t| harness.get_by_label(t).rect().top()).collect();
                        assert!(ys.windows(2).all(|w| w[0] < w[1]));
                    }
                }
                if matches!(scene, "liked" | "ready" | "queued") {
                    let label = if scene == "queued" { tr("Added", "Adicionada") } else { tr("+ Queue", "+ Fila") };
                    let button = harness.get_all_by_role_and_label(egui::accesskit::Role::Button, label).next().expect("a queue action or its receipt");
                    assert!(viewport.contains_rect(button.rect()), "{name}: queue button outside viewport");
                    if scene == "queued" {
                        assert!(harness.query_all_by_label("Copper Skies").count() > 0, "the receipt must not replace Now Playing");
                        assert!(harness.query_all_by_label("Second Window").count() > 0);
                    }
                }
                if scene == "ready" {
                    let opens: Vec<_> = harness.get_all_by_role_and_label(egui::accesskit::Role::Button, tr("Open tab", "Abrir tab")).map(|n| n.rect()).collect();
                    assert_eq!(opens.len(), 2, "{name}: both matched rows must have an Open action");
                    assert!(opens.iter().all(|r| viewport.contains_rect(*r)), "{name}: clipped tab action: {opens:?}");
                }
                if size == WIDE && matches!(scene, "liked" | "search" | "ready") {
                    let xs: Vec<_> = harness.get_all_by_role_and_label(egui::accesskit::Role::Button, tr("Play", "Tocar")).map(|n| n.rect().left()).collect();
                    assert!(xs.len() >= 2 && xs.iter().all(|x| (x - xs[0]).abs() <= 1.0), "{name}: misaligned Play controls: {xs:?}");
                }
                if size == PHONE && matches!(scene, "search" | "lookup") {
                    let input = if scene == "search" { tr("Find:", "Buscar:") } else { tr("Filter local filenames", "Filtrar nomes de arquivos locais") };
                    let rect = harness.get_by_label(input).rect();
                    assert!(rect.height() >= guitar_core::frontend::style::TOUCH_TARGET && viewport.contains_rect(rect), "{name}: input touch bounds {rect:?}");
                }
                save(&mut harness, dir, &name);
                if scene == "lookup" && size == WIDE && theme == ThemePref::Dark {
                    // Persist a manual link in scratch, then explicitly open the playing
                    // song's own valid GP5. The scene never opens the Tabs page by itself.
                    harness.get_by_role_and_label(egui::accesskit::Role::Button, "Harbor Lights - Copper Skies.gp5").click();
                    harness.run_steps(3);
                    assert_eq!(guitar_core::shared::settings::load_settings().spotify_tab_links.get("demo2"), Some(&tab));
                    harness.get_by_label(tr("Open local tab", "Abrir tab local")).click();
                    for _ in 0..100 {
                        harness.step();
                        if harness.query_by_label("◀ Tabs").is_some() { break; }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    assert!(harness.query_by_label("◀ Tabs").is_some(), "the original GP5 should be open");
                }
            }
        }
    }
}

/// The real Settings page, without opening an input or writing any fixture files.
mod midi_fixture {
    use super::*;
    use egui::accesskit::Role;
    use guitar_core::shared::midi::{MidiAction, MidiTrigger, ProgramAddress, SwitchMode, SyncDivision, knob::PedalKnob, wire::MidiEvent};

    fn cc(controller: u8) -> MidiTrigger { MidiTrigger::ControlChange { channel: 1, controller } }

    fn settings(lang: LanguagePref, theme: ThemePref) -> AppSettings {
        let mut settings = AppSettings::default();
        settings.ui.language = lang;
        settings.ui.theme = theme;
        settings.ui.setlist = ["Clean Jazz", "Rock Lead"].map(|p| PresetRef::Factory(p.into())).into();
        settings.last_preset = Some(settings.ui.setlist[0].clone());
        let p = &mut settings.ui.midi.base;
        p.bind(cc(80), MidiAction::TogglePedal(0));
        p.bindings[0].mode = SwitchMode::AnyValue;
        p.bind(cc(11), MidiAction::PedalKnob { slot: 1, knob: PedalKnob::AmpGain });
        p.map_program(ProgramAddress { channel: 1, msb: 1, lsb: 2, program: 7 }, 1);
        p.follow_clock = true;
        p.sync = SyncDivision::DottedEighth;
        settings
    }

    fn click(h: &mut egui_kittest::Harness<'_, AudioApp>, label: &str) {
        // Lower rows can be outside the viewport on a phone. Activate the real widget.
        h.get_by_label(label).click_accesskit();
        h.run_steps(2);
    }

    pub(super) fn render(dir: &Path, filter: &str) {
        for (lang, language) in [(LanguagePref::English, "en"), (LanguagePref::Portuguese, "pt")] {
            for (theme, shade) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
                for (size, layout) in [(WIDE, "wide"), (PHONE, "narrow"), (MID, "720")] {
                    let name = format!("midi_{language}_{shade}_{layout}");
                    let lost = format!("midi_cable_{language}_{shade}_{layout}");
                    if !name.contains(filter) && !lost.contains(filter) { continue; }
                    let (mut h, _tx) = harness(settings(lang, theme), size, Some(Page::Settings));
                    h.run_steps(3);
                    // One-click section buttons only appear while they fit: use the section search.
                    h.get_by_role_and_label(Role::Button, tr("Find section…", "Buscar seção…")).click();
                    h.run_steps(2);
                    h.get_all_by_role_and_label(Role::Button, tr("🎹 MIDI controller", "🎹 Controlador MIDI")).last().unwrap().click_accesskit(); // may sit below the popup's scroll
                    // The jump scrolls smoothly: give it the frames it needs.
                    let in_view = |h: &egui_kittest::Harness<'_, AudioApp>| h
                        .query_by_role_and_label(Role::ComboBox, tr("MIDI input", "Entrada MIDI"))
                        .is_some_and(|n| (0.0..size.y).contains(&n.rect().center().y));
                    for _ in 0..40 {
                        if in_view(&h) { break; }
                        h.step();
                    }
                    assert!(in_view(&h), "{name}: section index did not scroll to MIDI");

                    if lost.contains(filter) {
                        let mut decoder = guitar_core::shared::midi::wire::MidiDecoder::default();
                        h.state().inject_midi_packet(&mut decoder, 0, &[0xfa, 0xfe]);
                        h.run_steps(1);
                        std::thread::sleep(std::time::Duration::from_millis(330));
                        h.run_steps(2);
                        let warning = tr("MIDI heartbeat lost. Check the controller cable.", "Sinal MIDI interrompido. Verifique o cabo do controlador.");
                        assert!(h.query_all_by_label(warning).count() >= 1);
                        save(&mut h, dir, &lost);
                        if !name.contains(filter) { continue; }
                        h.state().inject_midi_packet(&mut decoder, 1, &[0xb1, 1, 0]);
                        h.run_steps(1);
                    }
                    let learn = tr("Learn control", "Aprender controle");
                    click(&mut h, learn);
                    click(&mut h, tr("Cancel learn", "Cancelar aprendizado"));
                    assert!(h.query_by_label(tr("Mapped controls (2)", "Controles mapeados (2)")).is_some());
                    click(&mut h, learn);
                    h.state().inject_midi(0, MidiEvent::Input(cc(11), 96));
                    h.run_steps(2);
                    let mapped = tr("Mapped controls (3)", "Controles mapeados (3)");
                    assert!(h.query_by_label(mapped).is_some());
                    // Read the real scratch settings file before idle debounce or app exit.
                    // A continuous external clock must not postpone learning indefinitely.
                    let saved = guitar_core::shared::settings::load_settings();
                    assert!(saved.ui.midi.profile().bindings.iter().any(|b| b.action == MidiAction::OutputVolume && b.trigger == cc(11)));
                    assert!(h.query_by_label(tr("Cancel learn", "Cancelar aprendizado")).is_none());
                    assert_eq!(h.query_all_by_label(tr("Shared trigger: 2 destinations", "Controle compartilhado: 2 destinos")).count(), 2);

                    if theme == ThemePref::Light {
                        click(&mut h, tr("Program map", "Programas"));
                        click(&mut h, tr("Learn program for slot", "Aprender programa para o item"));
                        let addr = ProgramAddress { channel: 1, msb: 2, lsb: 5, program: 12 };
                        h.state().inject_midi(100, MidiEvent::Input(cc(0), addr.msb));
                        h.state().inject_midi(200, MidiEvent::Input(cc(32), addr.lsb));
                        h.state().inject_midi(300, MidiEvent::Input(MidiTrigger::ProgramChange { channel: 1 }, addr.program));
                        h.run_steps(2);
                        assert!(h.query_by_label(&addr.label()).is_some(), "missing exact program row");
                        if size == PHONE { click(&mut h, tr("Clock & sync", "Clock e sinc.")); }
                    } else if size == WIDE {
                        click(&mut h, tr("Edit manually", "Editar manualmente"));
                        click(&mut h, tr("Logarithmic", "Logarítmica"));
                        click(&mut h, tr("Save mapping", "Salvar mapeamento"));
                        click(&mut h, tr("Edit manually", "Editar manualmente"));
                    } else {
                        h.get_by_label(mapped).scroll_to_me();
                        h.run_steps(2);
                    }
                    h.state().inject_midi(1_000, MidiEvent::Input(cc(11), 96));
                    for i in 0..=24 { h.state().inject_midi(2_000 + i * 20_833, MidiEvent::Clock); }
                    h.run_steps(3);
                    assert!(h.query_by_label("Clock: 120.0 BPM").is_some());
                    assert!(h.query_by_label(tr("Last control: CC 11 (ch 2) = 96", "Último controle: CC 11 (canal 2) = 96")).is_some());
                    save(&mut h, dir, &name);
                }
            }
        }
    }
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

/// Replay a terminal input callback while an app is already open, without
/// opening a device or reading user configuration. The real update loop polls it.
fn stream_loss_shots(dir: &Path) {
    for (theme, color) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
        for (size, layout) in [(WIDE, "desktop"), (PHONE, "phone")] {
            let (tx, rx) = crossbeam::channel::bounded(VISUALIZER_CHANNEL_SAMPLES);
            let (event, input) = crossbeam::channel::bounded(1);
            let (_output, output) = crossbeam::channel::bounded(1);
            let mut harness = egui_kittest::Harness::builder().with_size(size).build_eframe(move |_cc| {
                let mut settings = AppSettings::default();
                settings.ui.theme = theme;
                settings.ui.language = language();
                let mut app = AudioApp::new(rx, AudioSetup::without_audio_with_faults(tx, input, output), AppSettings { onboarding_done: true, ..settings }); // a returning user: no first-run setup
                app.clear_device_error();
                app.set_page(Page::Settings);
                app
            });
            harness.run_steps(3);
            event.send(cpal::Error::with_message(cpal::ErrorKind::DeviceNotAvailable, "USB interface")).unwrap();
            harness.run_steps(3);
            harness.get_by_label_contains(tr("Input device stopped:", "O dispositivo de entrada parou:"));
            harness.get_by_label(tr("Retry", "Tentar de novo"));
            save(&mut harness, dir, &format!("stream_loss_{color}_{layout}"));
        }
    }
}

/// The form's options in the same four layouts/themes as each main page.
fn form_shots(dir: &Path) {
    for (theme, color) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
        for (size, layout) in [(WIDE, "desktop"), (PHONE, "phone")] {
            let mut settings = AppSettings::default();
            settings.ui.theme = theme;
            let (mut harness, _tx) = harness(settings, size, Some(Page::Tabs));
            harness.run_steps(3);
            harness.state_mut().show_transcription_form("", "");
            harness.run_steps(3);
            harness.get_by_label_contains(tr("⚙ Options", "⚙ Opções")).click();
            harness.run_steps(4);
            save(&mut harness, dir, &format!("transcribe_form_{color}_{layout}"));
        }
    }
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
    for (name, size, page) in [
        ("tabs_library", WIDE, Page::Tabs), ("tabs_library_phone", PHONE, Page::Tabs), ("presets_library", WIDE, Page::Presets),
        ("tabs_unavailable_dark", WIDE, Page::Tabs), ("tabs_unavailable_light", WIDE, Page::Tabs),
        ("tabs_unavailable_dark_phone", PHONE, Page::Tabs), ("tabs_unavailable_light_phone", PHONE, Page::Tabs),
    ] {
        if !name.contains(filter) {
            continue;
        }
        let mut settings = settings.clone();
        if name.starts_with("tabs_unavailable") {
            settings.recent_tabs.clear();
            settings.tab_repository_dir = Some(scratch.join("empty repository"));
            settings.tab_library_dir = Some(scratch.join("unavailable library"));
            settings.ui.theme = if name.contains("light") { ThemePref::Light } else { ThemePref::Dark };
        }
        if page == Page::Presets {
            settings.last_preset = Some(PresetRef::User(estimated.clone()));
        }
        let (mut harness, _tx) = harness(settings, size, Some(page));
        // The lists are read on worker threads.
        for _ in 0..10 {
            harness.step();
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if name.starts_with("tabs_unavailable") {
            harness.get_by_label(tr("Rescan folder", "Reler pasta"));
            assert!(harness.query_by_label("0 tabs").is_none(), "a failed scan cannot report a count");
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

/// A short original tune (A minor, 8 bars of eighths) with a rhythm part,
/// written as a GP5 file, so the website shows a tab nobody else owns.
fn demo_tab(dir: &Path) -> PathBuf {
    demo_tab_named(dir, "Pilot Light", "Guitar Virtual Amp")
}

fn demo_tab_named(dir: &Path, title: &str, artist: &str) -> PathBuf {
    use guitar_core::shared::tab::model::{Bend, MasterBar, Score, ScoreTrack, TICKS_PER_QUARTER, TabBeat, TabNote, TrackBar};
    const GUITAR: [u8; 6] = [64, 59, 55, 50, 45, 40];
    let eighth = TICKS_PER_QUARTER / 2;
    // (string, fret) per eighth; fret < 0 is a rest. Suffixes as flags.
    let lead: [&str; 8] = [
        "3:5 3:7 2:5 2:8 1:5 2:8 2:5 3:7",
        "3:5 3:7 2:5 3:7 3:5 4:7 3:5h3:7 -",
        "2:5 2:8 1:5 1:8 1:5 2:8 2:5 2:8b",
        "2:5 3:7 3:5 4:7 4:5 4:7 3:5~ -",
        "4:7 4:7m 4:7m 3:5 4:7 4:7m 4:7m 3:7",
        "3:5 3:7 2:5 2:6 2:5 3:7 3:5 4:7",
        "1:5 1:8 1:5 2:8 2:5 2:8 1:5 1:8",
        "1:10b 1:8 1:5 2:8 2:5 3:7 3:5~ -",
    ];
    let chords: [&[(u8, i16)]; 8] = [
        &[(6, 5), (5, 7), (4, 7), (3, 5)],
        &[(6, 3), (5, 5), (4, 5), (3, 4)],
        &[(6, 8), (5, 10), (4, 10), (3, 9)],
        &[(5, 3), (4, 5), (3, 5), (2, 5)],
        &[(6, 5), (5, 7), (4, 7), (3, 5)],
        &[(5, 0), (4, 2), (3, 2), (2, 1)],
        &[(6, 1), (5, 3), (4, 3), (3, 2)],
        &[(6, 0), (5, 2), (4, 2), (3, 1)],
    ];
    let note = |token: &str| -> Option<TabNote> {
        if token == "-" {
            return None;
        }
        let (string, rest) = token.split_once(':').expect("string:fret");
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let flags = &rest[digits.len()..];
        Some(TabNote {
            string: string.parse().expect("string"),
            fret: digits.parse().expect("fret"),
            velocity: 100,
            palm_mute: flags.contains('m'),
            vibrato: flags.contains('~'),
            hammer: flags.contains('h'),
            bend: flags.contains('b').then(|| Bend { points: vec![(0, 0), (6, 4), (12, 4)] }),
            ..TabNote::default()
        })
    };
    let lead_bars = lead
        .iter()
        .map(|bar| {
            // "3:5h3:7" is a hammer-on: two notes in one eighth, as sixteenths.
            let mut beats = Vec::new();
            let mut start = 0;
            for token in bar.split_whitespace() {
                let parts: Vec<&str> = token.split_inclusive('h').collect();
                let len = eighth / parts.len() as i64;
                for part in parts {
                    beats.push(TabBeat {
                        start,
                        duration: len,
                        value: if len == eighth { 8 } else { 16 },
                        notes: note(part).into_iter().collect(),
                        ..TabBeat::default()
                    });
                    start += len;
                }
            }
            TrackBar { voices: vec![beats] }
        })
        .collect();
    let rhythm_bars = chords
        .iter()
        .map(|shape| TrackBar {
            voices: vec![
                (0..2)
                    .map(|i| TabBeat {
                        start: i * TICKS_PER_QUARTER * 2,
                        duration: TICKS_PER_QUARTER * 2,
                        value: 2,
                        let_ring: true,
                        notes: shape.iter().map(|&(string, fret)| TabNote { string, fret, velocity: 85, ..TabNote::default() }).collect(),
                        ..TabBeat::default()
                    })
                    .collect(),
            ],
        })
        .collect();
    let track = |name: &str, program, bars| ScoreTrack { name: name.into(), tuning: GUITAR.to_vec(), program, volume: 100, bars, ..ScoreTrack::default() };
    let score = Score {
        title: title.into(),
        artist: artist.into(),
        initial_tempo: 96.0,
        bars: (0..8)
            .map(|i| MasterBar { numerator: 4, denominator: 4, tempo_changes: if i == 0 { vec![(0, 96.0)] } else { Vec::new() }, ..MasterBar::default() })
            .collect(),
        tracks: vec![track("Lead guitar", 29, lead_bars), track("Rhythm guitar", 27, rhythm_bars)],
        ..Score::default()
    };
    let path = dir.join(format!("{artist} - {title}.gp5"));
    std::fs::write(&path, guitar_core::shared::tab::export::score_to_gp5(&score).expect("gp5")).expect("write tab");
    path
}

/// A loadable, original GP5 with sixteen notes per bar. Unlike a page-only
/// shot this exercises the narrow score layout, cursor and mixer together.
fn dense_tab_shots(dir: &Path, scratch: &Path) {
    use guitar_core::shared::tab::{export::score_to_gp5, model::*};
    let step = TICKS_PER_QUARTER / 4;
    let bars: Vec<_> = (0..3).map(|bar| TrackBar {
        voices: vec![(0..16).map(|i| TabBeat {
            start: i * step, duration: step, value: 16,
            notes: vec![TabNote { string: 2, fret: ((i + bar) % 8) as i16, velocity: 100, ..Default::default() }],
            ..Default::default()
        }).collect()],
    }).collect();
    let score = Score {
        title: "Sixteenths".into(), initial_tempo: 96.0,
        bars: vec![MasterBar { numerator: 4, denominator: 4, ..Default::default() }; bars.len()],
        tracks: vec![ScoreTrack { name: "Guitar".into(), tuning: vec![64, 59, 55, 50, 45, 40], program: 25, volume: 100, bars, ..Default::default() }],
        ..Default::default()
    };
    let path = scratch.join("sixteenths.gp5");
    std::fs::write(&path, score_to_gp5(&score).expect("encode fixture")).expect("write fixture");
    for (theme, color) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
        for (size, layout) in [(WIDE, "desktop"), (PHONE, "phone")] {
            let mut settings = AppSettings { last_tab: Some(path.clone()), ..Default::default() };
            settings.ui.theme = theme;
            settings.ui.staff_view = StaffView::Both;
            let (mut harness, _tx) = harness(settings, size, Some(Page::Tabs));
            for _ in 0..100 {
                harness.step();
                if harness.query_by_label("🔁 Loop").is_some() { break }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            harness.get_by_label(tr("🔉 Tracks", "🔉 Faixas")).click(); // more room for the staves
            harness.run_steps(5);
            save(&mut harness, dir, &format!("tabs_dense_{color}_{layout}"));
        }
    }
}

/// The download page's screenshots (`site/assets/img/screens/`): 2x pixels,
/// no device banner, dark and light. `make_site_images.py` turns them into
/// WebP.
fn site_shots(dir: &Path, scratch: &Path) {
    const PPP: f32 = 2.0;
    // Pages cut to their content, so the page doesn't show empty space.
    let board = egui::vec2(1280.0, 560.0);
    let tuner = egui::vec2(1280.0, 720.0);
    let shots = [
        Shot { name: "pedals", size: board, page: Page::Pedalboard, theme: ThemePref::Dark, preset: "Metal High Gain", tone_hz: None },
        Shot { name: "pedals_light", size: board, page: Page::Pedalboard, theme: ThemePref::Light, preset: "Metal High Gain", tone_hz: None },
        Shot { name: "tuner", size: tuner, page: Page::Tuner, theme: ThemePref::Dark, preset: "", tone_hz: Some(110.4) },
        Shot { name: "tuner_light", size: tuner, page: Page::Tuner, theme: ThemePref::Light, preset: "", tone_hz: Some(110.4) },
        Shot { name: "phone", size: PHONE, page: Page::Pedalboard, theme: ThemePref::Dark, preset: "Blues Crunch", tone_hz: None },
        Shot { name: "phone_light", size: PHONE, page: Page::Pedalboard, theme: ThemePref::Light, preset: "Blues Crunch", tone_hz: None },
    ];
    for shot in &shots {
        page_shot_with(shot, dir, AppSettings::default(), PPP, true);
    }
    let mut library = AppSettings::default();
    seed_library(scratch, &mut library);
    for (theme, suffix) in [(ThemePref::Dark, ""), (ThemePref::Light, "_light")] {
        let mut settings = library.clone();
        settings.ui.theme = theme;
        let (mut harness, _tx) = harness_with(settings, WIDE, Some(Page::Presets), PPP, true);
        for _ in 0..10 {
            harness.step();
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        save(&mut harness, dir, &format!("presets{suffix}"));
    }
    let tab = demo_tab(scratch);
    // Without a SoundFont the Tabs page leads with a card asking for one.
    let soundfont = std::env::var_os("GVA_SNAPSHOT_SOUNDFONT")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/gva_promo/GeneralUser-GS.sf2")))
        .filter(|p| p.is_file());
    if soundfont.is_none() {
        eprintln!("no SoundFont (GVA_SNAPSHOT_SOUNDFONT): the tabs shots show the SoundFont card");
    }
    for (theme, suffix) in [(ThemePref::Dark, ""), (ThemePref::Light, "_light")] {
        let mut settings = AppSettings::default();
        settings.ui.theme = theme;
        settings.last_tab = Some(tab.clone());
        settings.soundfont_path = soundfont.clone();
        settings.ui.staff_view = StaffView::Both;
        let (mut harness, _tx) = harness_with(settings, WIDE, Some(Page::Tabs), PPP, true);
        // The tab and the SoundFont load on worker threads.
        for _ in 0..60 {
            harness.step();
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        save(&mut harness, dir, &format!("tabs{suffix}"));
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().unwrap_or_else(|| "snapshots".into()));
    let filter = args.next().unwrap_or_default();
    // A named factory board, at both form factors and in both themes. This
    // lets new pedal cards be checked without changing the site screenshots.
    let board = if filter == "preset_board" {
        let Some(name) = args.next() else {
            eprintln!("usage: ui_snapshots OUT_DIR preset_board \"Factory preset name\"");
            std::process::exit(2);
        };
        let Some(preset) = guitar_core::backend::offline::factory_preset(&name) else {
            eprintln!("Unknown factory preset: {name}");
            std::process::exit(2);
        };
        Some(preset.name)
    } else { None };
    std::fs::create_dir_all(&dir).expect("create output dir");
    let scratch_dir = tempfile::Builder::new().prefix("gva_ui_snapshots_").tempdir().expect("create fresh scratch folder");
    let scratch = scratch_dir.path().to_owned();
    // SAFETY: single-threaded here, before the app (and any thread) starts.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", scratch.join("config"));
        std::env::set_var("XDG_DATA_HOME", scratch.join("data"));
    }

    if filter == "practice_inputs" {
        practice_inputs::shots(&dir, &scratch);
        let _ = std::fs::remove_dir_all(&scratch);
        return;
    }
    if matches!(filter.as_str(), "technique" | "technique_dry" | "technique_vibrato" | "technique_release") {
        technique::shots(&dir, &scratch, &filter);
        let _ = std::fs::remove_dir_all(&scratch);
        return;
    }
    if let Some(needle) = onboarding::selection(&filter) {
        if let Err(e) = onboarding::render(&dir, needle) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if filter == "looper" {
        looper::shots(&dir, &scratch);
        let _ = std::fs::remove_dir_all(&scratch);
        return;
    }
    if let Some(name) = board {
        for (size, layout) in [(WIDE, "wide"), (PHONE, "phone")] {
            for (theme, palette) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
                let mut settings = AppSettings::default();
                settings.ui.theme = theme;
                settings.last_preset = Some(PresetRef::Factory(name.clone()));
                let (mut harness, _tx) = harness_with(settings, size, Some(Page::Pedalboard), 1.0, true);
                harness.run_steps(6);
                save(&mut harness, &dir, &format!("{layout}_{palette}"));
            }
        }
        let _ = std::fs::remove_dir_all(&scratch);
        return;
    }
    if filter == "spotify_extras" {
        spotify_extras_shots(&dir, &scratch);
        let _ = std::fs::remove_dir_all(&scratch);
        return;
    }
    if filter == "stream_loss" {
        stream_loss_shots(&dir);
        return;
    }
    if filter == "tabs_dense" {
        dense_tab_shots(&dir, &scratch);
        return;
    }
    if filter == "uiux_matrix" {
        // The everyday QA set: identical page states across both themes,
        // at phone, 720 pt and desktop widths. Language still comes from GVA_SNAPSHOT_LANG.
        for page in Page::ALL {
            for (theme, color) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
                for (size, layout) in [(WIDE, "desktop"), (PHONE, "phone"), (MID, "720")] {
                    let mut settings = AppSettings::default();
                    settings.ui.theme = theme;
                    if page == Page::Pedalboard {
                        settings.last_preset = Some(PresetRef::Factory("Blues Crunch".into()));
                    }
                    let (mut harness, _tx) = harness(settings, size, Some(page));
                    harness.run_steps(6);
                    save(&mut harness, &dir, &format!("{}_{}_{}", page.key().to_lowercase(), color, layout));
                }
            }
        }
        return;
    }
    if filter == "file_tone" {
        file_tone::shots(&dir, &scratch);
        let _ = std::fs::remove_dir_all(&scratch);
        return;
    }
    if matches!(filter.as_str(), "matrix" | "batch-error" | "site") {
        if filter == "batch-error" {
            matrix::batch_error(&dir, &scratch);
        } else if filter == "matrix" {
            matrix::render(&dir, &scratch);
        } else {
            site_shots(&dir, &scratch);
        }
        let _ = std::fs::remove_dir_all(&scratch);
        return;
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
    midi_fixture::render(&dir, &filter);
    if "add_menu knob_drag shortcuts".contains(&filter) || filter.is_empty() {
        interaction_shots(&dir);
    }
    if filter == "transcribe_form" || filter.is_empty() {
        form_shots(&dir);
    }
    if "transcribe_calibration_open_recording".contains(&filter) || filter.is_empty() {
        calibration_shots(&dir);
    }
    if "tabs_library_phone tabs_search presets_library".contains(&filter) || filter.starts_with("tabs_unavailable") || filter.is_empty() {
        library_shots(&dir, &scratch, &filter);
    }
    practice_timing::shots(&dir, &scratch, &filter);
    practice_focus::shots(&dir, &scratch, &filter);
    tab_editor::shots(&dir, &scratch, &filter);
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
    // `scratch_dir` owns only this run's files and also cleans up on unwind.
}
