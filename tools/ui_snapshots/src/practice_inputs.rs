//! `practice_inputs` scenes. The GP5, backing and performances are generated
//! here; the real scorer, mixer, output clock and practice controls do the rest.

use super::*;
use guitar_core::backend::{audio_file::write_flac_mono, capture::OfflineOutput};
use guitar_core::shared::settings::TabSyncSettings;
use guitar_core::shared::tab::{export::score_to_gp5, model::*};

const RATE: usize = 48_000;
const ACOUSTIC_LAG: usize = 4337; // 90.35 ms; driver alone underestimates this room.

fn chart(scratch: &Path, drums: bool) -> PathBuf {
    let note = |string, fret| TabNote {
        string,
        fret,
        velocity: 100,
        ..Default::default()
    };
    let beat = |i: usize| {
        let notes = if drums {
            let mut n = vec![note(2, 42)];
            if i % 2 == 0 {
                n.push(note(5, if i % 4 == 0 { 36 } else { 38 }));
            }
            n
        } else {
            vec![note(4, [0, 3, 5, 7][i % 4])]
        };
        TabBeat {
            start: i as i64 * 480,
            duration: 480,
            value: 8,
            notes,
            ..Default::default()
        }
    };
    let mut track = ScoreTrack {
        name: if drums { "Drums" } else { "Bass" }.into(),
        tuning: if drums {
            vec![0; 6]
        } else {
            vec![43, 38, 33, 28]
        },
        percussion: drums,
        program: 33,
        volume: 100,
        bars: vec![
            TrackBar {
                voices: vec![(0..8).map(beat).collect()]
            };
            4
        ],
        ..Default::default()
    };
    // Three written rests for the backing-only intro while the mic learns.
    if !drums {
        for intro in &mut track.bars[0].voices[0][..3] {
            intro.notes.clear();
        }
    }
    let score = Score {
        title: "Pocket Study".into(),
        initial_tempo: 120.0,
        bars: vec![
            MasterBar {
                numerator: 4,
                denominator: 4,
                ..Default::default()
            };
            4
        ],
        tracks: vec![track],
        ..Default::default()
    };
    let path = scratch.join(if drums {
        "Pocket Study - Drums.gp5"
    } else {
        "Pocket Study - Bass.gp5"
    });
    std::fs::write(
        &path,
        score_to_gp5(&score).expect("encode original practice study"),
    )
    .expect("write study");
    path
}

fn backing() -> Vec<f32> {
    let mut rng = 123u32;
    (0..8 * RATE)
        .map(|i| {
            let t = (i % (RATE / 4)) as f32 / RATE as f32;
            let pitch = [164.81, 196.0, 246.94, 220.0][i / (RATE / 4) % 4];
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (rng >> 8) as f32 / 8_388_608.0 - 1.0;
            0.2 * (std::f32::consts::TAU * pitch * t).sin() * (-6.0 * t).exp()
                + 0.10 * noise * (-15.0 * t).exp()
        })
        .collect()
}

