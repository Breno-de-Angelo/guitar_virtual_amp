//! Drum hits from the separated drum stem: kick, snare and hi-hat, the
//! three instruments drum transcription is usually scored on (Wu et al.,
//! "A review of automatic drum transcription", IEEE/ACM TASLP 2018).
//!
//! NMF with fixed bases (Dittmar and Gärtner, "Real-time transcription and
//! separation of drum recordings based on NMF decomposition", DAFx 2014):
//! the stem's magnitude spectrogram on a log-frequency axis is factored
//! into three spectral templates, learned on isolated kick, snare and
//! hi-hat tracks (`drums_templates.rs`), times their activations over
//! time. Hits are peaks of each activation's rise above an adaptive
//! threshold ([`PEAKS`]). Toms, cymbals and percussion end up in whichever
//! template they resemble; this is a baseline, not a learned model.
//!
//! `eval_drums` (MoisesDB, BS-RoFormer SW drum stems of 60 s windows,
//! onsets of the isolated close-mic tracks as the truth, 50 ms): on the
//! 111 test songs, F1 kick 0.795 (P 0.86, R 0.74), snare 0.784 (P 0.76,
//! R 0.81), hi-hat 0.587 (P 0.50, R 0.70; overheads and rides make
//! hi-hat-like hits the hi-hat mic doesn't have).

use std::sync::atomic::{AtomicBool, Ordering};

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

use super::basic_pitch::NoteEstimate;

#[path = "drums_templates.rs"]
mod templates;

/// General MIDI keys of the three drums.
pub const KICK: u8 = 36;
pub const SNARE: u8 = 38;
pub const HI_HAT: u8 = 42;
const KEYS: [u8; 3] = [KICK, SNARE, HI_HAT];

const HOP_SECS: f64 = 0.01;
const WINDOW_SECS: f64 = 0.046;
const LOW_HZ: f64 = 30.0;
const HIGH_HZ: f64 = 16_000.0;
const BANDS_PER_OCTAVE: f64 = 12.0;
const ITERATIONS: usize = 30;
/// Peaks must be the largest within this many frames either side...
const PEAK_HALF_WIDTH: usize = 3;
/// ...and above [`PeakParams::local_factor`] times the activation's mean
/// over this many frames either side.
const LOCAL_HALF_WIDTH: usize = 50;

/// Peak picking for one drum's activation.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PeakParams {
    /// Share of the activation's 99th percentile a hit must reach.
    min_peak: f32,
    /// Times the local mean a hit must reach.
    local_factor: f32,
}

/// Kick, snare and hi-hat, picked on the train half of `eval_drums`.
const PEAKS: [PeakParams; 3] = [
    PeakParams { min_peak: 0.3, local_factor: 2.0 },
    PeakParams { min_peak: 0.6, local_factor: 4.0 },
    PeakParams { min_peak: 0.04, local_factor: 3.0 },
];
/// How the templates adapt: pulled back towards the learned ones by
/// `(1 - iteration / ITERATIONS)^ADAPT`, or kept fixed with 0. Fixed won
/// on every drum in `eval_drums` (test songs, F1 kick/snare/hi-hat:
/// fixed 0.795/0.784/0.587, adapting with exponent 4 0.741/0.586/0.583).
const ADAPT: i32 = 0;
/// Shortest gap between two hits of one drum.
const MIN_GAP_SECS: f64 = 0.05;
/// Written length of a hit.
const HIT_SECS: f64 = 0.1;
/// Fewer hits than this means the stem holds no drum part.
pub const MIN_HITS: usize = 20;

/// Centre frequencies of the log-frequency bands.
fn band_centres(nyquist: f64) -> Vec<f64> {
    let high = HIGH_HZ.min(nyquist * 0.95);
    let count = ((high / LOW_HZ).log2() * BANDS_PER_OCTAVE).floor() as usize + 1;
    (0..count).map(|k| LOW_HZ * 2f64.powf(k as f64 / BANDS_PER_OCTAVE)).collect()
}

