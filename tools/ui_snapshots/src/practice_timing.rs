//! Play one original bar through the real offline input, then photograph its scored pass.

use std::path::{Path, PathBuf};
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

const BPM: f64 = 120.0;
const BEAT: f64 = 60.0 / BPM;
const BLOCK: usize = 2048; // Below the offline input channel's capacity; drain once per UI step.

fn write_tab(scratch: &Path) -> PathBuf {
    let note = |string, fret| TabNote { string, fret, velocity: 90, ..Default::default() };
    let a = note(4, 7);
    let chug = TabNote { dead: true, palm_mute: true, ..note(6, 0) };
    let mut tick = 0;
    let beats = [
        (8, None),
        (8, Some(a.clone())),
        (4, Some(a)),
        (4, Some(note(3, 7))),
        (8, Some(note(2, 5))),
        (16, None),
        (16, Some(chug)),
    ]
    .into_iter()
    .map(|(value, note)| {
        let start = tick;
        let duration = 4 * TICKS_PER_QUARTER / i64::from(value);
        tick += duration;
        TabBeat { start, duration, value, notes: note.into_iter().collect(), ..Default::default() }
    })
    .collect();
    let score = Score {
        title: "Ostinato".into(),
        artist: "Guitar Virtual Amp".into(),
        initial_tempo: BPM,
        bars: vec![MasterBar { numerator: 4, denominator: 4, tempo_changes: vec![(0, BPM)], ..Default::default() }],
        tracks: vec![ScoreTrack {
            name: "DI".into(),
            tuning: vec![64, 59, 55, 50, 45, 40],
            program: 27,
            volume: 100,
            bars: vec![TrackBar { voices: vec![beats] }],
            ..Default::default()
        }],
        ..Default::default()
    };
    std::fs::create_dir_all(scratch).expect("create snapshot scratch directory");
    let path = scratch.join("Ostinato.gp5");
    std::fs::write(&path, score_to_gp5(&score).expect("encode timing study")).expect("write timing study");
    path
}

/// Fixed-seed plucked-string DI. The first A rings through the written re-pick;
/// there is no new attack there. The last, pitchless chug reaches the input *after* the wrap.
fn performance(rate: u32, latency: f64) -> Vec<f32> {
    let hz = f64::from(rate);
    let arrival = |beat: f64, offset_ms: f64| beat * BEAT + offset_ms / 1000.0 + latency;
    let pick = |beat, offset_ms, pitch, hold| {
        let start = arrival(beat, offset_ms);
        pluck::Note { start, end: start + hold, pitch, velocity: 0.75 }
    };
    let model = pluck::Model { di_eq: false, release_secs: 0.08, ..Default::default() };
    let plucks = [pick(0.5, -55.0, 57, 0.60), pick(2.0, 60.0, 62, 0.18), pick(3.0, 0.0, 64, 0.14)];
    // Enough tail to judge the final attack, but stop during the opening rest of pass two.
    let mut di = pluck::render_with(&model, &plucks, ((4.0 * BEAT + 0.24) * hz).round() as usize, rate);
    let start = (arrival(3.75, 70.0) * hz).round() as usize;
    let mut seed = 0x738d_a213_u32;
    let mut low = 0.0;
    for (i, x) in di[start..].iter_mut().take(rate as usize * 60 / 1000).enumerate() {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let white = (seed >> 8) as f32 / 8_388_608.0 - 1.0;
        low += 0.25 * (white - low);
        let t = i as f32 / rate as f32;
        *x += 0.7 * low * (t / 0.001).min(1.0) * (-t / 0.008).exp();
    }
    di
}

fn measured_ms(h: &Harness<'_, AudioApp>, prefix: &str) -> f64 {
    let text = h.get_by_label_contains(prefix).value().expect("timing label text");
    let (value, _) = text.strip_prefix(prefix).and_then(|s| s.split_once(" ms")).expect("timing in milliseconds");
    value.trim().replace(',', ".").parse().expect("numeric timing feedback")
}

