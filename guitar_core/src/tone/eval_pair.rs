//! Paired comparison of two completed `eval_tone` dumps. Set `GVA_TONE_BASE`
//! to the baseline dump and `GVA_TONE_DUMP` to the candidate dump, then run
//! `cargo test --release --workspace --exclude guitar_android eval_tone_pair -- --ignored --nocapture`.
//! Checks case keys, excerpt positions and target waveforms before scoring.
//! The original dB referee decides wins. The A-weighted magnitude distance is
//! a secondary diagnostic of audible energy, **not** a listening-test score.

use super::{eval_cabinet::read_dump, features::plain_distance, matching};
use crate::backend::offline::RENDER_RATE;
use rustfft::{FftPlanner, num_complex::Complex32};
use std::{collections::BTreeMap, ffi::OsString, path::Path};

/// Linear A-weighting (the common 1 kHz gain factor cancels in the normalization).
fn a_weight(hz: f64) -> f64 {
    let f = hz * hz;
    let high = 12_194.0_f64.powi(2);
    high * f * f
        / ((f + 20.6_f64.powi(2))
            * (f + high)
            * ((f + 107.7_f64.powi(2)) * (f + 737.9_f64.powi(2))).sqrt())
}

/// L2 distance of unit-energy A-weighted STFT magnitudes, averaged over
/// Hann FFT sizes 512/2048/8192, hop N/4, 60 Hz–16 kHz. Emphasizes errors
/// in louder partials rather than giving all bands equal weight in dB.
fn audible_distance(target: &[f32], render: &[f32]) -> f64 {
    assert_eq!(target.len(), render.len());
    let mut planner = FftPlanner::<f32>::new();
    let (mut total, mut resolutions) = (0.0, 0);
    for n in [512, 2048, 8192] {
        if target.len() < n {
            continue;
        }
        let fft = planner.plan_fft_forward(n);
        let window: Vec<_> = (0..n)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
            .collect();
        let weights: Vec<_> = (1..=n / 2)
            .filter_map(|k| {
                let f = k as f64 * f64::from(RENDER_RATE) / n as f64;
                (60.0..=16_000.0)
                    .contains(&f)
                    .then(|| (k, a_weight(f).powi(2)))
            })
            .collect();
        let mut x = vec![Complex32::default(); n];
        let mut y = x.clone();
        let (mut xx, mut yy, mut xy) = (0.0, 0.0, 0.0);
        for t in (0..=target.len() - n).step_by(n / 4) {
            for i in 0..n {
                x[i] = Complex32::new(window[i] * target[t + i], 0.0);
                y[i] = Complex32::new(window[i] * render[t + i], 0.0);
            }
            fft.process(&mut x);
            fft.process(&mut y);
            for &(k, w) in &weights {
                let a = f64::from(x[k].norm());
                let b = f64::from(y[k].norm());
                xx += w * a * a;
                yy += w * b * b;
                xy += w * a * b;
            }
        }
        total += if xx == 0.0 || yy == 0.0 {
            f64::from(xx != yy)
        } else {
            (2.0 - 2.0 * (xy / (xx * yy).sqrt()).clamp(0.0, 1.0)).sqrt()
        };
        resolutions += 1;
    }
    assert!(resolutions > 0, "no complete frame to compare");
    total / f64::from(resolutions)
}

fn cases(dir: &Path) -> Vec<OsString> {
    let mut keys: Vec<_> = dir
        .read_dir()
        .unwrap()
        .map(Result::unwrap)
        .filter(|p| p.path().join("match.json").is_file())
        .map(|p| p.file_name())
        .collect();
    keys.sort();
    assert!(!keys.is_empty(), "no completed cases in {}", dir.display());
    keys
}

#[derive(serde::Deserialize)]
struct Fit {
    excerpt: [usize; 2],
    eq_db: Vec<f32>,
    eq_hz: Vec<f32>,
}