/// Magnitude spectrogram on the log-frequency bands: `[frame][band]`.
fn spectrogram(samples: &[f32], rate: u32) -> (Vec<Vec<f32>>, Vec<f64>) {
    let hop = ((HOP_SECS * rate as f64).round() as usize).max(1);
    let size = ((WINDOW_SECS * rate as f64) as usize).next_power_of_two().max(64);
    let centres = band_centres(rate as f64 / 2.0);
    let bin_hz = rate as f64 / size as f64;
    // Each FFT bin goes to its nearest band (by log frequency); bands
    // narrower than a bin take the nearest bin instead.
    let bins = size / 2 + 1;
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); centres.len()];
    for b in 1..bins {
        let hz = b as f64 * bin_hz;
        if hz < LOW_HZ / 2f64.powf(0.5 / BANDS_PER_OCTAVE) || hz > *centres.last().unwrap() * 1.03 {
            continue;
        }
        let k = ((hz / LOW_HZ).log2() * BANDS_PER_OCTAVE).round().clamp(0.0, centres.len() as f64 - 1.0) as usize;
        members[k].push(b);
    }
    for (k, m) in members.iter_mut().enumerate() {
        if m.is_empty() {
            m.push(((centres[k] / bin_hz).round() as usize).clamp(1, bins - 1));
        }
    }
    let window: Vec<f32> = (0..size)
        .map(|i| (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / size as f64).cos()) as f32)
        .collect();
    let fft = FftPlanner::new().plan_fft_forward(size);
    let mut buf = vec![Complex::new(0f32, 0f32); size];
    let frames = samples.len() / hop + 1;
    let mut out = Vec::with_capacity(frames);
    for f in 0..frames {
        let centre = f * hop;
        for (i, slot) in buf.iter_mut().enumerate() {
            let j = (centre + i) as isize - (size / 2) as isize;
            let v = if j >= 0 { samples.get(j as usize).copied().unwrap_or(0.0) } else { 0.0 };
            *slot = Complex::new(v * window[i], 0.0);
        }
        fft.process(&mut buf);
        out.push(
            members
                .iter()
                .map(|m| m.iter().map(|&b| buf[b].norm()).sum::<f32>() / m.len() as f32)
                .collect(),
        );
    }
    (out, centres)
}

/// Starting spectra of kick, snare and hi-hat over the bands: the learned
/// templates ([`templates`]), cut to the bands this sample rate has.
fn prototypes(centres: &[f64]) -> [Vec<f32>; 3] {
    let n = centres.len().min(templates::BANDS);
    templates::TEMPLATES.map(|t| normalise(t[..n].iter().map(|v| v + 1e-5).collect()))
}

fn normalise(mut v: Vec<f32>) -> Vec<f32> {
    let s: f32 = v.iter().sum::<f32>().max(1e-12);
    v.iter_mut().for_each(|x| *x /= s);
    v
}

/// Semi-adaptive NMF with the Kullback-Leibler divergence: returns the
/// activations `[component][frame]`.
fn factorise(v: &[Vec<f32>], w0: &[Vec<f32>; 3], adapt: i32, cancel: &AtomicBool) -> Option<Vec<Vec<f32>>> {
    let frames = v.len();
    let bands = w0[0].len();
    let mut w: Vec<Vec<f32>> = w0.to_vec();
    let mean = v.iter().flatten().sum::<f32>() / (frames * bands).max(1) as f32;
    let mut h = vec![vec![mean.max(1e-6); frames]; 3];
    let eps = 1e-9f32;
    let mut ratio = vec![vec![0f32; bands]; frames];
    for it in 0..ITERATIONS {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        // V / (WH)
        for t in 0..frames {
            for f in 0..bands {
                let approx = (0..3).map(|c| w[c][f] * h[c][t]).sum::<f32>() + eps;
                ratio[t][f] = v[t][f] / approx;
            }
        }
        // H <- H * (W^T (V/WH)) / (W^T 1); columns of W sum to 1.
        for c in 0..3 {
            for t in 0..frames {
                let num: f32 = (0..bands).map(|f| w[c][f] * ratio[t][f]).sum();
                h[c][t] *= num;
            }
        }
        // W <- W * ((V/WH) H^T) / (1 H^T), then pulled towards the prototype.
        for t in 0..frames {
            for f in 0..bands {
                let approx = (0..3).map(|c| w[c][f] * h[c][t]).sum::<f32>() + eps;
                ratio[t][f] = v[t][f] / approx;
            }
        }
        let pull = if adapt == 0 { 1.0 } else { (1.0 - it as f32 / ITERATIONS as f32).powi(adapt) };
        for c in 0..3 {
            let total: f32 = h[c].iter().sum::<f32>() + eps;
            let updated: Vec<f32> = (0..bands)
                .map(|f| w[c][f] * (0..frames).map(|t| ratio[t][f] * h[c][t]).sum::<f32>() / total)
                .collect();
            let updated = normalise(updated);
            w[c] = normalise((0..bands).map(|f| pull * w0[c][f] + (1.0 - pull) * updated[f]).collect());
        }
    }
    Some(h)
}

