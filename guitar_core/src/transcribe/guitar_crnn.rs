//! Guitar-specific note transcription with the high-resolution CRNN of
//! Kong et al. ("High-resolution Piano Transcription with Pedals by
//! Regressing Onset and Offset Times", 2021), fine-tuned for guitar by Riley
//! et al. on the GAPS dataset ("GAPS: A Large and Diverse Classical Guitar
//! Dataset and Benchmark Transcription Model", ISMIR 2024; weights MIT,
//! `xavriley/midi-transcription-models` on Hugging Face). Zero-shot on
//! GuitarSet it reaches ~88% note F1 (50 ms), against ~66% for Basic Pitch
//! on unseen guitar data.
//!
//! The model is too big to bundle (~99 MB): `scripts/install_transcription_models.sh`
//! downloads the PyTorch checkpoint and exports it to ONNX (log-mel front
//! end included) at [`default_model_path`]. When it isn't there, the
//! pipeline falls back to Basic Pitch.
//!
//! The model reads 10 s windows of 16 kHz audio and returns, at 100 frames
//! per second and for 88 pitches, onset and offset *regression* curves
//! (peaks mark the exact event time, with sub-frame precision), frame
//! activity and velocity. Notes are read from them as in the reference
//! `RegressionPostProcessor`.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};

use tract_onnx::prelude::*;

use super::basic_pitch::NoteEstimate;
use crate::shared::paths::app_data_dir;

pub const SAMPLE_RATE: u32 = 16_000;
const SEGMENT: usize = 10 * SAMPLE_RATE as usize;
/// Frames per segment (`center = true` adds one at the end).
const SEGMENT_FRAMES: usize = 1001;
pub const FRAME_RATE: f64 = 100.0;
/// Frames dropped at each inner window edge, where the recurrent layers see
/// little context: 1 s, so 8 s are kept per 10 s window. (The reference
/// code keeps 5 s; this runs 40% fewer windows with the same GuitarSet F1.)
const MARGIN_FRAMES: usize = 100;
/// Each window in flight takes ~600 MB in tract (im2col buffers of the
/// convolutions), and more threads barely help past 4 (memory bound).
const MAX_THREADS: usize = 4;
const PITCHES: usize = 88;
const LOWEST_MIDI: u8 = 21;
pub const MODEL_FILE: &str = "guitar_gaps_crnn.onnx";
/// Name recorded in the tab's metadata.
pub const ENGINE_NAME: &str = "guitar CRNN (Riley et al., GAPS 2024; tract)";
/// The same CRNN fine-tuned on electric guitar (amp renders of EGDB and
/// GuitarSet, `scripts/train/finetune_crnn.py`). EGDB has no license, so
/// this model is never downloaded or bundled: users who trained one copy it
/// into the models folder under this name, and the app then offers it.
pub const ELECTRIC_MODEL_FILE: &str = "guitar_electric_crnn.onnx";
pub const ELECTRIC_ENGINE_NAME: &str = "guitar CRNN, electric fine-tune (local; tract)";
/// Name recorded when `GVA_GUITAR_MODEL` picked the file.
pub const CUSTOM_ENGINE_NAME: &str = "guitar CRNN (GVA_GUITAR_MODEL; tract)";

/// Which guitar CRNN to run, when both are installed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum GuitarModel {
    /// Riley et al.'s GAPS weights (the default).
    #[default]
    Gaps,
    /// [`ELECTRIC_MODEL_FILE`].
    Electric,
}

impl GuitarModel {
    pub fn label(self) -> &'static str {
        match self {
            GuitarModel::Gaps => "GAPS",
            GuitarModel::Electric => "elétrica (ajuste local)",
        }
    }
}

/// The electric fine-tune in the models folder, if any.
pub fn find_electric_model() -> Option<PathBuf> {
    models_dir()
        .map(|d| d.join(ELECTRIC_MODEL_FILE))
        .filter(|p| p.is_file())
}

/// Model file and engine name for `choice`: the `custom` file
/// (`GVA_GUITAR_MODEL`) whatever the choice, else the electric model when
/// chosen and present in `dir`, else GAPS when present.
fn pick_model(
    choice: GuitarModel,
    custom: Option<PathBuf>,
    dir: Option<&Path>,
) -> Option<(PathBuf, &'static str)> {
    if let Some(path) = custom {
        return path.is_file().then_some((path, CUSTOM_ENGINE_NAME));
    }
    let dir = dir?;
    let electric = dir.join(ELECTRIC_MODEL_FILE);
    if choice == GuitarModel::Electric && electric.is_file() {
        return Some((electric, ELECTRIC_ENGINE_NAME));
    }
    let gaps = dir.join(MODEL_FILE);
    gaps.is_file().then_some((gaps, ENGINE_NAME))
}

