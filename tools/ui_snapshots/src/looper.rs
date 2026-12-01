//! `looper` shot set. Drive the real renderer and shortcuts without devices;
//! every PCM frame used here is synthesized in this process.
use super::*;
use guitar_core::backend::capture::OfflineOutput;
use guitar_core::backend::controls::RecordSource;
use guitar_core::backend::recorder::{self, Recorder, list_recordings, rename_take};
use guitar_core::shared::pedals::{LooperParams, PedalDescription, PedalInstance};
use guitar_core::shared::preset::{Preset, save_to_file};

fn play(output: &mut OfflineOutput, tx: &crossbeam::channel::Sender<i16>, frames: usize, hz: f32) {
    for offset in (0..frames).step_by(128) {
        let n = 128.min(frames - offset);
        for i in offset..offset + n {
            let t = i as f32 / 48_000.0;
            tx.try_send(((std::f32::consts::TAU * hz * t).sin() * 4000.0) as i16)
                .unwrap();
        }
        output.render(n);
    }
}

fn seed_library(folder: &Path) {
    let (analysis, _rx) = crossbeam::channel::bounded(1);
    let setup = AudioSetup::without_audio(analysis);
    let mut output = OfflineOutput::new(&setup, vec![]);
    let mut recorder = Recorder::new(setup.record_rx.clone(), setup.controls.clone());
    recorder
        .start(folder, RecordSource::Guitar, 48_000)
        .unwrap();
    play(&mut output, &setup.input_tx, 48_000, 220.0);
    recorder.stop().unwrap().unwrap();
    let paired = list_recordings(folder)
        .pop()
        .expect("captured DI + processed");
    rename_take(&paired, "Verse 01").unwrap();
    let paired = list_recordings(folder).pop().unwrap();
    let board = guitar_core::backend::offline::factory_preset("Blues Crunch").unwrap();
    recorder::reamp_take(
        paired.dry_path.as_ref().unwrap(),
        board.pedals,
        folder,
        |_| true,
    )
    .unwrap();
}

/// Exercise the library buttons after saving the screenshots. The current
/// board is just a playing Looper: a clean re-amp must be byte-identical to
/// the DI, not contain that live loop or the earlier Blues Crunch tone.
fn exercise_take_actions(h: &mut egui_kittest::Harness<'_, AudioApp>, folder: &Path) {
    let settle = |h: &mut egui_kittest::Harness<'_, AudioApp>, label: &str| {
        for _ in 0..80 {
            h.step();
            if h.query_by_label(label).is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
        panic!("library never showed {label}");
    };
    #[cfg(target_os = "linux")]
    {
        let marker = PathBuf::from(std::env::var_os("GVA_TEST_FOLDER_RESULT").unwrap());
        assert!(!marker.exists());
        h.get_by_label(tr("Open folder", "Abrir pasta")).click();
        for _ in 0..80 {
            h.step();
            if std::fs::read_to_string(&marker).is_ok_and(|s| Path::new(&s) == folder) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
        assert_eq!(Path::new(&std::fs::read_to_string(marker).unwrap()), folder);
        println!(
            "Take library: Open folder passed the scratch recordings path to the Linux file manager stand-in"
        );
    }
    h.get_by_label(tr("Re-amp", "Reamplificar")).click();
    settle(h, "Verse 01-reamp-2");
    let di = std::fs::read(folder.join("Verse 01.gvatake/di.wav")).unwrap();
    assert_eq!(
        std::fs::read(folder.join("Verse 01-reamp-2.wav")).unwrap(),
        di
    );
    h.get_all_by_label(tr("Rename", "Renomear"))
        .next()
        .unwrap()
        .click();
    h.run_steps(3);
    let field = tr("New take name", "Novo nome da gravação");
    h.get_by_label(field).focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(2);
    h.get_by_label(field).type_text("Audition");
    h.run_steps(2);
    h.get_by_label(tr("Save name", "Salvar nome")).click();
    settle(h, "Audition");
    let renamed = folder.join("Audition.wav");
    assert_eq!(std::fs::read(&renamed).unwrap(), di);
    h.get_all_by_label(tr("Delete", "Excluir"))
        .next()
        .unwrap()
        .click();
    h.run_steps(3);
    h.get_by_label(tr(
        "Permanently delete “Audition”?",
        "Excluir permanentemente “Audition”?",
    ));
    assert!(renamed.is_file());
    h.get_by_label(tr("Keep take", "Manter gravação")).click();
    h.run_steps(2);
    assert!(renamed.is_file());
    h.get_all_by_label(tr("Delete", "Excluir"))
        .next()
        .unwrap()
        .click();
    h.run_steps(2);
    h.get_by_label(tr("Confirm delete", "Confirmar exclusão"))
        .click();
    for _ in 0..80 {
        h.step();
        if !renamed.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(12));
    }
    assert!(!renamed.exists());
    assert_eq!(list_recordings(folder).len(), 3);
    assert_eq!(
        std::fs::read(folder.join("Verse 01.gvatake/di.wav")).unwrap(),
        di
    );
    println!(
        "Take library: current-board re-amp is byte-exact; rename, keep and confirmed delete passed"
    );
}

