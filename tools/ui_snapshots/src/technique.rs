//! The `technique` filter: an original bend study, played through the app's
//! offline output. Both frets are struck; only the first reaches its target.
//! `technique_dry` plays the same study with a wet Blues Crunch monitor and
//! a wet analyzer; only the articulation coach should receive the dry guitar.

use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossbeam::channel::bounded;
use eframe::egui;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use guitar_core::backend::capture::{AudioSetup, OfflineOutput};
use guitar_core::frontend::gui::{AudioApp, Page, VISUALIZER_CHANNEL_SAMPLES};
use guitar_core::shared::config::GLOBAL_CONFIG;
use guitar_core::shared::i18n::{LanguagePref, tr};
use guitar_core::shared::settings::{AppSettings, PresetRef, ThemePref};
use guitar_core::shared::tab::export::score_to_gp5;
use guitar_core::shared::tab::model::{Bend, MasterBar, Score, ScoreTrack, TICKS_PER_QUARTER, TabBeat, TabNote, TrackBar};

use crate::{MID, PHONE, WIDE, language, save};

type App = Harness<'static, AudioApp>;
const BPM: f64 = 120.0;
const TUNING: [u8; 6] = [64, 59, 55, 50, 45, 40];
const STRING: u8 = 2;
// One 6/4 bar: lead-in, space between the bends, and a long judging tail.
// Keeping both bends in one bar also keeps them together on a phone.
const FRETS: [Option<i16>; 6] = [None, Some(10), None, Some(8), None, None];
const BLOCK: usize = 800; // one 60 Hz UI frame at 48 kHz, below the 4096-sample input queue

#[derive(Clone, Copy, PartialEq, Eq)]
enum Study { Bend, Release, Vibrato }

fn write_tab(scratch: &Path, study: Study) -> PathBuf {
    let beats = FRETS
        .iter()
        .enumerate()
        .map(|(i, fret)| TabBeat {
            start: i as i64 * TICKS_PER_QUARTER,
            duration: TICKS_PER_QUARTER,
            value: 4,
            notes: fret
                .map(|fret| TabNote {
                    string: STRING,
                    fret,
                    velocity: 96,
                    bend: match study {
                        Study::Bend => Some(Bend { points: vec![(0, 0), (2, 0), (5, 4), (12, 4)] }),
                        Study::Release => Some(Bend::up(4, true)),
                        Study::Vibrato => None,
                    },
                    vibrato: study == Study::Vibrato,
                    ..Default::default()
                })
                .into_iter()
                .collect(),
            ..Default::default()
        })
        .collect();
    let title = match study { Study::Vibrato => "Vibrato Study", Study::Release => "Bend and Release", Study::Bend => "Two Bends" };
    let score = Score {
        title: title.into(),
        artist: "Guitar Virtual Amp".into(),
        initial_tempo: BPM,
        bars: vec![MasterBar { numerator: 6, denominator: 4, tempo_changes: vec![(0, BPM)], ..Default::default() }],
        tracks: vec![ScoreTrack {
            name: "Guitar".into(),
            tuning: TUNING.to_vec(),
            program: 27,
            volume: 96,
            bars: vec![TrackBar { voices: vec![beats] }],
            ..Default::default()
        }],
        ..Default::default()
    };
    let path = scratch.join(format!("{title}.gp5"));
    std::fs::write(&path, score_to_gp5(&score).expect("encode original bend study")).expect("write bend study");
    path
}