fn estimated(dir: &Path) -> ([usize; 2], Vec<f32>) {
    let f: Fit = serde_json::from_slice(&std::fs::read(dir.join("match.json")).unwrap()).unwrap();
    let ir = matching::ir_from_eq(&f.eq_db, &f.eq_hz, RENDER_RATE);
    (
        f.excerpt,
        matching::convolve(&read_dump(&dir.join("player.wav")), &ir),
    )
}

#[test]
#[ignore]
fn eval_tone_pair() {
    let (Some(base), Some(new)) = (
        std::env::var_os("GVA_TONE_BASE"),
        std::env::var_os("GVA_TONE_DUMP"),
    ) else {
        eprintln!("set GVA_TONE_BASE and GVA_TONE_DUMP to completed eval_tone dumps");
        return;
    };
    let (base, new) = (Path::new(&base), Path::new(&new));
    let keys = cases(base);
    assert_eq!(keys, cases(new), "unpaired case sets");
    let mut groups = BTreeMap::<String, Vec<([f32; 2], [f64; 2])>>::new();
    for key in keys {
        let old = base.join(&key);
        let new = new.join(&key);
        let (a, x) = estimated(&old);
        let (b, y) = estimated(&new);
        assert_eq!(a, b, "unpaired excerpt for {key:?}");
        let truth = read_dump(&old.join("truth.wav"));
        // Compare without dumping audio samples in an assertion failure.
        assert!(
            truth == read_dump(&new.join("truth.wav")),
            "unpaired scoring target: {key:?}"
        );
        assert!(
            read_dump(&old.join("seen.wav")) == read_dump(&new.join("seen.wav")),
            "unpaired fitting target: {key:?}"
        );
        let primary = [&x, &y].map(|r| plain_distance(&truth, r, RENDER_RATE));
        let secondary = [&x, &y].map(|r| audible_distance(&truth, r));
        let case = key.to_str().unwrap();
        let (_, group) = case.rsplit_once('_').expect("<item>_<group>");
        eprintln!(
            "pair {case}: dB {:.5} -> {:.5}; weighted {:.5} -> {:.5}",
            primary[0], primary[1], secondary[0], secondary[1]
        );
        groups
            .entry(group.to_owned())
            .or_default()
            .push((primary, secondary));
    }
    for (g, pairs) in groups {
        let n = pairs.len();
        let db = [0, 1].map(|i| pairs.iter().map(|(v, _)| f64::from(v[i])).sum::<f64>() / n as f64);
        let w = [0, 1].map(|i| pairs.iter().map(|(_, v)| v[i]).sum::<f64>() / n as f64);
        let wins = pairs.iter().filter(|(v, _)| v[1] < v[0]).count();
        let ww = pairs.iter().filter(|(_, v)| v[1] < v[0]).count();
        eprintln!(
            "paired {g}: dB {:.3} -> {:.3} ({wins}/{n}); weighted {:.4} -> {:.4} ({ww}/{n})",
            db[0], db[1], w[0], w[1]
        );
    }
}

#[test]
fn secondary_distance_ignores_gain_and_weights_the_audible_midband() {
    let tone = |f: f32| {
        (0..24_000)
            .map(|i| (std::f32::consts::TAU * f * i as f32 / RENDER_RATE as f32).sin())
            .collect::<Vec<_>>()
    };
    let dry = tone(2000.0);
    let mix = |f| {
        dry.iter()
            .zip(tone(f))
            .map(|(a, b)| a + b)
            .collect::<Vec<_>>()
    };
    assert!(audible_distance(&dry, &dry.iter().map(|x| -3.0 * x).collect::<Vec<_>>()) < 1e-5);
    let bass = audible_distance(&dry, &mix(94.0));
    let mid = audible_distance(&dry, &mix(1000.0));
    assert!(bass > 0.0 && mid > 3.0 * bass, "bass {bass}, mid {mid}");
    let silence = vec![0.0; dry.len()];
    assert_eq!(audible_distance(&dry, &silence), 1.0);
    assert_eq!(audible_distance(&silence, &silence), 0.0);
}