/// Use a harmless file-manager stand-in on Linux: clicking the real app's
/// Open folder must pass the scratch recordings path as exactly one argument.
/// This tool is a separate process and must not open a desktop window.
#[cfg(target_os = "linux")]
fn install_test_opener(scratch: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let bin = scratch.join("opener");
    std::fs::create_dir_all(&bin).unwrap();
    let opener = bin.join("xdg-open");
    std::fs::write(
        &opener,
        b"#!/bin/sh\n[ \"$#\" = 1 ] || exit 2\nprintf '%s' \"$1\" > \"$GVA_TEST_FOLDER_RESULT\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o700)).unwrap();
    let original = std::env::var_os("PATH").unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&original))).unwrap();
    // SAFETY: `looper` is dispatched before the audio fixture, workers or renderer start.
    unsafe {
        std::env::set_var("PATH", path);
        std::env::set_var("GVA_TEST_FOLDER_RESULT", scratch.join("opened-folder"));
    }
}

pub(super) fn shots(dir: &Path, scratch: &Path) {
    #[cfg(target_os = "linux")]
    install_test_opener(scratch);
    // Both file operations and the app itself use the scratch data home.
    guitar_core::shared::paths::set_app_data_dir(scratch.join("data"));
    let folder = recorder::recordings_dir().unwrap();
    assert!(folder.starts_with(scratch));
    seed_library(&folder);
    let path = scratch.join("Loop practice.json");
    save_to_file(
        &Preset {
            name: "Loop practice".into(),
            author: None,
            tags: Vec::new(),
            song: None,
            artist: None,
            pedals: vec![PedalInstance::new(PedalDescription::Looper(LooperParams {
                bars: 1,
                levels: [1.0, 0.65, 1.0, 1.0],
                ..Default::default()
            }))],
        },
        &path,
    )
    .unwrap();
    for (theme, theme_slug) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
        for (size, size_slug) in [(WIDE, "wide"), (PHONE, "phone"), (MID, "720")] {
            let mut settings = AppSettings::default();
            settings.ui.language = language();
            settings.ui.theme = theme;
            settings.ui.loop_pcm24 = true;
            settings.ui.metronome_bpm = 120.0;
            settings.ui.metronome_beats_per_bar = 4;
            settings.last_preset = Some(PresetRef::User(path.clone()));
            let (analysis, rx) = crossbeam::channel::bounded(VISUALIZER_CHANNEL_SAMPLES);
            let setup = AudioSetup::without_audio(analysis);
            let mut output = OfflineOutput::new(&setup, vec![]);
            let input = setup.input_tx.clone();
            let mut h = egui_kittest::Harness::builder()
                .with_size(size)
                .with_pixels_per_point(1.0)
                .build_eframe(move |_| {
                    let mut app = AudioApp::new(rx, setup, AppSettings { onboarding_done: true, ..settings }); // a returning user: no first-run setup
                    app.set_page(Page::Pedalboard);
                    app.clear_device_error();
                    app
                });
            h.run_steps(4);
            // The one-bar base must punch out without a Play click; the
            // next L therefore starts an overdub rather than replacing it.
            // Start with the card button (the desktop recorder also has a
            // Record label). The second action below uses the footswitch key.
            h.key_press(egui::Key::K);
            h.run_steps(2);
            output.render(12_345); // press well after the start of a 96,000-frame bar
            h.get_by_label(tr("Start on next bar", "Iniciar no próximo compasso"))
                .click();
            h.run_steps(2);
            h.get_by_label(tr("Arm loop", "Armar loop")).click();
            h.run_steps(2);
            output.render(128);
            h.run_steps(3);
            h.get_by_label(tr("Armed · next bar", "Pronto · próximo compasso"));
            let cancel = h.get_by_label(tr("Cancel arm", "Cancelar espera")).rect();
            assert!(
                cancel.left() >= 0.0
                    && cancel.right() <= size.x
                    && cancel.top() >= 0.0
                    && cancel.bottom() <= size.y,
                "cannot cancel the queued punch in this viewport: {cancel:?}"
            );
            save(
                &mut h,
                dir,
                &format!("looper_armed_{theme_slug}_{size_slug}"),
            );
            if theme_slug == "dark" {
                // Both input routes cancel: footswitch/keyboard on desktop,
                // the visible touch button on the phone. A cancelled arm
                // must not start on the still-upcoming downbeat.
                if size_slug == "wide" {
                    h.key_press(egui::Key::L);
                } else {
                    h.get_by_label(tr("Cancel arm", "Cancelar espera")).click();
                }
                h.run_steps(2);
                output.render(1);
                h.run_steps(2);
                h.get_by_label(tr("Empty", "Vazio"));
                h.get_by_label(tr("Arm loop", "Armar loop")).click();
                h.run_steps(2);
                output.render(96_000 - 12_345 - 129);
            } else {
                output.render(96_000 - 12_345 - 128);
            }
            play(&mut output, &input, 96_000, 110.0);
            h.run_steps(2);
            h.get_by_label(tr("Playing", "Tocando"));
            h.key_press(egui::Key::L);
            h.run_steps(2);
            play(&mut output, &input, 96_000, 220.0);
            h.run_steps(2);
            h.get_by_label(tr("Finish", "Concluir")).click();
            h.run_steps(3);
            output.render(54_000); // 1.125 s into the 2 s loop: beat 3/4
            h.run_steps(3);
            h.get_by_label(tr("Bar 1/1 · Beat 3/4", "Compasso 1/1 · Tempo 3/4"));
            h.get_by_label(tr("Layers 2/4", "Camadas 2/4"));
            h.get_by_label(tr("Playing", "Tocando"));
            // With the larger type scale the card's footer can sit just below the fold of
            // the board; the board scrolls, so bring the button into view first.
            h.get_by_label(tr("Export WAV", "Exportar WAV")).scroll_to_me();
            h.run_steps(4);
            let export = h.get_by_label(tr("Export WAV", "Exportar WAV")).rect();
            assert!(
                export.left() >= 0.0 && export.right() <= size.x && export.bottom() <= size.y,
                "export not visible: {export:?}"
            );
            save(
                &mut h,
                dir,
                &format!("looper_layers_{theme_slug}_{size_slug}"),
            );
            if theme_slug == "dark" && size_slug == "wide" {
                h.get_by_label(tr("Export WAV", "Exportar WAV")).click();
                for _ in 0..60 {
                    h.step();
                    if list_recordings(&folder).len() == 3 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                let take = list_recordings(&folder)
                    .into_iter()
                    .find(|t| t.name().starts_with("loop-"))
                    .expect("exported WAV");
                assert_eq!(take.duration_secs, 2.0);
                let wav = std::fs::read(&take.path).unwrap();
                assert_eq!(&wav[..4], b"RIFF");
                assert_eq!(
                    u16::from_le_bytes([wav[34], wav[35]]),
                    24,
                    "saved app export preference"
                );
                rename_take(&take, "Loop 01").unwrap();
            }
            h.state_mut().set_page(Page::Settings);
            // Show the most recently worked-on pair first, also on a phone.
            // Only modification times of our synthetic scratch fixtures change.
            let pair = list_recordings(&folder)
                .into_iter()
                .find(|t| t.dry_path.is_some())
                .unwrap();
            std::fs::File::options()
                .write(true)
                .open(pair.path)
                .unwrap()
                .set_modified(std::time::SystemTime::now())
                .unwrap();
            h.run_steps(4);
            // Section jumps go through the section search (one-click buttons only while they fit).
            h.get_by_role_and_label(egui::accesskit::Role::Button, tr("Find section…", "Buscar seção…")).click();
            h.run_steps(2);
            h.get_all_by_role_and_label(egui::accesskit::Role::Button, tr("⏺ Recordings", "⏺ Gravações"))
                .last()
                .expect("Recordings section button")
                .click_accesskit();
            h.run_steps(2);
            h.key_press(egui::Key::Escape); // close the section search so the next click reaches the page
            h.run_steps(2);
            let in_view = |h: &egui_kittest::Harness<'_, AudioApp>| h
                .query_by_label(tr("Re-amp", "Reamplificar"))
                .is_some_and(|n| n.rect().bottom() <= size.y - 52.0 && n.rect().top() >= 0.0);
            for _ in 0..60 {
                if in_view(&h) { break; }
                h.step();
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
            h.get_by_label("Verse 01");
            h.get_by_label(tr("Play DI", "Ouvir DI"));
            let reamp = h.get_by_label(tr("Re-amp", "Reamplificar")).rect();
            assert!(
                reamp.left() >= 0.0 && reamp.right() <= size.x && reamp.bottom() <= size.y - 52.0,
                "re-amp below the fold: {reamp:?}"
            );
            save(
                &mut h,
                dir,
                &format!("looper_takes_{theme_slug}_{size_slug}"),
            );
            if theme_slug == "light" && size_slug == "wide" {
                exercise_take_actions(&mut h, &folder);
            }
        }
    }
}