/// The app otherwise searches system folders and Downloads and shows a
/// different card depending on what it finds. Supply a one-region silent
/// SF2; practice mutes this track anyway. The guitar comes from `guitar_di`.
fn write_soundfont(scratch: &Path) -> PathBuf {
    fn chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
        [id.as_slice(), &(data.len() as u32).to_le_bytes(), data].concat()
    }
    fn list(id: &[u8; 4], kind: &[u8; 4], chunks: &[Vec<u8>]) -> Vec<u8> {
        chunk(id, &[kind.as_slice(), &chunks.concat()].concat())
    }
    fn record<const N: usize>(name: &[u8]) -> [u8; N] {
        let mut bytes = [0; N];
        bytes[..name.len()].copy_from_slice(name);
        bytes
    }
    let info = list(b"LIST", b"INFO", &[chunk(b"ifil", &[2, 0, 1, 0]), chunk(b"isng", b"EMU8000\0"), chunk(b"INAM", b"Practice\0\0")]);
    // 64 sample frames followed by the SF2 guard samples.
    let samples = list(b"LIST", b"sdta", &[chunk(b"smpl", &[0; 2 * (64 + 46)])]);
    let mut preset = record::<38>(b"Clean guitar");
    preset[20] = 27; // GM program, bank 0
    let mut end_preset = record::<38>(b"EOP");
    end_preset[24] = 1; // one preset zone
    let mut end_inst = record::<22>(b"EOI");
    end_inst[20] = 1; // one instrument zone
    let mut sample = record::<46>(b"Silence");
    sample[24] = 64; // end, loop start/end (in sample frames)
    sample[28] = 8;
    sample[32] = 56;
    sample[36..40].copy_from_slice(&48_000u32.to_le_bytes());
    sample[40] = 60; // root key
    sample[44] = 1; // mono
    let bag = [0, 0, 0, 0, 1, 0, 0, 0]; // one generator + terminal zone
    let params = list(
        b"LIST",
        b"pdta",
        &[
            chunk(b"phdr", &[preset, end_preset].concat()),
            chunk(b"pbag", &bag),
            chunk(b"pmod", &[0; 10]),
            chunk(b"pgen", &[41, 0, 0, 0, 0, 0, 0, 0]), // instrument 0
            chunk(b"inst", &[record(b"Guitar"), end_inst].concat()),
            chunk(b"ibag", &bag),
            chunk(b"imod", &[0; 10]),
            chunk(b"igen", &[53, 0, 0, 0, 0, 0, 0, 0]), // sample 0
            chunk(b"shdr", &[sample, record(b"EOS")].concat()),
        ],
    );
    let path = scratch.join("Practice.sf2");
    std::fs::write(&path, list(b"RIFF", b"sfbk", &[info, samples, params])).expect("write scratch SoundFont");
    path
}

/// Deterministic dry guitar: a picked fundamental and two partials, with a
/// continuous oscillator phase through the glide. Both notes start in tune.
fn guitar_di(rate: f64, study: Study, corrected: bool) -> Vec<i16> {
    let beat = (60.0 / BPM * rate).round() as usize;
    let mut di = vec![0; FRETS.len() * beat];
    for (i, fret) in FRETS.into_iter().enumerate() {
        let Some(fret) = fret else { continue };
        let root = f64::from(TUNING[usize::from(STRING - 1)]) + f64::from(fret);
        let mut phase: f64 = 0.0;
        for (j, sample) in di[i * beat..(i + 1) * beat].iter_mut().enumerate() {
            let position = 12.0 * j as f64 / beat as f64;
            let t = j as f64 / rate;
            let modulation = match study {
                Study::Vibrato => 0.32 * (TAU * (if i == 1 || corrected { 5.5 } else { 9.5 }) * t).sin(),
                Study::Release => {
                    let up = ((position - 0.6) / 2.4).clamp(0.0, 1.0);
                    let down = if i == 1 || corrected { ((position - 6.0) / 3.0).clamp(0.0, 1.0) } else { 0.0 };
                    2.0 * (up - down)
                }
                Study::Bend if i == 1 || corrected => 2.0 * ((position - 2.0) / 3.0).clamp(0.0, 1.0),
                Study::Bend => 0.0,
            };
            let hz = 440.0 * 2.0f64.powf((root + modulation - 69.0) / 12.0);
            let release = ((beat - j) as f64 / (0.015 * rate)).min(1.0);
            let envelope = (t / 0.005).min(1.0) * (-1.5 * t).exp() * release;
            *sample = ((0.42 * phase.sin() + 0.15 * (2.0 * phase).sin() + 0.07 * (3.0 * phase).sin()) * envelope * 32767.0) as i16;
            phase += TAU * hz / rate;
        }
    }
    di.truncate(di.len() - beat / 2); // freeze in the final rest, before the transport stops
    di
}

fn click(app: &mut App, label: &str) {
    // The phone's transport and practice card share a scroll area. Move
    // the actual button into view before delivering pointer events.
    app.get_by_label(label).scroll_to_me();
    app.run_steps(3);
    app.get_by_label(label).click();
    app.run_steps(3);
}

/// Inspect the text the renderer is about to draw, not just accessibility
/// nodes: a node can exist even when clipped out of the controls scroller.
fn visible_text(app: &App) -> impl Iterator<Item = (&str, egui::Color32)> {
    let screen = app.ctx.screen_rect();
    app.output().shapes.iter().filter_map(move |shape| {
        let egui::Shape::Text(text) = &shape.shape else { return None };
        let visible = screen.intersect(shape.clip_rect).contains_rect(text.visual_bounding_rect());
        (visible && !text.galley.elided).then(|| (text.galley.text(), text.fallback_color))
    })
}