fn percentile(x: &[f32], q: f64) -> f32 {
    let mut v: Vec<f32> = x.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    v.get(((v.len() as f64 - 1.0) * q).round() as usize).copied().unwrap_or(0.0)
}

/// Peaks of one activation: `(frame, strength 0..1)`.
fn peaks(h: &[f32], min_gap: usize, params: &PeakParams) -> Vec<(usize, f32)> {
    let top = percentile(h, 0.99).max(1e-12);
    // Running sums for the local mean.
    let mut sums = vec![0f64; h.len() + 1];
    for (i, v) in h.iter().enumerate() {
        sums[i + 1] = sums[i] + *v as f64;
    }
    let mut out: Vec<(usize, f32)> = Vec::new();
    for t in 0..h.len() {
        let v = h[t];
        if v < params.min_peak * top {
            continue;
        }
        let (a, b) = (t.saturating_sub(PEAK_HALF_WIDTH), (t + PEAK_HALF_WIDTH + 1).min(h.len()));
        if h[a..b].iter().any(|&x| x > v) || h[a..t].contains(&v) {
            continue;
        }
        let (a, b) = (t.saturating_sub(LOCAL_HALF_WIDTH), (t + LOCAL_HALF_WIDTH + 1).min(h.len()));
        let local = ((sums[b] - sums[a]) / (b - a) as f64) as f32;
        if v < params.local_factor * local {
            continue;
        }
        if let Some(last) = out.last_mut()
            && t - last.0 < min_gap
        {
            if v > last.1 * top {
                *last = (t, (v / top).min(1.0));
            }
            continue;
        }
        out.push((t, (v / top).min(1.0)));
    }
    out
}

/// Kick, snare and hi-hat hits of a drum stem, as notes whose pitch is the
/// GM drum key ([`KICK`], [`SNARE`], [`HI_HAT`]). `None` when cancelled.
pub fn transcribe(samples: &[f32], rate: u32, cancel: &AtomicBool) -> Option<Vec<NoteEstimate>> {
    let (rises, hop) = onset_strength(samples, rate, ADAPT, cancel)?;
    Some(hits(&rises, hop, &PEAKS))
}

/// The rise of each drum's activation (its onset strength) and the frame
/// hop in seconds.
fn onset_strength(samples: &[f32], rate: u32, adapt: i32, cancel: &AtomicBool) -> Option<(Vec<Vec<f32>>, f64)> {
    let peak = samples.iter().fold(0f32, |m, v| m.max(v.abs()));
    if rate == 0 || peak < 1e-4 {
        return Some((vec![Vec::new(); 3], HOP_SECS));
    }
    let (v, centres) = spectrogram(samples, rate);
    let h = factorise(&v, &prototypes(&centres), adapt, cancel)?;
    let hop = (HOP_SECS * rate as f64).round() / rate as f64;
    // Peaks of the activation's rise: the onset, not the maximum, which
    // comes up to half a window later for low drums.
    let rises = h
        .iter()
        .map(|a| (0..a.len()).map(|t| if t == 0 { 0.0 } else { (a[t] - a[t - 1]).max(0.0) }).collect())
        .collect();
    Some((rises, hop))
}

