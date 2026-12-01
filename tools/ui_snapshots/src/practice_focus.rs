//! Timing-focus action on an all-correct, three-bar performance. No score or
//! saved review is injected: the real tab, dry tap, practice UI and player run.

use std::path::Path;
use std::time::Duration;

use eframe::egui::Vec2;
use egui_kittest::{Harness, kittest::Queryable};
use guitar_core::backend::capture::{AudioSetup, OfflineOutput};
use guitar_core::frontend::gui::{AudioApp, Page, VISUALIZER_CHANNEL_SAMPLES};
use guitar_core::shared::i18n::tr;
use guitar_core::shared::settings::{AppSettings, ThemePref};
use guitar_core::shared::tab::export::score_to_gp5;
use guitar_core::shared::tab::model::{MasterBar, Score, ScoreTrack, TICKS_PER_QUARTER, TabBeat, TabNote, TrackBar};
use guitar_core::tone::pluck;

const BAR_SECS: f64 = 2.0;
const OFFSETS: [[i16; 4]; 3] = [[-4, 4, -4, 4], [-70, 70, -70, 70], [22; 4]];

fn study(scratch: &Path) -> std::path::PathBuf {
    let mut bars = Vec::new();
    for _ in OFFSETS {
        let eighth = TICKS_PER_QUARTER / 2;
        let beats = (0..8)
            .map(|i| TabBeat {
                start: i * eighth,
                duration: eighth,
                value: 8,
                notes: if i % 2 == 0 {
                    vec![]
                } else {
                    vec![TabNote {
                        string: 1,
                        fret: (i / 2) as i16,
                        velocity: 90,
                        ..Default::default()
                    }]
                },
                ..Default::default()
            })
            .collect();
        bars.push(TrackBar { voices: vec![beats] });
    }
    let score = Score {
        title: "Pocket study".into(),
        artist: "Guitar Virtual Amp".into(),
        initial_tempo: 120.0,
        bars: (0..3)
            .map(|_| MasterBar {
                numerator: 4,
                denominator: 4,
                ..Default::default()
            })
            .collect(),
        tracks: vec![ScoreTrack {
            name: "DI".into(),
            program: 27,
            tuning: vec![64, 59, 55, 50, 45, 40],
            volume: 100,
            bars,
            ..Default::default()
        }],
        ..Default::default()
    };
    std::fs::create_dir_all(scratch).unwrap();
    let path = scratch.join("Pocket study.gp5");
    std::fs::write(&path, score_to_gp5(&score).expect("encode original timing-focus study")).unwrap();
    path
}