fn shot(dir: &Path, name: &str, size: egui::Vec2, settings: AppSettings, di: &[i16], wet_monitor: bool, study: Study) {
    let vibrato = study == Study::Vibrato;
    let (tx, rx) = bounded(VISUALIZER_CHANNEL_SAMPLES);
    let mut setup = AudioSetup::without_audio(tx);
    setup.configured_latency_secs = 0.0; // no device buffers between the sample and its score time
    let input = setup.input_tx.clone();
    let player = setup.song_player.clone();
    let controls = setup.controls.clone();
    let mut output = OfflineOutput::new(&setup, Vec::new());
    let rate = GLOBAL_CONFIG.sample_rate;
    let mut app = Harness::builder().with_size(size).with_step_dt(BLOCK as f32 / rate).wgpu().build_eframe(move |_| {
        let mut app = AudioApp::new(rx, setup, AppSettings { onboarding_done: true, ..settings }); // a returning user: no first-run setup
        app.clear_device_error();
        app.set_page(Page::Tabs);
        app
    });
    let practice = tr("🎯 Practice", "🎯 Prática");
    let check = tr("Check techniques", "Avaliar técnicas");
    let until = Instant::now() + Duration::from_secs(10);
    while !player.has_synth() || app.query_by_label(practice).is_none() {
        assert!(Instant::now() < until, "{name}: timed out loading the generated GP5 and SoundFont");
        std::thread::sleep(Duration::from_millis(10));
        app.step();
    }
    click(&mut app, practice);
    click(&mut app, check);
    assert_eq!(app.get_by_label(check).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "{name}: checkbox not enabled");
    click(&mut app, tr("▶ Play", "▶ Tocar"));
    assert!(player.status().playing(), "{name}: transport didn't start");
    app.input_mut().events.push(egui::Event::PointerGone);
    let mut biggest_monitor_change = 0.0_f32;
    for block in di.chunks(BLOCK) {
        for &sample in block {
            input.try_send(sample).expect("offline guitar input must be gap-free");
        }
        let monitored = output.render(block.len()); // same callback as the real app
        for (&wet, &dry) in monitored.iter().zip(block) {
            biggest_monitor_change = biggest_monitor_change.max((wet - f32::from(dry) / 32767.0).abs());
        }
        app.step(); // judges the independent dry input, not the monitor
    }
    if wet_monitor {
        assert!(!controls.analysis_dry(), "{name}: practice must not override the wet analyzer preference");
        assert!(biggest_monitor_change > 0.01, "{name}: the Blues Crunch monitor must actually sound different from DI");
    }
    let elapsed = di.len() as f64 / f64::from(rate);
    assert!((player.status().score_secs() - elapsed).abs() < 1.0 / f64::from(rate), "{name}: score clock did not follow the output");

    // Center the relevant controls, not the header. AccessKit alone can
    // find a scrolled-out summary, so still check the final painted frame.
    app.get_by_label(check).scroll_to_me();
    app.run_steps(3);
    let prefix = if language() == LanguagePref::Portuguese { "Técnicas: " } else { "Techniques: " };
    if !visible_text(&app).any(|(s, _)| s.starts_with(prefix)) {
        app.get_by_label_contains(prefix).scroll_to_me();
        app.run_steps(3);
    }
    let labels: Vec<_> = visible_text(&app).map(|(s, _)| s).collect();
    let summary = labels.iter().find(|s| s.starts_with(prefix));
    assert!(
        summary.is_some_and(|s| s.split(|c: char| !(c.is_ascii_digit() || c == '/')).any(|n| n == "1/2")),
        "{name}: expected visible {prefix}1/2, got {summary:?}; painted text: {labels:?}"
    );
    assert!(labels.contains(&check), "{name}: technique checkbox is clipped");
    assert!(labels.contains(&tr("Dry input", "Entrada seca")), "{name}: grading source is not visible");
    // The tab paints the two `full` arrow labels in score order, using the
    // note verdict colors. A correct total alone could hide reversed marks.
    if vibrato {
        let text = labels.join(" ");
        let cue = tr("slow down", "vá mais devagar");
        assert!(text.contains("9.5 Hz") && text.contains("cents") && text.contains(cue), "{name}: missing measured vibrato correction: {labels:?}");
        let marks: Vec<_> = visible_text(&app).filter_map(|(s, color)| (s == "10" || s == "8").then_some(color)).collect();
        assert!(matches!(marks.as_slice(), [hit,miss] if hit.g()>hit.r() && miss.r()>miss.g()), "{name}: wrong fret marks: {marks:?}");
    } else {
        let bends: Vec<_> = visible_text(&app).filter_map(|(s, color)| (s == "full").then_some(color)).collect();
        assert!(matches!(bends.as_slice(), [hit, miss] if hit.g() > hit.r() && miss.r() > miss.g()), "{name}: wrong bend marks: {bends:?}");
    }
    let retry = match study {
        Study::Vibrato => tr("Retry Vibrato · bar 1", "Repetir Vibrato · compasso 1"),
        Study::Bend => tr("Retry Bend · bar 1", "Repetir Bend · compasso 1"),
        Study::Release => {
            let text = labels.join(" ");
            assert!(text.contains(tr("release farther", "solte mais")) && text.contains(tr("target +0 cents", "alvo +0 cents")), "{name}: release correction not visible: {labels:?}");
            tr("Retry Bend and release · bar 1", "Repetir Bend com soltura · compasso 1")
        }
    };
    assert!(labels.contains(&retry), "{name}: retry button not visible: {labels:?}");
    save(&mut app, dir, name);

    // One click from pause (dark theme) or during playback (light theme).
    // The missed gesture is at 1.5 s: retry just the second note from 1.0 s.
    let paused = name.contains("_dark_");
    if paused { player.pause(); app.step(); }
    click(&mut app, retry);
    let landed = player.status().score_secs();
    let error = (landed - 1.0).abs() * f64::from(rate);
    assert!(player.status().playing() && error <= 1.0, "{name}: retry landed at {landed}, error {error} frames");
    let corrected = guitar_di(f64::from(rate), study, true);
    for block in corrected[(landed * f64::from(rate)).round() as usize..].chunks(BLOCK) {
        for &sample in block { input.try_send(sample).expect("unbroken retry DI"); }
        output.render(block.len());
        app.step();
    }
    app.get_by_label(check).scroll_to_me();
    app.run_steps(3);
    let summary: Vec<_> = visible_text(&app).map(|(s, _)| s).collect();
    assert!(summary.iter().any(|s| s.starts_with(prefix) && s.contains("2/3")), "{name}: replay score not preserved: {summary:?}");
    assert!(app.query_by_label(retry).is_none(), "{name}: resolved miss is still offered");
    let marks: Vec<_> = visible_text(&app).filter(|(s, _)| if vibrato { *s == "8" || *s == "10" } else { *s == "full" }).collect();
    assert!(marks.len() == 2 && marks.iter().all(|(_, c)| c.g() > c.r()), "{name}: expected both frets visible and green: {marks:?}");
    println!("{name}: from_paused={paused}, retry actions=1, start={landed:.9} s, seek error={error:.3} samples, score 1/2 -> 2/3; resolved button gone");
    save(&mut app, dir, &format!("{name}_retried"));
}