pub(super) fn shots(dir: &Path, scratch: &Path) {
    std::fs::create_dir_all(scratch).expect("scratch folder");
    let song = backing();
    let audio_path = scratch.join("Pocket Study.flac");
    write_flac_mono(&audio_path, &song, RATE as u32).expect("original backing");
    // Optional, as in the site shots: don't lead with the missing-SoundFont
    // card when a local one is already available. Never download or bundle it.
    let soundfont = std::env::var_os("GVA_SNAPSHOT_SOUNDFONT")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".cache/gva_promo/GeneralUser-GS.sf2"))
        })
        .filter(|p| p.is_file());
    for (drums, instrument) in [(true, "drums"), (false, "bass")] {
        let tab = chart(scratch, drums);
        for (theme, name) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
            let mut settings = AppSettings::default();
            settings.ui.language = language();
            settings.ui.theme = theme;
            settings.last_tab = Some(tab.clone());
            settings.soundfont_path = soundfont.clone();
            if !drums {
                settings.tab_sync.insert(
                    tab.display().to_string(),
                    TabSyncSettings {
                        audio_path: Some(audio_path.clone()),
                        ..Default::default()
                    },
                );
            }
            let (tx, rx) = crossbeam::channel::bounded(VISUALIZER_CHANNEL_SAMPLES);
            let setup = AudioSetup::without_audio(tx);
            let input = setup.input_tx.clone();
            let player = setup.song_player.clone();
            let setup_latency_ms = setup.configured_latency_secs * 1000.0;
            let latency = (setup.configured_latency_secs * RATE as f32) as i32;
            let mut output = OfflineOutput::new(&setup, Vec::new());
            let mut h = egui_kittest::Harness::builder()
                .with_size(WIDE)
                .build_eframe(move |_| {
                    let mut app = AudioApp::new(rx, setup, AppSettings { onboarding_done: true, ..settings });
                    app.clear_device_error();
                    app.set_page(Page::Tabs);
                    app
                });
            let practice = tr("🎯 Practice", "🎯 Prática");
            // The tab and optional SoundFont load independently. Wait for
            // both so wide shots don't randomly include a loading spinner.
            for _ in 0..160 {
                h.step();
                if h.query_by_label(practice).is_some()
                    && (soundfont.is_none() || player.has_synth())
                {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            h.get_by_label(practice).click();
            h.run_steps(5);
            if !drums {
                h.get_by_label(tr("Reduce speaker bleed", "Reduzir vazamento das caixas"))
                    .click();
                h.run_steps(3);
                assert!(
                    guitar_core::shared::settings::load_settings()
                        .practice
                        .input
                        .reduce_bleed,
                    "the checkbox must save the setting in the snapshot's scratch directory"
                );
            }
            h.input_mut().events.push(egui::Event::PointerGone);
            player.play();
            let mut touch = None;
            for frame in 0..if drums { 126 } else { 135 } {
                for sample in 0..800 {
                    let i: usize = frame * 800 + sample;
                    let played = if drums {
                        // Generate on the absolute clock, so early hits can fall
                        // in the preceding beat without being lost at the seam.
                        let nearest = ((i as i32 - latency + RATE as i32 / 8).max(0)
                            / (RATE as i32 / 4)) as usize;
                        let delta = [12, -15, 20, -6][nearest % 4] * 48;
                        let t = i as i32 - nearest as i32 * (RATE as i32 / 4) - latency - delta;
                        // Two off-grid strokes halfway between eighth notes,
                        // outside both ±120 ms scoring windows (125 ms away).
                        let off_grid = i as i32 - latency;
                        let extra = [RATE / 8, 9 * RATE / 8]
                            .into_iter()
                            .any(|at| (0..80).contains(&(off_grid - at as i32)));
                        if extra
                            || (nearest % 8 != 6
                                && !matches!(nearest, 4 | 5)
                                && (0..80).contains(&t))
                        {
                            0.55
                        } else {
                            0.0
                        }
                    } else {
                        let live = i.checked_sub(ACOUSTIC_LAG);
                        let played_beat = live.unwrap_or(0) / (RATE / 4);
                        let t = (live.unwrap_or(0) % (RATE / 4)) as f32 / RATE as f32;
                        let pitch = [41.203, 48.999, 55.0, 61.735][played_beat % 4]
                            * if played_beat % 7 == 5 { 2.0 } else { 1.0 };
                        let echo = live.map_or(0.0, |k| 0.50 * song[k]);
                        if played_beat >= 3 && t < 0.22 {
                            echo + 0.22
                                * (-5.0 * t).exp()
                                * (std::f32::consts::TAU * pitch * t).sin()
                        } else {
                            echo
                        }
                    };
                    input
                        .try_send((played * 32767.0) as i16)
                        .expect("one fresh callback");
                }
                output.render(800);
                // Replace two audio attacks with a J press and a long-held
                // touch. Releasing the finger is too late for its target.
                if drums && frame == 60 {
                    h.key_press(egui::Key::J);
                }
                if drums && matches!(frame, 73 | 84) {
                    let down = frame == 73;
                    let pos = *touch.get_or_insert_with(|| {
                        h.get_by_label(tr("Tap hit (J)", "Bater (J)"))
                            .rect()
                            .center()
                    });
                    h.input_mut().events.push(egui::Event::PointerMoved(pos));
                    h.input_mut().events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: down,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                if drums && frame == 85 {
                    h.input_mut().events.push(egui::Event::PointerGone);
                }
                h.step();
                if !drums && frame == 38 {
                    let delay =
                        (ACOUSTIC_LAG as f32 / RATE as f32 * 1000.0 - setup_latency_ms).round();
                    let use_timing = guitar_core::trf!(
                        "Use {delay:+.0} ms extra",
                        "Usar {delay:+.0} ms de latência extra"
                    );
                    assert_eq!(
                        guitar_core::shared::settings::load_settings()
                            .practice
                            .extra_latency_ms,
                        0.0
                    );
                    // Capture the actual invitation in both layouts before
                    // accepting it. No output callbacks run while resizing.
                    for (size, layout) in [(WIDE, "wide"), (PHONE, "phone"), (MID, "720")] {
                        h.set_size(size);
                        h.run_steps(3);
                        if layout != "wide" {
                            h.get_by_label(&use_timing).scroll_to_me();
                            h.run_steps(12);
                        }
                        save(
                            &mut h,
                            dir,
                            &format!("practice_calibration_{name}_{layout}"),
                        );
                    }
                    h.set_size(WIDE);
                    h.run_steps(3);
                    h.get_by_label(&use_timing).click();
                    h.run_steps(3);
                    assert_eq!(
                        guitar_core::shared::settings::load_settings()
                            .practice
                            .extra_latency_ms,
                        delay,
                        "storing the full round trip here would count the device buffers twice"
                    );
                    h.input_mut().events.push(egui::Event::PointerGone);
                }
            }
            let evidence = if drums {
                assert!(
                    h.query_by_label(tr("Extra strokes: 2", "Batidas extras: 2"))
                        .is_some(),
                    "the two off-grid strokes must be visible"
                );
                tr("hits 7/8", "batidas 7/8")
            } else {
                tr("Speaker path learned", "Som das caixas identificado")
            };
            assert!(
                h.query_by_label_contains(evidence).is_some(),
                "missing practice result {evidence:?} at {:.3}s: {:?}",
                player.status().score_secs(),
                h.root()
            );
            // Scroll the containing controls (not the notation) only as far
            // as necessary to keep the hit display in view on touch screens.
            if !drums {
                let score = tr("notes 4/5", "notas 4/5");
                assert!(
                    h.query_by_label_contains(score).is_some(),
                    "the octave substitution should miss: {:?}",
                    h.root()
                );
            }
            let focus = if drums {
                tr("Tap hit (J)", "Bater (J)")
            } else {
                tr("Check bass octaves", "Conferir oitavas do baixo")
            };
            for (size, layout) in [(WIDE, "wide"), (PHONE, "phone"), (MID, "720")] {
                h.set_size(size);
                h.run_steps(3);
                if layout != "wide" {
                    h.get_by_label(focus).scroll_to_me();
                }
                h.run_steps(12);
                save(
                    &mut h,
                    dir,
                    &format!("practice_{instrument}_{name}_{layout}"),
                );
            }
            if !drums {
                player.pause();
                h.state_mut().set_page(Page::Settings);
                for (size, layout) in [(WIDE, "wide"), (PHONE, "phone"), (MID, "720")] {
                    h.set_size(size);
                    h.run_steps(3);
                    let latency = tr("⏱ Latency and analysis", "⏱ Latência e análise");
                    let one_click = h
                        .query_all_by_role_and_label(egui::accesskit::Role::Button, latency)
                        .next()
                        .map(|n| n.rect());
                    if layout != "720" {
                        h.get_all_by_label(latency).next().expect("latency index").click();
                    } else if one_click.is_some_and(|r| egui::Rect::from_min_size(egui::Pos2::ZERO, size).contains_rect(r)) {
                        h.get_all_by_role_and_label(egui::accesskit::Role::Button, latency).next().unwrap().click();
                    } else {
                        // The one-click buttons only appear while they fit: use the section search.
                        h.get_by_role_and_label(egui::accesskit::Role::Button, tr("Find section…", "Buscar seção…")).click();
                        h.run_steps(2);
                        h.get_all_by_role_and_label(egui::accesskit::Role::Button, latency)
                            .last()
                            .expect("latency entry in the section search")
                            .click_accesskit();
                        h.run_steps(2);
                        h.key_press(egui::Key::Escape); // close the popup before the shot
                    }
                    h.run_steps(8);
                    h.get_by_label(tr("Reduce speaker bleed", "Reduzir vazamento das caixas"))
                        .scroll_to_me();
                    h.run_steps(12);
                    save(&mut h, dir, &format!("practice_settings_{name}_{layout}"));
                }
            }
        }
    }
}