fn shot(dir: &Path, tab: &Path, name: &str, size: Vec2, theme: ThemePref) {
    let mut settings = AppSettings { last_tab: Some(tab.to_owned()), ..Default::default() };
    settings.ui.theme = theme;
    settings.ui.language = super::language();
    settings.ui.analysis_dry = false; // Exercise the one-click dry input correction below.
    let strict = name.starts_with("practice_timing_goal_");
    if strict { settings.practice.tolerance_ms = 40.0; }
    settings.practice.extra_latency_ms = 32.0;
    let (tx, rx) = crossbeam::channel::bounded(VISUALIZER_CHANNEL_SAMPLES);
    let setup = AudioSetup::without_audio(tx);
    let mut output = OfflineOutput::new(&setup, vec![]);
    let input = setup.input_tx.clone();
    let controls = setup.controls.clone();
    let player = setup.song_player.clone();
    let rate = player.status().output_rate();
    let di = performance(
        rate,
        f64::from(setup.configured_latency_secs) + f64::from(settings.practice.extra_latency_ms) / 1000.0,
    );
    let mut h = Harness::builder().with_size(size).with_step_dt(BLOCK as f32 / rate as f32).build_eframe(move |_| {
        let mut app = AudioApp::new(rx, setup, AppSettings { onboarding_done: true, ..settings }); // a returning user: no first-run setup
        app.clear_device_error();
        app.set_page(Page::Tabs);
        app
    });
    // Wait for the GP5 worker's transport controls without advancing the audio clock.
    let play = tr("▶ Play", "▶ Tocar");
    for _ in 0..150 {
        if h.query_by_label(play).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
    for label in [tr("🔉 Tracks", "🔉 Faixas"), "🔁 Loop", tr("🎯 Practice", "🎯 Prática"), tr("Use dry input", "Usar entrada sem efeitos"), play] {
        h.get_by_label(label).click_accesskit(); // Also works if a control is clipped on the phone.
        h.run_steps(2);
    }
    assert!(player.status().playing(), "tab transport did not start");
    assert!(controls.analysis_dry(), "practice should be hearing the actual dry tap");
    let mut play_input = |h: &mut Harness<'_, AudioApp>, di: &[f32]| {
        for block in di.chunks(BLOCK) {
            for &sample in block {
                input.try_send((sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).expect("offline input dropped a sample");
            }
            output.render(block.len());
            h.step();
        }
    };
    play_input(&mut h, &di);
    assert_eq!(player.status().loop_passes(), 1, "expected one complete loop");
    h.get_by_label("⏹").click_accesskit();
    h.run_steps(2);
    assert!(!player.status().playing(), "tab transport did not stop");
    let restored = guitar_core::shared::settings::load_settings();
    let record = &restored.practice_log[&tab.display().to_string()];
    assert_eq!(record.runs, 1, "the stopped run must survive reloading from disk");
    assert_ne!(record.timing, Default::default());

    // The live row is empty in the next pass's rest. These measured values must therefore
    // be in the completed pass, not merely a panel with an idle timing legend.
    h.get_by_label(tr("Last loop pass", "Última passada do loop")).scroll_to_me();
    h.run_steps(3);
    let (score_label, rhythm_label, outside) = if strict {
        (tr("notes 1/5 · beats 1/5", "notas 1/5 · tempos 1/5"), tr("Rhythm only: 0/1", "Só ritmo: 0/1"), 3)
    } else {
        (tr("notes 4/5 · beats 4/5", "notas 4/5 · tempos 4/5"), tr("Rhythm only: 1/1", "Só ritmo: 1/1"), 0)
    };
    h.get_by_label_contains(score_label);
    h.get_by_label(rhythm_label);
    if outside > 0 { h.get_by_label(tr("Outside tolerance: 3", "Fora da tolerância: 3")); }
    let mean = measured_ms(&h, tr("Mean:", "Média:"));
    let spread = measured_ms(&h, tr("Spread:", "Dispersão:"));
    let last = measured_ms(&h, if strict { tr("Last timing miss:", "Último erro de tempo:") } else { tr("Last hit:", "Último acerto:") });
    // Ground truth for [-55, +60, 0, +70] ms; allow for windowed attack detection.
    assert!(
        (mean - 18.75).abs() < 12.0 && (spread - 50.3).abs() < 12.0 && (last - 70.0).abs() < 12.0,
        "unexpected last-pass timing: mean={mean}, spread={spread}, last={last}"
    );
    super::save(&mut h, dir, name);

    // A stopped run can be reviewed per note, including a miss (which has
    // no invented timestamp) and the measured unpitched strike on beat 7.
    h.get_by_label(tr("Recent runs for this track", "Sessões recentes desta faixa")).click_accesskit();
    h.run_steps(4);
    let run_header = if strict { tr("Run 1 · 1/5 hits", "Sessão 1 · 1/5 acertos") } else { tr("Run 1 · 4/5 hits", "Sessão 1 · 4/5 acertos") };
    h.get_by_label(run_header).click_accesskit();
    h.run_steps(4);
    h.get_by_label_contains(tr("(pitch): miss", "(altura): erro"));
    h.get_by_label_contains(tr("(rhythm only): +", "(só ritmo): +"));
    // Saved detail carries the historical goal, not the current setting.
    assert_eq!(h.query_all_by_label_contains(tr(" · outside ±40 ms", " · fora de ±40 ms")).count(), outside);
    h.get_by_label_contains(tr("Last 5 of 5 attempts", "Últimas 5 de 5 tentativas")).scroll_to_me();
    h.run_steps(4);
    super::save(&mut h, dir, &format!("{name}_history"));

    if strict {
        h.get_by_label(tr("Timing misses only", "Só erros de tempo")).click_accesskit();
        h.run_steps(3);
        h.get_by_label_contains(tr("Showing 3 of 3 timing misses", "Mostrando 3 de 3 erros de tempo")).scroll_to_me();
        h.run_steps(3);
        assert!(h.query_by_label_contains(tr("(pitch): miss", "(altura): erro")).is_none(), "an unheard pick is not a measured timing miss");
        assert_eq!(h.query_all_by_label_contains(tr(" · outside ±40 ms", " · fora de ±40 ms")).count(), 3);
        assert_eq!(h.query_all_by_label_contains(tr(" · voice 1 · ", " · voz 1 · ")).count(), 3);
        h.get_by_label(run_header); // Filtering details never changes the 1/5 score.
        super::save(&mut h, dir, &format!("{name}_misses"));
        h.get_by_label(tr("Timing misses only", "Só erros de tempo")).click_accesskit();
        h.run_steps(3);
        h.get_by_label_contains(tr("Last 5 of 5 attempts", "Últimas 5 de 5 tentativas"));
    }
    if name == "practice_timing_dark" {
        // Quitting during playback (without pausing) must keep the judged
        // part of the second take, not duplicate or lose the first one.
        player.play();
        play_input(&mut h, &di[..rate as usize]);
        assert!(player.status().playing());
        eframe::App::on_exit(h.state_mut(), None);
        let saved = guitar_core::shared::settings::load_settings();
        assert_eq!(saved.practice_log[&tab.display().to_string()].runs, 2);
    }
}

pub(super) fn shots(dir: &Path, scratch: &Path, filter: &str) {
    let tab = std::cell::LazyCell::new(|| write_tab(scratch));
    for (name, size, theme) in [
        ("practice_timing_dark", super::WIDE, ThemePref::Dark),
        ("practice_timing_light", super::WIDE, ThemePref::Light),
        ("practice_timing_phone_dark", super::PHONE, ThemePref::Dark),
        ("practice_timing_phone_light", super::PHONE, ThemePref::Light),
        ("practice_timing_goal_dark", super::WIDE, ThemePref::Dark),
        ("practice_timing_goal_light", super::WIDE, ThemePref::Light),
        ("practice_timing_goal_phone_dark", super::PHONE, ThemePref::Dark),
        ("practice_timing_goal_phone_light", super::PHONE, ThemePref::Light),
    ] {
        if name.contains(filter) {
            shot(dir, &tab, name, size, theme);
        }
    }
}
