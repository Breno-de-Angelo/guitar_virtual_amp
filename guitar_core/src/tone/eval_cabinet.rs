//! Playback companion to `eval_tone`. First run that benchmark with
//! `GVA_TONE_DUMP=<dir>`, then, with the same variable set:
//!
//! ```text
//! cargo test --release --workspace --exclude guitar_android eval_saved_cabinet -- --ignored --nocapture
//! ```
//! The cache contains the true DI *after* the chosen pedals, before the
//! match. Replay that exact i16 signal through the live Cabinet twice:
//! with the original, untrimmed IR and with the IR `save_presets` writes.
//! Remove only the Cabinet's measured block latency. Score both against
//! the original clean reference with the unchanged `plain_distance`. This
//! isolates file export and i16 playback; it isn't a new search metric.

use super::{features::plain_distance, matching};
use crate::backend::{offline::RENDER_RATE, pedals::pedal::PedalChain};
use crate::shared::pedals::{CabinetParams, PedalDescription};
use std::collections::BTreeMap;
use std::path::Path;

pub(super) fn read_dump(path: &Path) -> Vec<f32> {
    let reader = hound::WavReader::open(path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let spec = reader.spec();
    assert_eq!((spec.channels, spec.sample_rate), (1, RENDER_RATE));
    reader
        .into_samples::<f32>()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn play(path: &Path, input: &[i16], latency: usize) -> Vec<f32> {
    let mut cab = PedalChain::from_description(vec![
        PedalDescription::Cabinet(CabinetParams {
            ir_path: Some(path.to_string_lossy().into_owned()),
            mix: 1.0,
            source: None,
        })
        .into(),
    ]);
    let mut signal = input.to_vec();
    signal.resize(input.len() + latency, 0);
    for block in signal.chunks_mut(256) {
        cab.process_block(block);
    }
    signal[latency..]
        .iter()
        .map(|&v| f32::from(v) / 32768.0)
        .collect()
}

#[derive(serde::Deserialize)]
struct Match {
    eq_db: Vec<f32>,
    eq_hz: Vec<f32>,
}

#[derive(Default)]
struct Group {
    items: usize,
    wins: usize,
    float: f64,
    old: f64,
    saved: f64,
    old_rails: f64,
    saved_rails: f64,
}

#[test]
#[ignore]
fn eval_saved_cabinet() {
    let Some(dump) = std::env::var_os("GVA_TONE_DUMP") else {
        eprintln!("set GVA_TONE_DUMP to a completed eval_tone dump");
        return;
    };
    let mut dirs: Vec<_> = std::fs::read_dir(dump)
        .unwrap()
        .map(|d| d.unwrap().path())
        .filter(|d| d.join("match.json").is_file())
        .collect();
    dirs.sort();
    assert!(!dirs.is_empty(), "no match.json in dump case directories");

    // Reserve our own temporary filename without overwriting anyone's IR.
    let path = std::env::temp_dir().join(format!("gva_live_match_{}.wav", std::process::id()));
    std::fs::File::create_new(&path).unwrap();
    matching::write_ir(&path, &[1.0], RENDER_RATE).unwrap();
    let mut impulse = vec![0; 4096];
    impulse[0] = 16384;
    let latency = play(&path, &impulse, 0)
        .iter()
        .position(|v| *v > 0.4)
        .unwrap();
    let rail_pct = |x: &[f32]| {
        100.0
            * x.iter()
                .filter(|&&v| v <= -1.0 || v >= 32767.0 / 32768.0)
                .count() as f64
            / x.len() as f64
    };
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for dir in dirs {
        let case = dir.file_name().unwrap().to_string_lossy();
        let (_, group) = case.rsplit_once('_').expect("<item>_<group>");
        let m: Match =
            serde_json::from_slice(&std::fs::read(dir.join("match.json")).unwrap()).unwrap();
        let truth = read_dump(&dir.join("truth.wav"));
        let player = read_dump(&dir.join("player.wav"));
        assert!(!player.is_empty() && player.len() == truth.len(), "{case}");
        let input: Vec<i16> = player
            .iter()
            .map(|v| (v * 32768.0).round() as i16)
            .collect();
        let ir = matching::ir_from_eq(&m.eq_db, &m.eq_hz, RENDER_RATE);
        let model = matching::convolve(&player, &ir);
        matching::write_ir(&path, &ir, RENDER_RATE).unwrap();
        let old = play(&path, &input, latency);
        matching::write_cabinet_match(&path, ir, RENDER_RATE).unwrap();
        let saved = play(&path, &input, latency);
        let old_score = plain_distance(&truth, &old, RENDER_RATE);
        let score = plain_distance(&truth, &saved, RENDER_RATE);
        let g = groups.entry(group.to_owned()).or_default();
        g.items += 1;
        g.wins += usize::from(score < old_score);
        g.old += f64::from(old_score);
        g.saved += f64::from(score);
        g.float += f64::from(plain_distance(&truth, &model, RENDER_RATE));
        g.old_rails += rail_pct(&old);
        g.saved_rails += rail_pct(&saved);
    }
    std::fs::remove_file(path).unwrap();
    eprintln!(
        "Saved Cabinet (latency {latency} samples), dB against clean target; rails = mean % per item:"
    );
    for (name, g) in groups {
        let n = g.items as f64;
        eprintln!(
            "{name}: float {:.3}, old i16 {:.3}, saved i16 {:.3}; wins {}/{}; rails {:.3}% -> {:.3}%",
            g.float / n,
            g.old / n,
            g.saved / n,
            g.wins,
            g.items,
            g.old_rails / n,
            g.saved_rails / n
        );
    }
}