fn hits(rises: &[Vec<f32>], hop: f64, params: &[PeakParams; 3]) -> Vec<NoteEstimate> {
    let min_gap = (MIN_GAP_SECS / hop).round() as usize;
    let mut notes: Vec<NoteEstimate> = rises
        .iter()
        .zip(KEYS)
        .zip(params)
        .flat_map(|((act, key), p)| {
            peaks(act, min_gap, p).into_iter().map(move |(t, strength)| NoteEstimate {
                start: t as f64 * hop,
                end: t as f64 * hop + HIT_SECS,
                pitch: key,
                amplitude: strength,
            })
        })
        .collect();
    notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;

    /// Deterministic noise in -1..1.
    fn noise(n: usize, seed: u32) -> Vec<f32> {
        let mut s = seed.max(1);
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s as f32 / u32::MAX as f32 * 2.0 - 1.0
            })
            .collect()
    }

    fn add_kick(out: &mut [f32], at: usize) {
        let mut phase = 0f32;
        for i in 0..(0.3 * RATE as f32) as usize {
            let t = i as f32 / RATE as f32;
            let hz = 50.0 + 70.0 * (-t * 30.0).exp();
            phase += std::f32::consts::TAU * hz / RATE as f32;
            if let Some(o) = out.get_mut(at + i) {
                *o += 0.9 * phase.sin() * (-t * 12.0).exp();
            }
        }
    }

    fn add_snare(out: &mut [f32], at: usize, seed: u32) {
        let n = noise((0.2 * RATE as f32) as usize, seed);
        let mut lp = 0f32;
        for (i, x) in n.iter().enumerate() {
            let t = i as f32 / RATE as f32;
            lp += 0.35 * (x - lp);
            let body = (std::f32::consts::TAU * 190.0 * t).sin() * (-t * 25.0).exp();
            if let Some(o) = out.get_mut(at + i) {
                *o += 0.5 * body + 0.5 * lp * (-t * 18.0).exp();
            }
        }
    }

    fn add_hat(out: &mut [f32], at: usize, seed: u32) {
        let n = noise((0.06 * RATE as f32) as usize, seed);
        let mut prev = 0f32;
        for (i, x) in n.iter().enumerate() {
            let t = i as f32 / RATE as f32;
            // First difference: a crude high-pass.
            let hp = x - prev;
            prev = *x;
            if let Some(o) = out.get_mut(at + i) {
                *o += 0.25 * hp * (-t * 60.0).exp();
            }
        }
    }

    /// F1 of `found` against `truth` (seconds), within `tol`.
    fn f1(found: &[f64], truth: &[f64], tol: f64) -> f64 {
        let mut used = vec![false; found.len()];
        let mut hits = 0;
        for t in truth {
            if let Some(k) = (0..found.len()).find(|&k| !used[k] && (found[k] - t).abs() <= tol) {
                used[k] = true;
                hits += 1;
            }
        }
        2.0 * hits as f64 / (found.len() + truth.len()).max(1) as f64
    }

    #[test]
    fn rock_beat_kick_snare_and_hats() {
        // 120 BPM, 8 bars: kick on 1 and 3 (and the "and" of 3 in odd
        // bars), snare on 2 and 4, closed hats on eighths.
        let beat = 0.5;
        let bars = 8;
        let mut out = vec![0f32; ((bars as f64 * 4.0 * beat + 1.0) * RATE as f64) as usize];
        let (mut kicks, mut snares, mut hats) = (Vec::new(), Vec::new(), Vec::new());
        for bar in 0..bars {
            let b0 = 0.25 + bar as f64 * 4.0 * beat;
            let mut k = vec![b0, b0 + 2.0 * beat];
            if bar % 2 == 1 {
                k.push(b0 + 2.5 * beat);
            }
            kicks.extend(k);
            snares.extend([b0 + beat, b0 + 3.0 * beat]);
            hats.extend((0..8).map(|e| b0 + e as f64 * beat / 2.0));
        }
        let sample = |t: f64| (t * RATE as f64) as usize;
        for (i, t) in kicks.iter().enumerate() {
            let _ = i;
            add_kick(&mut out, sample(*t));
        }
        for (i, t) in snares.iter().enumerate() {
            add_snare(&mut out, sample(*t), 7 + i as u32);
        }
        for (i, t) in hats.iter().enumerate() {
            add_hat(&mut out, sample(*t), 1000 + i as u32);
        }
        let notes = transcribe(&out, RATE, &AtomicBool::new(false)).unwrap();
        let of = |key: u8| notes.iter().filter(|n| n.pitch == key).map(|n| n.start).collect::<Vec<_>>();
        let scores = [f1(&of(KICK), &kicks, 0.03), f1(&of(SNARE), &snares, 0.03), f1(&of(HI_HAT), &hats, 0.03)];
        assert!(scores.iter().all(|s| *s >= 0.9), "kick/snare/hat F1 {scores:?}");
    }

    /// Benchmark on separated drum stems against onsets found on isolated
    /// close-mic tracks (MoisesDB, `GVA_DRUMS_MANIFEST`: a TSV with
    /// columns stem, kick, snare, hihat (onset files in seconds or `-`),
    /// split (train/test), song). Prints precision/recall/F1 per drum at
    /// 50 ms, the usual tolerance, for the app's settings; with
    /// `GVA_DRUMS_FIT=1` it also picks the peak settings per drum and the
    /// template adaptation on the train songs and scores them on the test
    /// songs.
    #[test]
    #[ignore]
    fn eval_drums() {
        let Ok(manifest) = std::env::var("GVA_DRUMS_MANIFEST") else {
            eprintln!("set GVA_DRUMS_MANIFEST");
            return;
        };
        let fit = std::env::var("GVA_DRUMS_FIT").is_ok_and(|v| v == "1");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let read = |p: &str| -> Option<Vec<f64>> {
            (p != "-").then(|| std::fs::read_to_string(p).unwrap().lines().filter_map(|l| l.trim().parse().ok()).collect())
        };
        struct Song {
            train: bool,
            truth: [Option<Vec<f64>>; 3],
            /// Onset strength per adaptation setting.
            rises: Vec<(Vec<Vec<f32>>, f64)>,
        }
        let adapts: Vec<i32> = vec![ADAPT];
        let mut songs = Vec::new();
        for line in text.lines().skip(1) {
            let cols: Vec<&str> = line.split('\t').collect();
            let audio = crate::backend::audio_file::decode_file(std::path::Path::new(cols[0])).unwrap();
            let rises = adapts
                .iter()
                .map(|&a| onset_strength(&audio.samples, audio.sample_rate, a, &AtomicBool::new(false)).unwrap())
                .collect();
            songs.push(Song { train: cols[4] == "train", truth: [read(cols[1]), read(cols[2]), read(cols[3])], rises });
        }
        // (true positives, found, truth) of drum `k` over `songs`.
        let score = |k: usize, a: usize, p: &PeakParams, train: Option<bool>| {
            let mut t = (0usize, 0usize, 0usize);
            for s in songs.iter().filter(|s| train.is_none_or(|w| s.train == w)) {
                let Some(truth) = &s.truth[k] else { continue };
                let (rises, hop) = &s.rises[a];
                let min_gap = (MIN_GAP_SECS / hop).round() as usize;
                let found: Vec<f64> = peaks(&rises[k], min_gap, p).iter().map(|(f, _)| *f as f64 * hop).collect();
                let mut used = vec![false; found.len()];
                for x in truth {
                    if let Some(j) = (0..found.len()).find(|&j| !used[j] && (found[j] - x).abs() <= 0.05) {
                        used[j] = true;
                        t.0 += 1;
                    }
                }
                t.1 += found.len();
                t.2 += truth.len();
            }
            t
        };
        let f1 = |(tp, found, truth): (usize, usize, usize)| 2.0 * tp as f64 / (found + truth).max(1) as f64;
        let line = |name: &str, t: (usize, usize, usize)| {
            let p = t.0 as f64 / t.1.max(1) as f64;
            let r = t.0 as f64 / t.2.max(1) as f64;
            format!("{name:7} P {p:.3} R {r:.3} F1 {:.3}  ({} of {}, {} found)", f1(t), t.0, t.2, t.1)
        };
        let names = ["kick", "snare", "hi-hat"];
        eprintln!("{} songs ({} train)", songs.len(), songs.iter().filter(|s| s.train).count());
        for split in [Some(true), Some(false)] {
            eprintln!("app settings, {} songs:", if split == Some(true) { "train" } else { "test" });
            for k in 0..3 {
                eprintln!("  {}", line(names[k], score(k, 0, &PEAKS[k], split)));
            }
        }
        if !fit {
            return;
        }
        let mins = [0.01, 0.02, 0.03, 0.04, 0.06, 0.09, 0.12, 0.16, 0.2, 0.25, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8];
        let locals = [1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0];
        for (a, adapt) in adapts.iter().enumerate() {
            eprintln!("adapt {adapt}: best on train, scored on test");
            for (k, name) in names.iter().enumerate() {
                let best = mins
                    .iter()
                    .flat_map(|&m| locals.iter().map(move |&l| PeakParams { min_peak: m, local_factor: l }))
                    .max_by(|x, y| f1(score(k, a, x, Some(true))).total_cmp(&f1(score(k, a, y, Some(true)))))
                    .unwrap();
                eprintln!("  {} {best:?}", line(name, score(k, a, &best, Some(false))));
            }
        }
    }

    #[test]
    fn silence_has_no_hits() {
        let notes = transcribe(&vec![0f32; RATE as usize * 5], RATE, &AtomicBool::new(false)).unwrap();
        assert!(notes.len() < MIN_HITS, "{} hits", notes.len());
    }
}