/// The installed model to run for `choice` (see [`pick_model`]), with the
/// name to record in the tab's metadata.
pub fn find_model_for(choice: GuitarModel) -> Option<(PathBuf, &'static str)> {
    let custom = std::env::var("GVA_GUITAR_MODEL").ok().map(PathBuf::from);
    pick_model(choice, custom, models_dir().as_deref())
}

/// `GVA_GUITAR_MODEL` if set, else `<data dir>/guitar_virtual_amp/tools/models/`.
pub fn default_model_path() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("GVA_GUITAR_MODEL") {
        return Some(PathBuf::from(path));
    }
    models_dir().map(|d| d.join(MODEL_FILE))
}

/// Where `scripts/install_transcription_models.sh` puts the optional
/// models (the guitar CRNN, Beat This!).
pub fn models_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("tools").join("models"))
}

/// The installed model, if any.
pub fn find_model() -> Option<PathBuf> {
    default_model_path().filter(|p| p.is_file())
}

type Model = Arc<TypedRunnableModel>;

/// Loads (once per path) and optimizes the model; takes a second or two.
fn model(path: &Path) -> Result<Model, String> {
    static CACHE: OnceLock<Mutex<Vec<(PathBuf, Model)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    let mut cache = cache.lock().map_err(|_| "cache do modelo corrompido")?;
    if let Some((_, m)) = cache.iter().find(|(p, _)| p == path) {
        return Ok(m.clone());
    }
    let m = tract_onnx::onnx()
        .model_for_path(path)
        .and_then(|m| m.with_input_fact(0, f32::fact([1, SEGMENT]).into()))
        .and_then(|m| m.into_optimized())
        .and_then(|m| m.into_runnable())
        .map_err(|e| format!("não foi possível carregar o modelo de guitarra: {e}"))?;
    cache.push((path.to_path_buf(), m.clone()));
    Ok(m)
}

/// Frame-level model output for a whole clip, frame `i` at `i / 100` s.
#[derive(Clone, Debug, Default)]
pub struct Posteriors {
    pub onset: Vec<[f32; PITCHES]>,
    pub offset: Vec<[f32; PITCHES]>,
    pub frame: Vec<[f32; PITCHES]>,
    pub velocity: Vec<[f32; PITCHES]>,
}

impl Posteriors {
    pub fn len(&self) -> usize {
        self.frame.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frame.is_empty()
    }
}

type SegmentOutput = [Vec<[f32; PITCHES]>; 4];

fn run_segment(model: &Model, audio: &[f32], start: usize) -> Result<SegmentOutput, String> {
    let mut window = vec![0f32; SEGMENT];
    if start < audio.len() {
        let end = (start + SEGMENT).min(audio.len());
        window[..end - start].copy_from_slice(&audio[start..end]);
    }
    let input = Tensor::from_shape(&[1, SEGMENT], &window).map_err(|e| e.to_string())?;
    let result = model
        .run(tvec!(input.into()))
        .map_err(|e| format!("erro no modelo de guitarra: {e}"))?;
    let mut out: SegmentOutput = Default::default();
    for (k, slot) in out.iter_mut().enumerate() {
        let view = result[k]
            .to_plain_array_view::<f32>()
            .map_err(|e| e.to_string())?;
        let frames = view.shape()[1];
        *slot = (0..frames)
            .map(|f| std::array::from_fn(|p| view[[0, f, p]]))
            .collect();
    }
    Ok(out)
}