pub(super) fn shots(dir: &Path, scratch: &Path, filter: &str) {
    let study = match filter { "technique_release" => Study::Release, "technique_vibrato" => Study::Vibrato, _ => Study::Bend };
    let wet_monitor = filter != "technique";
    std::fs::create_dir_all(scratch).expect("create scratch folder for the exercise");
    let tab = write_tab(scratch, study);
    let bank = write_soundfont(scratch);
    let lang = language();
    let suffix = if lang == LanguagePref::Portuguese { "pt" } else { "en" };
    let di = guitar_di(f64::from(GLOBAL_CONFIG.sample_rate), study, false);
    for (layout, size) in [("wide", WIDE), ("phone", PHONE), ("720", MID)] {
        for (mode, theme) in [("dark", ThemePref::Dark), ("light", ThemePref::Light)] {
            let mut settings = AppSettings::default();
            settings.ui.theme = theme;
            settings.ui.language = lang;
            if wet_monitor {
                settings.ui.analysis_dry = false;
                settings.last_preset = Some(PresetRef::Factory("Blues Crunch".into()));
            }
            settings.practice.tolerance_ms = 40.0; // the performance and the score share one clock
            settings.last_tab = Some(tab.clone());
            settings.soundfont_path = Some(bank.clone());
            let prefix = match study { Study::Bend => "technique", Study::Release => "release", Study::Vibrato => "vibrato" };
            shot(dir, &format!("{prefix}_{layout}_{mode}_{suffix}"), size, settings, &di, wet_monitor, study);
        }
    }
}