fn shot(dir: &Path, tab: &Path, name: &str, size: Vec2, theme: ThemePref) {
    let mut settings = AppSettings {
        last_tab: Some(tab.to_owned()),
        ..Default::default()
    };
    settings.ui.theme = theme;
    settings.ui.language = super::language();
    let (tx, rx) = crossbeam::channel::bounded(VISUALIZER_CHANNEL_SAMPLES);
    let setup = AudioSetup::without_audio(tx);
    let latency = f64::from(setup.configured_latency_secs);
    let mut output = OfflineOutput::new(&setup, vec![]);
    let input = setup.input_tx.clone();
    let player = setup.song_player.clone();
    let rate = player.status().output_rate();
    let mut h = Harness::builder().with_size(size).build_eframe(move |_| {
        let mut app = AudioApp::new(rx, setup, AppSettings { onboarding_done: true, ..settings }); // a returning user: no first-run setup
        app.clear_device_error();
        app.set_page(Page::Tabs);
        app
    });
    let play = tr("▶ Play", "▶ Tocar");
    for _ in 0..150 {
        if h.query_by_label(play).is_some() {
            break;
        }
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    for button in [tr("🔉 Tracks", "🔉 Faixas"), tr("🎯 Practice", "🎯 Prática"), play] {
        h.get_by_label(button).click_accesskit();
        h.run_steps(2);
    }
    let notes: Vec<_> = OFFSETS
        .iter()
        .enumerate()
        .flat_map(|(bar, row)| {
            row.iter().enumerate().map(move |(i, offset)| {
                let start = bar as f64 * BAR_SECS + 0.25 + i as f64 * 0.5 + f64::from(*offset) / 1000.0 + latency;
                pluck::Note {
                    start,
                    end: start + 0.14,
                    pitch: 64 + i as u8,
                    velocity: 0.8,
                }
            })
        })
        .collect();
    let audio = pluck::render_with(
        &pluck::Model {
            di_eq: false,
            release_secs: 0.06,
            ..Default::default()
        },
        &notes,
        (6.15 * f64::from(rate)) as usize,
        rate,
    );
    for block in audio.chunks(2048) {
        for &v in block {
            input
                .try_send((v.clamp(-1.0, 1.0) * 32767.0) as i16)
                .expect("offline input capacity");
        }
        output.render(block.len());
        h.step();
    }
    h.get_by_label("⏹").click_accesskit();
    h.run_steps(3);
    h.get_by_label_contains(tr("notes 12/12 · beats 12/12", "notas 12/12 · tempos 12/12"));
    assert!(
        h.query_by_label(tr("Hardest bars:", "Compassos mais difíceis:"))
            .is_none(),
        "hit-rate baseline can't distinguish these bars"
    );
    // The action must already be accessible with the run history collapsed.
    assert!(
        h.query_by_label(tr("Run 1 · 12/12 hits", "Sessão 1 · 12/12 acertos"))
            .is_none()
    );
    let label = tr("Loop bar 2", "Repetir compasso 2");
    h.get_by_label(label).scroll_to_me();
    h.run_steps(4);
    let prefix = tr("Bar 2: ", "Compasso 2: desvio médio de ");
    let reason = h
        .get_by_label_contains(prefix)
        .value()
        .expect("timing-focus explanation");
    let measured: i16 = reason
        .strip_prefix(prefix)
        .and_then(|s| s.split_once(" ms"))
        .unwrap()
        .0
        .parse()
        .unwrap();
    assert!(
        measured.abs_diff(70) <= 8 && reason.contains(tr("4 attacks", "4 ataques")),
        "{reason}"
    );
    println!("{name}: 12/12 credited; {reason}");
    if !name.starts_with("practice_progress_") {
        super::save(&mut h, dir, name);
    }
    // One click with history still collapsed must select the exact bar
    // without starting playback. Two seconds, not two bars, complete a pass.
    h.get_by_label(label).click_accesskit();
    h.run_steps(2);
    assert!(!player.status().playing());
    assert!((player.status().score_secs() - BAR_SECS).abs() < 0.002);
    let passes = player.status().loop_passes();
    if name.starts_with("practice_progress_") {
        let mut retries = Vec::new();
        for (pass, offsets) in [vec![-70, 70, -70, 70], vec![-10, 10, -10]].into_iter().enumerate() {
            for (i, ms) in offsets.into_iter().enumerate() {
                let start = pass as f64 * BAR_SECS + 0.25 + i as f64 * 0.5 + f64::from(ms) / 1000.0 + latency;
                retries.push(pluck::Note {
                    start,
                    end: start + 0.14,
                    pitch: 64 + i as u8,
                    velocity: 0.8,
                });
            }
        }
        let retry_di = pluck::render_with(
            &pluck::Model {
                di_eq: false,
                release_secs: 0.06,
                ..Default::default()
            },
            &retries,
            (4.19 * f64::from(rate)) as usize,
            rate,
        );
        player.play();
        for block in retry_di.chunks(2048) {
            for &v in block {
                input.try_send((v.clamp(-1.0, 1.0) * 32767.0) as i16).unwrap();
            }
            output.render(block.len());
            h.step();
        }
        assert_eq!(player.status().loop_passes(), passes + 2);
        h.get_by_label("⏹").click_accesskit();
        h.run_steps(3);
        let title = tr("Pass 2 vs previous: ", "Passada 2 x anterior: ");
        let node = h.get_by_label_contains(title);
        let value = node.value().unwrap();
        let delta: i32 = value
            .strip_prefix(title)
            .unwrap()
            .split_once(" ms")
            .unwrap()
            .0
            .parse()
            .unwrap();
        assert!(
            value.ends_with(tr("closer", "mais perto")) && (delta - 60).abs() <= 10,
            "{value}"
        );
        node.scroll_to_me();
        h.run_steps(3);
        h.get_by_label_contains(tr(
            "3 notes measured in both passes",
            "3 notas medidas nas duas passadas",
        ));
        h.get_by_label_contains(tr("4 before, 3 now", "4 antes, 3 agora"));
        h.get_by_label_contains(tr("notes 19/20", "notas 19/20"));
        super::save(&mut h, dir, name);
        h.get_by_label(tr("Recent runs for this track", "Sessões recentes desta faixa"))
            .click_accesskit();
        h.run_steps(3);
        h.get_by_label(tr("Run 2 · 7/8 hits", "Sessão 2 · 7/8 acertos"))
            .click_accesskit();
        h.run_steps(3);
        assert_eq!(
            h.query_all_by_label_contains(title).count(),
            2,
            "completed comparison also present in saved run"
        );
        let actual = h
            .get_all_by_label_contains(tr("Mean distance:", "Desvio médio: de"))
            .next()
            .unwrap()
            .value()
            .unwrap();
        println!("{name}: {actual}; {delta} ms closer; second run 7/8 hits");
        return;
    }
    player.play();
    for _ in 0..103 {
        output.render(960);
        h.step();
    }
    assert_eq!(player.status().loop_passes(), passes + 1);
    let position = player.status().score_secs();
    assert!((2.0..2.10).contains(&position));
    println!("  one click from stopped: one wrap after 2.06 s, cursor {position:.3} s");
    // These last two seconds were silent. A new run without measurable
    // timing shouldn't keep suggesting the previous run's problem. The
    // player can still revisit that original run explicitly.
    if name == "practice_focus_dark" {
        player.stop();
        h.run_steps(3);
        assert!(h.query_by_label(label).is_none());
        h.get_by_label(tr("Recent runs for this track", "Sessões recentes desta faixa"))
            .click_accesskit();
        h.run_steps(3);
        h.get_by_label(tr("Run 1 · 12/12 hits", "Sessão 1 · 12/12 acertos"))
            .click_accesskit();
        h.run_steps(3);
        h.get_by_label(label);
    }
}

pub(super) fn shots(dir: &Path, scratch: &Path, filter: &str) {
    let tab = std::cell::LazyCell::new(|| study(scratch));
    for (name, size, theme) in [
        ("practice_focus_dark", super::WIDE, ThemePref::Dark),
        ("practice_focus_light", super::WIDE, ThemePref::Light),
        ("practice_focus_phone_dark", super::PHONE, ThemePref::Dark),
        ("practice_focus_phone_light", super::PHONE, ThemePref::Light),
        ("practice_progress_dark", super::WIDE, ThemePref::Dark),
        ("practice_progress_light", super::WIDE, ThemePref::Light),
        ("practice_progress_phone_dark", super::PHONE, ThemePref::Dark),
        ("practice_progress_phone_light", super::PHONE, ThemePref::Light),
    ] {
        if name.contains(filter) {
            shot(dir, &tab, name, size, theme);
        }
    }
}