/// Runs the model over `audio` (mono, [`SAMPLE_RATE`]), on several threads.
/// Consecutive windows overlap by two margins; each keeps its middle part.
pub fn posteriors(
    model_path: &Path,
    audio: &[f32],
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<Posteriors, String> {
    let margin = MARGIN_FRAMES;
    let keep = SEGMENT_FRAMES - 1; // the extra `center` frame is dropped
    let hop = (keep - 2 * margin) * (SAMPLE_RATE as usize / FRAME_RATE as usize);
    let segments = if audio.len() <= SEGMENT {
        1
    } else {
        (audio.len() - SEGMENT).div_ceil(hop) + 1
    };
    let total_frames = (audio.len() as f64 / SAMPLE_RATE as f64 * FRAME_RATE).ceil() as usize + 1;
    #[cfg(test)]
    if let Some(root) = std::env::var_os("GVA_EVAL_CRNN_POSTS") {
        super::check(cancel)?;
        let frames = total_frames.min(keep + (segments - 1) * (keep - 2 * margin));
        let post = super::eval_cached_exports::load(Path::new(&root), model_path, audio, frames)?;
        progress(1.0);
        return Ok(post);
    }
    let model = model(model_path)?;
    let results = super::parallel_map(
        segments,
        MAX_THREADS,
        &|i| run_segment(&model, audio, i * hop),
        progress,
        cancel,
    )?;
    let mut post = Posteriors::default();
    for (i, segment) in results.into_iter().enumerate() {
        let [onset, offset, frame, velocity] = segment;
        let from = if i == 0 { 0 } else { margin };
        let to = if i == segments - 1 {
            keep
        } else {
            keep - margin
        }
        .min(onset.len());
        post.onset.extend_from_slice(&onset[from..to]);
        post.offset.extend_from_slice(&offset[from..to]);
        post.frame.extend_from_slice(&frame[from..to]);
        post.velocity.extend_from_slice(&velocity[from..to]);
    }
    for v in [
        &mut post.onset,
        &mut post.offset,
        &mut post.frame,
        &mut post.velocity,
    ] {
        v.truncate(total_frames);
    }
    Ok(post)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrnnParams {
    pub onset_threshold: f32,
    pub offset_threshold: f32,
    pub frame_threshold: f32,
    /// Shortest note kept, in seconds (TART drops anything under 30 ms).
    pub min_duration: f64,
    pub min_pitch: u8,
    pub max_pitch: u8,
}

impl CrnnParams {
    pub fn guitar() -> Self {
        Self {
            onset_threshold: 0.3,
            offset_threshold: 0.3,
            frame_threshold: 0.1,
            min_duration: 0.03,
            min_pitch: 28,
            max_pitch: 92,
        }
    }
}

/// Raw-note decoder for one guitar part. Its settings are part of the eval cache key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Decoder {
    pub(super) params: CrnnParams,
    recover_chord_tones: bool,
    merge_repeats: bool,
}

impl Decoder {
    pub(super) fn for_guitar(resolved_engine: &str, split_stem: bool) -> Self {
        let mut params = CrnnParams::guitar();
        if split_stem && resolved_engine == ELECTRIC_ENGINE_NAME {
            params.onset_threshold = 0.15;
            params.frame_threshold = 0.075;
        }
        Self {
            params,
            recover_chord_tones: split_stem && resolved_engine == ENGINE_NAME,
            merge_repeats: true,
        }
    }

    /// The lead/rhythm separator attenuates pick attacks on the rhythm stem.
    /// There an apparently unpicked repeat is often another strum, not a
    /// sustained lead note. Keep the usual sustain rule everywhere else.
    pub(super) fn on_rhythm_stem(mut self, resolved_engine: &str) -> Self {
        if matches!(resolved_engine, ENGINE_NAME | ELECTRIC_ENGINE_NAME) {
            self.merge_repeats = false;
        }
        self
    }

    pub(super) fn finish_repeats(
        &self,
        notes: Vec<NoteEstimate>,
        post: &Posteriors,
        samples: &[f32],
    ) -> Vec<NoteEstimate> {
        if self.merge_repeats {
            merge_unstruck_repeats(notes, post, samples)
        } else {
            notes
        }
    }

    pub(super) fn extract(&self, post: &Posteriors) -> Vec<NoteEstimate> {
        let mut stock = extract_notes(post, &self.params);
        if !self.recover_chord_tones || stock.is_empty() {
            return stock;
        }
        // Decode every low onset (even a sub-.08 peak can end a preceding note),
        // but admit only peaks supported by the stock notes of this part.
        let low = CrnnParams {
            onset_threshold: 0.05,
            frame_threshold: 0.03,
            ..self.params
        };
        let weak = extract_matching(post, &low, |start, pitch, peak| {
            if peak <= 0.08 {
                return false;
            }
            // Include exactly 50 ms in either direction even when the two
            // sub-frame times round to opposite sides of the boundary.
            let latest = |t: f64| (t + 0.05).next_up();
            let from = stock.partition_point(|n| latest(n.start) < start);
            let until = latest(start);
            let mut near = stock[from..].iter().take_while(|n| n.start <= until);
            !near.clone().any(|n| n.start == start && n.pitch == pitch)
                && near.any(|n| matches!(pitch.abs_diff(n.pitch), 5 | 7 | 12 | 19))
        });
        if !weak.is_empty() {
            stock.extend(weak);
            stock.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
            // A distinct supported re-strike may lie inside a stock sustain.
            // Keep both attacks; shorten only the tail that crosses the next one.
            let mut next = [f64::INFINITY; 128];
            for note in stock.iter_mut().rev() {
                let next = &mut next[note.pitch as usize];
                note.end = note.end.min(*next);
                *next = note.start;
            }
        }
        stock
    }
}

/// Peaks of a regression curve above `threshold` that rise and fall
/// monotonically over `neighbour` frames on each side, with their sub-frame
/// shift (Kong et al., Section III-D).
fn regression_peaks(x: &[f32], threshold: f32, neighbour: usize) -> Vec<(usize, f64)> {
    let n = x.len();
    let mut out = Vec::new();
    if n <= 2 * neighbour {
        return out;
    }
    for i in neighbour..n - neighbour {
        if x[i] <= threshold {
            continue;
        }
        let monotonic =
            (0..neighbour).all(|k| x[i - k] >= x[i - k - 1] && x[i + k] >= x[i + k + 1]);
        if !monotonic {
            continue;
        }
        let (prev, cur, next) = (x[i - 1] as f64, x[i] as f64, x[i + 1] as f64);
        let denom = if prev > next { cur - next } else { cur - prev };
        let shift = if denom.abs() > 1e-9 {
            (next - prev) / denom / 2.0
        } else {
            0.0
        };
        out.push((i, shift.clamp(-0.5, 0.5)));
    }
    out
}

/// Notes from the posteriors: each onset peak starts a note, which ends at
/// the offset peak or where the frame activity drops (whichever the
/// reference rule picks), or at the next onset of the same pitch.
pub fn extract_notes(post: &Posteriors, params: &CrnnParams) -> Vec<NoteEstimate> {
    extract_matching(post, params, |_, _, _| true)
}

fn extract_matching(
    post: &Posteriors,
    params: &CrnnParams,
    keep: impl Fn(f64, u8, f32) -> bool,
) -> Vec<NoteEstimate> {
    let n = post.len();
    let lo = params.min_pitch.saturating_sub(LOWEST_MIDI) as usize;
    let hi = (params.max_pitch.saturating_sub(LOWEST_MIDI) as usize).min(PITCHES - 1);
    let mut notes = Vec::new();
    if n < 10 {
        return notes;
    }
    for p in lo..=hi {
        let onset_curve: Vec<f32> = post.onset.iter().map(|f| f[p]).collect();
        let offset_curve: Vec<f32> = post.offset.iter().map(|f| f[p]).collect();
        let onsets = regression_peaks(&onset_curve, params.onset_threshold, 2);
        if onsets.is_empty() {
            continue;
        }
        let mut is_onset = vec![None; n];
        for &(i, s) in &onsets {
            is_onset[i] = Some(s);
        }
        let mut is_offset = vec![None; n];
        for (i, s) in regression_peaks(&offset_curve, params.offset_threshold, 4) {
            is_offset[i] = Some(s);
        }
        let mut push = |bgn: usize, onset_shift: f64, fin: usize, offset_shift: f64| {
            let start = (bgn as f64 + onset_shift) / FRAME_RATE;
            let end = (fin as f64 + offset_shift) / FRAME_RATE;
            let pitch = p as u8 + LOWEST_MIDI;
            if end - start >= params.min_duration && keep(start, pitch, onset_curve[bgn]) {
                let frames = &post.frame[bgn..=fin.min(n - 1)];
                let activity =
                    frames.iter().map(|f| f[p]).sum::<f32>() / frames.len().max(1) as f32;
                notes.push(NoteEstimate {
                    start,
                    end,
                    pitch,
                    // Loudness for the arrangement: the model's velocity,
                    // tempered by how clearly the note sounds.
                    amplitude: (post.velocity[bgn][p] * 0.5 + activity * 0.5).clamp(0.0, 1.0),
                });
            }
        };
        // (start frame, its shift, frame where activity vanished, offset peak)
        let mut current: Option<(usize, f64)> = None;
        let mut frame_gone: Option<usize> = None;
        let mut offset_at: Option<(usize, f64)> = None;
        for i in 0..n {
            if let Some(shift) = is_onset[i] {
                if let Some((bgn, s)) = current {
                    // Re-struck before the previous note ended.
                    push(bgn, s, i.saturating_sub(1), 0.0);
                }
                current = Some((i, shift));
                frame_gone = None;
                offset_at = None;
                continue;
            }
            let Some((bgn, s)) = current else {
                continue;
            };
            if post.frame[i][p] <= params.frame_threshold && frame_gone.is_none() {
                frame_gone = Some(i);
            }
            if let (Some(shift), None) = (is_offset[i], offset_at) {
                offset_at = Some((i, shift));
            }
            if let Some(gone) = frame_gone {
                let (fin, fin_shift) = match offset_at {
                    Some((off, shift)) if off - bgn > gone - off => (off, shift),
                    _ => (gone, is_offset[gone].unwrap_or(0.0)),
                };
                push(bgn, s, fin, fin_shift);
                current = None;
                frame_gone = None;
                offset_at = None;
            } else if i - bgn >= 600 || i == n - 1 {
                push(bgn, s, i, is_offset[i].unwrap_or(0.0));
                current = None;
                offset_at = None;
            }
        }
    }
    notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    notes
}

/// STFT size for [`merge_unstruck_repeats`]: 64 ms at 16 kHz, one frame
/// per posterior frame (hop 10 ms).
const STFT: usize = 1024;
const STFT_HOP: usize = SAMPLE_RATE as usize / FRAME_RATE as usize;

/// Magnitude spectra of `audio` (16 kHz) for frames `range`, frame `k`
/// centred on `k / 100` s (Hann window).
fn spectra(audio: &[f32], range: std::ops::Range<usize>) -> Vec<Vec<f32>> {
    use rustfft::num_complex::Complex32;
    static FFT: OnceLock<Arc<dyn rustfft::Fft<f32>>> = OnceLock::new();
    let fft = FFT.get_or_init(|| rustfft::FftPlanner::new().plan_fft_forward(STFT));
    range
        .map(|k| {
            let centre = (k * STFT_HOP) as isize;
            let mut buf: Vec<Complex32> = (0..STFT)
                .map(|j| {
                    let idx = centre + j as isize - (STFT / 2) as isize;
                    let x = usize::try_from(idx)
                        .ok()
                        .and_then(|i| audio.get(i))
                        .copied()
                        .unwrap_or(0.0);
                    let w = 0.5 - 0.5 * (std::f32::consts::TAU * j as f32 / STFT as f32).cos();
                    Complex32::new(x * w, 0.0)
                })
                .collect();
            fft.process(&mut buf);
            buf[..STFT / 2].iter().map(|c| c.norm()).collect()
        })
        .collect()
}

/// Whether the onset of `pitch` at frame `i` shows a new attack in the
/// audio: the pitch's first four harmonics get at least 1 dB louder
/// (40 ms after vs 50 ms before), or the broadband spectral flux peaks
/// at twice its level over the previous half second.
fn audio_attack(audio: &[f32], i: usize, pitch: u8) -> bool {
    const BEFORE: usize = 51;
    const AFTER: usize = 5;
    let from = i.saturating_sub(BEFORE);
    let spec = spectra(audio, from..i + AFTER + 1);
    let at = |k: usize| &spec[k - from];
    let bin_hz = SAMPLE_RATE as f32 / STFT as f32;
    let f0 = 440.0 * 2f32.powf((pitch as f32 - 69.0) / 12.0);
    let harmonics = |k: usize| -> f32 {
        let col = at(k);
        (1..=4)
            .map(|h| {
                let bin = (f0 * h as f32 / bin_hz).round() as usize;
                (bin.saturating_sub(1)..=bin + 1)
                    .filter_map(|b| col.get(b))
                    .map(|m| m * m)
                    .sum::<f32>()
            })
            .sum()
    };
    let flux = |k: usize| -> f32 {
        if k == 0 || k <= from {
            return 0.0;
        }
        at(k)
            .iter()
            .zip(at(k - 1))
            .map(|(a, b)| (a.ln_1p() - b.ln_1p()).max(0.0))
            .sum()
    };
    let mean = |a: usize, b: usize, f: &dyn Fn(usize) -> f32| {
        (a..b).map(f).sum::<f32>() / (b - a).max(1) as f32
    };
    let before = mean(i.saturating_sub(6), i.saturating_sub(1), &harmonics);
    let after = mean(i + 1, i + AFTER, &harmonics);
    let louder_db = 10.0 * ((after + 1e-9) / (before + 1e-9)).log10();
    let peak = (i.saturating_sub(2)..=i + 2).map(flux).fold(0.0f32, f32::max);
    let typical = mean(i.saturating_sub(BEFORE - 1), i.saturating_sub(3), &flux);
    louder_db >= 1.0 || peak >= 2.0 * (typical + 1e-6)
}

/// Merges back sustained notes that the model re-started without a new
/// attack. Distortion makes the CRNN fire weak onsets inside long notes
/// (GuitarSet solos through "Metal High Gain": 3.5x the false re-attacks
/// of the clean recordings), so one held note became several struck ones.
/// A note is folded into the previous note of its pitch when that one
/// still sounds (ended at most 150 ms before), nothing else is struck
/// with it (35 ms), the model's activity stayed at 0.5 or more over the
/// 60 ms before, and the audio shows no attack ([`audio_attack`]).
/// `audio` is the input of [`posteriors`] (16 kHz).
pub fn merge_unstruck_repeats(
    mut notes: Vec<NoteEstimate>,
    post: &Posteriors,
    audio: &[f32],
) -> Vec<NoteEstimate> {
    let n = post.len();
    if n == 0 {
        return notes;
    }
    notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    let mut alive = vec![true; notes.len()];
    // Latest kept note of each MIDI pitch.
    let mut last: [Option<usize>; 128] = [None; 128];
    for j in 0..notes.len() {
        let e = notes[j];
        let p = e.pitch as usize;
        let previous = last[p].filter(|&d| {
            notes[d].start < e.start - 0.03 && notes[d].end >= e.start - 0.15
        });
        let Some(d) = previous else {
            last[p] = Some(j);
            continue;
        };
        let isolated = !notes
            .iter()
            .any(|o| o.pitch != e.pitch && (o.start - e.start).abs() < 0.035);
        let i = ((e.start * FRAME_RATE).round().max(0.0) as usize).min(n - 1);
        let q = p - LOWEST_MIDI as usize;
        let held = (i.saturating_sub(6)..i).all(|k| post.frame[k][q] >= 0.5);
        if isolated && held && !audio_attack(audio, i, e.pitch) {
            alive[j] = false;
            notes[d].end = notes[d].end.max(e.end);
            notes[d].amplitude = notes[d].amplitude.max(e.amplitude);
        } else {
            last[p] = Some(j);
        }
    }
    notes
        .into_iter()
        .zip(alive)
        .filter_map(|(note, keep)| keep.then_some(note))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn electric_model_is_used_only_when_chosen_and_installed() {
        let dir = std::env::temp_dir().join(format!("gva_crnn_pick_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pick = |choice, custom: Option<PathBuf>| pick_model(choice, custom, Some(&dir));
        assert_eq!(pick(GuitarModel::Gaps, None), None);
        assert_eq!(pick(GuitarModel::Electric, None), None);
        let gaps = dir.join(MODEL_FILE);
        std::fs::write(&gaps, b"").unwrap();
        // Electric chosen but not installed: GAPS.
        assert_eq!(
            pick(GuitarModel::Electric, None),
            Some((gaps.clone(), ENGINE_NAME))
        );
        let electric = dir.join(ELECTRIC_MODEL_FILE);
        std::fs::write(&electric, b"").unwrap();
        assert_eq!(pick(GuitarModel::Gaps, None), Some((gaps, ENGINE_NAME)));
        assert_eq!(
            pick(GuitarModel::Electric, None),
            Some((electric.clone(), ELECTRIC_ENGINE_NAME))
        );
        // GVA_GUITAR_MODEL wins over the choice, and only if the file exists.
        assert_eq!(
            pick(GuitarModel::Gaps, Some(electric.clone())),
            Some((electric, CUSTOM_ENGINE_NAME))
        );
        assert_eq!(
            pick(GuitarModel::Gaps, Some(dir.join("missing.onnx"))),
            None
        );
        assert_eq!(pick_model(GuitarModel::Gaps, None, None), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn regression_peaks_have_sub_frame_shifts() {
        // A symmetric peak sits exactly on its frame; a skewed one leans
        // toward the higher neighbour.
        let sym = [0.0, 0.1, 0.4, 0.9, 0.4, 0.1, 0.0];
        assert_eq!(regression_peaks(&sym, 0.3, 2), vec![(3, 0.0)]);
        let skew = [0.0, 0.1, 0.5, 0.9, 0.3, 0.1, 0.0];
        let peaks = regression_peaks(&skew, 0.3, 2);
        assert_eq!(peaks.len(), 1);
        assert!(peaks[0].1 < 0.0, "{peaks:?}");
        // Below threshold or not monotonic: nothing.
        assert!(regression_peaks(&[0.0, 0.1, 0.2, 0.25, 0.2, 0.1, 0.0], 0.3, 2).is_empty());
        assert!(regression_peaks(&[0.0, 0.5, 0.2, 0.9, 0.4, 0.1, 0.0], 0.3, 2).is_empty());
    }

    fn empty(n: usize) -> Posteriors {
        Posteriors {
            onset: vec![[0.0; PITCHES]; n],
            offset: vec![[0.0; PITCHES]; n],
            frame: vec![[0.0; PITCHES]; n],
            velocity: vec![[0.0; PITCHES]; n],
        }
    }

    fn bump(curve: &mut [[f32; PITCHES]], at: usize, p: usize) {
        for (k, v) in [(0, 1.0), (1, 0.6), (2, 0.3)] {
            curve[at + k][p] = curve[at + k][p].max(v);
            curve[at - k][p] = curve[at - k][p].max(v);
        }
    }

    fn hit(post: &mut Posteriors, at: usize, end: usize, pitch: u8, peak: f32, frame: f32) {
        let p = (pitch - LOWEST_MIDI) as usize;
        post.onset[at][p] = peak;
        for f in &mut post.frame[at..end] {
            f[p] = f[p].max(frame);
        }
    }

    #[test]
    fn power08_adds_only_stock_supported_peaks_in_time_pitch_order() {
        let mut post = empty(120);
        hit(&mut post, 23, 80, 52, 0.9, 0.7);
        hit(&mut post, 23, 80, 59, 0.7, 0.6);
        // The weak decode of the stock 52 lasts longer: the stock copy must win.
        for f in &mut post.frame[80..90] {
            f[(52 - LOWEST_MIDI) as usize] = 0.06;
        }
        for (at, pitch) in [(18, 33), (22, 45), (23, 64), (28, 57)] {
            hit(&mut post, at, at + 10, pitch, 0.081, 0.04);
        }
        hit(&mut post, 28, 70, 62, 0.25, 0.06); // only a weak 57 could support it
        hit(&mut post, 29, 70, 71, 0.25, 0.06); // stock still sounds, but starts too early
        hit(&mut post, 23, 70, 47, 0.08, 0.06); // strict peak cutoff
        let stock = extract_notes(&post, &CrnnParams::guitar());
        let notes = Decoder::for_guitar(ENGINE_NAME, true).extract(&post);
        assert_eq!(notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), [33, 45, 52, 59, 64, 57]);
        assert_eq!(&notes[2..4], &stock); // exact peaks, amplitudes and ends

        // Neither an isolated/DI input nor a custom checkpoint uses chord support.
        for (engine, separated) in [(ENGINE_NAME, false), (CUSTOM_ENGINE_NAME, true)] {
            assert_eq!(Decoder::for_guitar(engine, separated).extract(&post), stock);
        }
    }

    #[test]
    fn power08_keeps_stock_attack_and_distinct_supported_restrike() {
        let mut post = empty(100);
        hit(&mut post, 40, 90, 52, 0.9, 0.7);
        hit(&mut post, 43, 90, 52, 0.12, 0.7);
        hit(&mut post, 65, 90, 52, 0.06, 0.7);
        hit(&mut post, 46, 80, 59, 0.9, 0.7);
        // In the low decode the first attack is too short and disappears. In
        // stock it sustains across the second attack: keep both, without overlap.
        let notes = Decoder::for_guitar(ENGINE_NAME, true).extract(&post);
        let times: Vec<_> = notes.iter().map(|n| (n.pitch, n.start, n.end)).collect();
        assert_eq!(times, [(52, 0.40, 0.43), (52, 0.43, 0.64), (59, 0.46, 0.80)]);
    }

    #[test]
    fn only_lead_rhythm_split_electric_lowers_the_plain_thresholds() {
        let mut post = empty(100);
        hit(&mut post, 20, 40, 52, 0.16, 0.08);
        hit(&mut post, 20, 40, 59, 0.15, 0.08); // threshold is strict
        hit(&mut post, 60, 80, 57, 0.25, 0.07); // insufficient frame activity
        let electric = Decoder::for_guitar(ELECTRIC_ENGINE_NAME, true).extract(&post);
        assert_eq!(electric.iter().map(|n| n.pitch).collect::<Vec<_>>(), [52]);
        // Two weak notes do not bootstrap each other in GAPS; no strong notes here.
        for (engine, separated) in [(ENGINE_NAME, true), (ELECTRIC_ENGINE_NAME, false)] {
            assert!(Decoder::for_guitar(engine, separated).extract(&post).is_empty());
        }
    }

    #[test]
    fn separated_rhythm_keeps_attacks_that_look_like_lead_sustains() {
        let mut post = empty(120);
        hit(&mut post, 10, 95, 52, 0.9, 0.8);
        hit(&mut post, 50, 95, 52, 0.9, 0.8);
        let raw = extract_notes(&post, &CrnnParams::guitar());
        assert_eq!(raw.len(), 2);
        let quiet = vec![0.0; SAMPLE_RATE as usize];
        for name in [ENGINE_NAME, ELECTRIC_ENGINE_NAME, CUSTOM_ENGINE_NAME] {
            let lead = Decoder::for_guitar(name, true);
            assert_eq!(lead.finish_repeats(raw.clone(), &post, &quiet).len(), 1);
            let base = lead.on_rhythm_stem(name);
            let kept = base.finish_repeats(raw.clone(), &post, &quiet);
            if name == CUSTOM_ENGINE_NAME {
                assert_eq!(kept.len(), 1);
            } else {
                assert_eq!(kept, raw);
            }
        }
    }

    #[test]
    fn notes_follow_onsets_offsets_and_frames() {
        let mut post = empty(300);
        let p = 45 - LOWEST_MIDI as usize;
        // A2 from frame 20, offset peak at 80, frames active until 82.
        bump(&mut post.onset, 20, p);
        bump(&mut post.offset, 80, p);
        for f in &mut post.frame[20..83] {
            f[p] = 0.9;
        }
        post.velocity[20][p] = 0.7;
        // Same pitch struck again at 150, activity fades at 200 (no offset).
        bump(&mut post.onset, 150, p);
        for f in &mut post.frame[150..200] {
            f[p] = 0.8;
        }
        // A blip of 2 frames is too short to be a note.
        let q = 60 - LOWEST_MIDI as usize;
        bump(&mut post.onset, 250, q);
        post.frame[250][q] = 0.9;
        let notes = extract_notes(&post, &CrnnParams::guitar());
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert_eq!(notes[0].pitch, 45);
        assert!((notes[0].start - 0.20).abs() < 1e-6);
        assert!((notes[0].end - 0.80).abs() < 1e-6, "{}", notes[0].end);
        assert!((notes[1].start - 1.50).abs() < 1e-6);
        assert!((notes[1].end - 2.00).abs() < 1e-6, "{}", notes[1].end);
    }

    /// A decaying A3 (harmonics included) plucked at `plucks` seconds.
    fn plucked(plucks: &[f64], secs: f64) -> Vec<f32> {
        let rate = SAMPLE_RATE as f64;
        let f = 220.0;
        (0..(secs * rate) as usize)
            .map(|i| {
                let t = i as f64 / rate;
                let since = plucks
                    .iter()
                    .filter(|&&p| p <= t)
                    .map(|p| t - p)
                    .fold(f64::MAX, f64::min);
                if since == f64::MAX {
                    return 0.0;
                }
                let env = 0.3 * (-since * 2.0).exp();
                let tone: f64 = (1..=6)
                    .map(|h| (std::f64::consts::TAU * f * h as f64 * t).sin() / h as f64)
                    .sum();
                (env * tone) as f32
            })
            .collect()
    }

    fn held(start: f64, end: f64) -> NoteEstimate {
        NoteEstimate {
            start,
            end,
            pitch: 57,
            amplitude: 0.6,
        }
    }

    #[test]
    fn a_held_note_restarted_without_an_attack_is_merged() {
        let p = 57 - LOWEST_MIDI as usize;
        let mut post = empty(300);
        for f in &mut post.frame[20..290] {
            f[p] = 0.9;
        }
        // One pluck at 0.2 s; the model split the note at 1.2 s.
        let audio = plucked(&[0.2], 3.0);
        let notes = vec![held(0.2, 1.19), held(1.2, 2.9)];
        let merged = merge_unstruck_repeats(notes.clone(), &post, &audio);
        assert_eq!(merged.len(), 1, "{merged:?}");
        assert!((merged[0].end - 2.9).abs() < 1e-9);
        // Picked again at 1.2 s: both notes stay.
        let audio = plucked(&[0.2, 1.2], 3.0);
        assert_eq!(merge_unstruck_repeats(notes, &post, &audio).len(), 2);
    }
}
