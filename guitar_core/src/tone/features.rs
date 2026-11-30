//! Spectral features for comparing a rendered tone with a target.
//!
//! Both signals are loudness-normalised, then turned into log band energies
//! (dB) at two STFT resolutions. The search distance is "up to a smooth EQ":
//! before comparing frames, the render gets the smoothed, capped difference
//! of the two long-term spectra added to it. That lets the search fit the
//! nonlinear and time-varying part of the chain (gain, compression, drive,
//! reverb) while the linear colour of cabinet, pickups and mix is left to
//! the final matching filter ([`super::matching`]), as Tone Match products
//! do after the gain is right. The benchmark uses [`plain_distance`], with
//! no EQ allowance.

use rustfft::{FftPlanner, num_complex::Complex32};

/// (FFT size, hop, lowest band edge in Hz, bands), finest frequency resolution first.
const RESOLUTIONS: [(usize, usize, f32, usize); 2] = [(2048, 512, 60.0, 40), (512, 128, 250.0, 20)];
const HIGHEST_HZ: f32 = 16_000.0;
/// Power offset that keeps zero-energy bands finite in dB.
const BAND_POWER_EPS: f32 = 1e-12;
/// Band energies below the loudest band's level minus this are floored, in
/// the benchmark score. The search can use a higher floor
/// ([`Target::with_floor`]) so it ignores quiet bands, where a stand-in dry
/// signal differs most from a real one.
pub const FLOOR_DB: f32 = 80.0;
/// Frames quieter than the loudest minus this don't count (silence).
const ACTIVE_DB: f32 = 45.0;
/// Largest boost or cut the matching EQ may apply.
pub const MAX_EQ_DB: f32 = 18.0;

/// Triangular bands on a log frequency axis for one FFT size.
struct Bands {
    /// Per band: (bin, weight).
    weights: Vec<Vec<(usize, f32)>>,
    centers: Vec<f32>,
}

impl Bands {
    fn new(fft: usize, rate: u32, low: f32, count: usize) -> Self {
        let bin_hz = rate as f32 / fft as f32;
        let edges: Vec<f32> = (0..count + 2)
            .map(|i| low * (HIGHEST_HZ / low).powf(i as f32 / (count + 1) as f32))
            .collect();
        let mut weights = Vec::with_capacity(count);
        let mut centers = Vec::with_capacity(count);
        for b in 0..count {
            let (lo, mid, hi) = (edges[b], edges[b + 1], edges[b + 2]);
            let mut w: Vec<(usize, f32)> = (1..fft / 2)
                .filter_map(|k| {
                    let f = k as f32 * bin_hz;
                    let v = if f <= lo || f >= hi {
                        0.0
                    } else if f <= mid {
                        (f - lo) / (mid - lo)
                    } else {
                        (hi - f) / (hi - mid)
                    };
                    (v > 0.0).then_some((k, v))
                })
                .collect();
            if w.is_empty() {
                w.push((((mid / bin_hz).round() as usize).clamp(1, fft / 2 - 1), 1.0));
            }
            weights.push(w);
            centers.push(mid);
        }
        Self { weights, centers }
    }
}

/// Log band energies, frames x bands, row-major.
#[derive(Clone, Debug)]
pub struct Spectrogram {
    pub frames: usize,
    pub bands: usize,
    pub db: Vec<f32>,
}

impl Spectrogram {
    fn frame(&self, t: usize) -> &[f32] {
        &self.db[t * self.bands..(t + 1) * self.bands]
    }
}

/// Scales `x` to RMS 1 (silence stays silent).
pub fn normalized(x: &[f32]) -> Vec<f32> {
    let rms = (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt();
    if rms < 1e-9 {
        return x.to_vec();
    }
    x.iter().map(|v| v / rms).collect()
}

fn spectrogram(x: &[f32], fft: usize, hop: usize, bands: &Bands, floor_db: f32) -> Spectrogram {
    let window: Vec<f32> = (0..fft)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / fft as f32).cos())
        .collect();
    let plan = FftPlanner::<f32>::new().plan_fft_forward(fft);
    let frames = if x.len() >= fft {
        (x.len() - fft) / hop + 1
    } else {
        0
    };
    let mut db = Vec::with_capacity(frames * bands.weights.len());
    let mut buf = vec![Complex32::new(0.0, 0.0); fft];
    let mut power = vec![0f32; fft / 2];
    for t in 0..frames {
        let start = t * hop;
        for (i, b) in buf.iter_mut().enumerate() {
            *b = Complex32::new(x[start + i] * window[i], 0.0);
        }
        plan.process(&mut buf);
        for (p, b) in power.iter_mut().zip(&buf) {
            *p = b.norm_sqr();
        }
        for w in &bands.weights {
            let e: f32 = w.iter().map(|&(k, v)| power[k] * v).sum();
            db.push(10.0 * (e + BAND_POWER_EPS).log10());
        }
    }
    let bands_n = bands.weights.len();
    let peak = db.iter().copied().fold(f32::MIN, f32::max);
    for v in &mut db {
        *v = v.max(peak - floor_db);
    }
    Spectrogram {
        frames,
        bands: bands_n,
        db,
    }
}

/// Frame loudness (dB of the summed band energies).
fn frame_level(s: &Spectrogram, t: usize) -> f32 {
    let e: f32 = s.frame(t).iter().map(|v| 10f32.powf(v / 10.0)).sum();
    10.0 * (e + 1e-12).log10()
}

/// Mean log spectrum over the given frames.
fn long_term(s: &Spectrogram, frames: &[usize]) -> Vec<f32> {
    let mut m = vec![0f32; s.bands];
    for &t in frames {
        for (acc, v) in m.iter_mut().zip(s.frame(t)) {
            *acc += v;
        }
    }
    let n = frames.len().max(1) as f32;
    m.iter_mut().for_each(|v| *v /= n);
    m
}

/// Level of each band's mean amplitude (not mean dB or mean power).
fn mean_amplitude_db(s: &Spectrogram, frames: &[usize]) -> Option<Vec<f32>> {
    let mut sums = vec![0.0; s.bands];
    let mut peak_db = f32::NEG_INFINITY;
    for &t in frames {
        for (sum, &db) in sums.iter_mut().zip(s.frame(t)) {
            *sum += 10f32.powf(db / 20.0);
            peak_db = peak_db.max(db);
        }
    }
    // No complete frames, or just the numerical offset of digital silence.
    if peak_db <= 10.0 * BAND_POWER_EPS.log10() {
        return None;
    }
    let n = frames.len() as f32;
    sums.iter_mut().for_each(|v| *v = 20.0 * (*v / n).log10());
    Some(sums)
}

/// `diff` centred (mean 0 dB) and capped. The overlapping triangular bands
/// already make it smooth in frequency.
fn centred_eq(diff: &[f32]) -> Vec<f32> {
    let mean = diff.iter().sum::<f32>() / diff.len().max(1) as f32;
    diff.iter()
        .map(|v| (v - mean).clamp(-MAX_EQ_DB, MAX_EQ_DB))
        .collect()
}

struct Resolution {
    fft: usize,
    hop: usize,
    bands: Bands,
    spec: Spectrogram,
    active: Vec<usize>,
    long_term: Vec<f32>,
}

/// A target signal, analysed once and compared with many renders.
pub struct Target {
    rate: u32,
    len: usize,
    floor_db: f32,
    resolutions: Vec<Resolution>,
}

/// One comparison with a [`Target`].
#[derive(Clone, Debug)]
pub struct Comparison {
    /// Mean absolute dB difference after the EQ allowance, averaged over
    /// resolutions.
    pub distance: f32,
    /// The EQ (dB per band of the finest-frequency resolution) that the
    /// render needs to match the target's long-term spectrum.
    pub eq_db: Vec<f32>,
    /// Centre frequencies of those bands.
    pub eq_hz: Vec<f32>,
}

impl Target {
    pub fn new(x: &[f32], rate: u32) -> Self {
        Self::with_floor(x, rate, FLOOR_DB)
    }

    /// [`Target::new`] with another floor (dB below the loudest band).
    pub fn with_floor(x: &[f32], rate: u32, floor_db: f32) -> Self {
        let x = normalized(x);
        let resolutions = RESOLUTIONS
            .iter()
            .map(|&(fft, hop, low, count)| {
                let bands = Bands::new(fft, rate, low, count);
                let spec = spectrogram(&x, fft, hop, &bands, floor_db);
                let levels: Vec<f32> = (0..spec.frames).map(|t| frame_level(&spec, t)).collect();
                let loudest = levels.iter().copied().fold(f32::MIN, f32::max);
                let active: Vec<usize> = (0..spec.frames)
                    .filter(|&t| levels[t] > loudest - ACTIVE_DB)
                    .collect();
                let long_term = long_term(&spec, &active);
                Resolution {
                    fft,
                    hop,
                    bands,
                    spec,
                    active,
                    long_term,
                }
            })
            .collect();
        Self {
            rate,
            len: x.len(),
            floor_db,
            resolutions,
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Fine-frequency analysis already computed for this excerpt: frames,
    /// band centres (Hz), and frame interval (seconds).
    pub(super) fn fine_bands(&self) -> (&Spectrogram, &[f32], f32) {
        let r = &self.resolutions[0];
        (&r.spec, &r.bands.centers, r.hop as f32 / self.rate as f32)
    }

    /// Final cabinet match `(eq_db, eq_hz)` for one aligned render, not a search score.
    /// Take the target/render ratio of mean band amplitudes on the same target-active
    /// frames of the finest FFT. Pooling before the log gives loud notes more weight
    /// than quiet tails. Centre the difference in dB, then cap it at ±18 dB.
    /// Without a complete shared frame or with a silent signal, return a flat EQ.
    pub(super) fn final_match_eq(&self, render: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let r = &self.resolutions[0];
        let spec = spectrogram(&normalized(render), r.fft, r.hop, &r.bands, self.floor_db);
        let frames = &r.active[..r.active.partition_point(|&t| t < spec.frames)];
        let hz = r.bands.centers.clone();
        let (Some(target), Some(render)) = (
            mean_amplitude_db(&r.spec, frames),
            mean_amplitude_db(&spec, frames),
        ) else {
            return (vec![0.0; r.spec.bands], hz);
        };
        let diff: Vec<_> = target.iter().zip(render).map(|(t, r)| t - r).collect();
        (centred_eq(&diff), hz)
    }

    /// Compares a render (same length and alignment as the target).
    pub fn compare(&self, render: &[f32]) -> Comparison {
        let render = normalized(render);
        let mut total = 0.0;
        let mut first_eq = None;
        for r in &self.resolutions {
            let spec = spectrogram(&render, r.fft, r.hop, &r.bands, self.floor_db);
            let frames: Vec<usize> = r
                .active
                .iter()
                .copied()
                .filter(|&t| t < spec.frames)
                .collect();
            let rendered = long_term(&spec, &frames);
            let diff: Vec<f32> = r
                .long_term
                .iter()
                .zip(&rendered)
                .map(|(a, b)| a - b)
                .collect();
            let eq = centred_eq(&diff);
            // The EQ is centred; the level difference it leaves is loudness,
            // which the normalisation already took out, so add it back.
            let offset = diff.iter().sum::<f32>() / diff.len().max(1) as f32;
            let mut sum = 0.0;
            for &t in &frames {
                for ((a, b), e) in r.spec.frame(t).iter().zip(spec.frame(t)).zip(&eq) {
                    sum += (a - (b + e + offset)).abs();
                }
            }
            total += sum / (frames.len().max(1) * r.spec.bands) as f32;
            first_eq.get_or_insert((eq, r.bands.centers.clone()));
        }
        let (eq_db, eq_hz) = first_eq.unwrap_or_default();
        Comparison {
            distance: total / self.resolutions.len() as f32,
            eq_db,
            eq_hz,
        }
    }
}

/// Mean absolute log band difference between two loudness-normalised
/// signals over the target's active frames, with no EQ allowance: how far
/// apart they sound, for scoring.
pub fn plain_distance(target: &[f32], render: &[f32], rate: u32) -> f32 {
    let t = Target::new(target, rate);
    let render = normalized(render);
    let mut total = 0.0;
    for r in &t.resolutions {
        let spec = spectrogram(&render, r.fft, r.hop, &r.bands, FLOOR_DB);
        let frames: Vec<usize> = r
            .active
            .iter()
            .copied()
            .filter(|&f| f < spec.frames)
            .collect();
        let mut sum = 0.0;
        for &f in &frames {
            for (a, b) in r.spec.frame(f).iter().zip(spec.frame(f)) {
                sum += (a - b).abs();
            }
        }
        total += sum / (frames.len().max(1) * r.spec.bands) as f32;
    }
    total / t.resolutions.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Repeated decaying notes with 20 harmonics.
    fn tone(freq: f32, secs: f32, rate: u32) -> Vec<f32> {
        (0..(secs * rate as f32) as usize)
            .map(|i| {
                let t = i as f32 / rate as f32;
                let env = (t * 3.0).fract();
                let wave: f32 = (1..=20)
                    .map(|h| (std::f32::consts::TAU * freq * h as f32 * t).sin() / h as f32)
                    .sum();
                wave * (1.0 - env)
            })
            .collect()
    }

    #[test]
    fn identical_signals_are_at_distance_zero() {
        let x = tone(220.0, 2.0, 48_000);
        let t = Target::new(&x, 48_000);
        assert!(t.compare(&x).distance < 1e-3);
        assert!(plain_distance(&x, &x, 48_000) < 1e-3);
    }

    #[test]
    fn level_and_linear_colour_are_forgiven_but_not_by_plain_distance() {
        let x = tone(220.0, 2.0, 48_000);
        // A louder copy through a one-pole low-pass: a linear change.
        let mut y = Vec::with_capacity(x.len());
        let mut s = 0.0;
        for v in &x {
            s = 0.7 * s + 0.3 * v * 4.0;
            y.push(s);
        }
        let t = Target::new(&x, 48_000);
        let with_eq = t.compare(&y).distance;
        let plain = plain_distance(&x, &y, 48_000);
        assert!(with_eq < plain * 0.5, "{with_eq} vs {plain}");
    }

    // Two FFT-bin-centred tones at 48 kHz: 375 Hz and 6 kHz.
    fn dyad(low: f32, high: f32) -> Vec<f32> {
        let tau = std::f32::consts::TAU;
        (0..2048)
            .map(|i| {
                low * (tau * (i % 128) as f32 / 128.0).sin()
                    + high * (tau * (i % 8) as f32 / 8.0).sin()
            })
            .collect()
    }

    fn dyad_bands(hz: &[f32]) -> [usize; 2] {
        [375.0, 6000.0].map(|f| {
            (0..hz.len())
                .min_by(|&i, &j| (hz[i] - f).abs().total_cmp(&(hz[j] - f).abs()))
                .unwrap()
        })
    }

    #[test]
    fn final_match_averages_amplitudes_before_taking_db() {
        // Two equally long notes, with a smooth envelope and silence between them.
        // Only the target's second high tone changes, from amplitude 1 to 0.1.
        let notes = |second_high| {
            let n = 2048;
            let mut x = vec![0.0; 6 * n];
            for (start, high) in [(n, 1.0), (4 * n, second_high)] {
                for (i, sample) in dyad(1.0, high).into_iter().enumerate() {
                    let envelope = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos();
                    x[start + i] = sample * envelope;
                }
            }
            x
        };
        let target = Target::new(&notes(0.1), 48_000);
        let render = notes(1.0);
        let (eq, hz) = target.final_match_eq(&render);
        let [lo, hi] = dyad_bands(&hz);
        // Relative to the unchanged low tone: 20 log10((1 + 0.1) / 2) = -5.19 dB.
        // Averaging log power instead gives (0 - 20) / 2 = -10 dB.
        let pooled = eq[hi] - eq[lo];
        assert!((pooled + 5.193).abs() < 0.05, "amplitude: {pooled} dB");
        let old = target.compare(&render).eq_db;
        let mean_log = old[hi] - old[lo];
        assert!((mean_log + 10.0).abs() < 0.05, "mean log power: {mean_log} dB");
    }

    #[test]
    fn final_match_finds_colour_not_level_and_caps_both_directions() {
        let (eq, hz) = Target::new(&dyad(0.5, 1.0), 48_000).final_match_eq(&dyad(1.0, 0.5));
        let [lo, hi] = dyad_bands(&hz);
        // Halve the low and double the high: a +12.04 dB contrast, regardless of level.
        assert!(eq[lo] < 0.0 && eq[hi] > 0.0);
        assert!((eq[hi] - eq[lo] - 12.041).abs() < 0.02);
        assert!(eq.iter().sum::<f32>().abs() < 0.001);
        let (scaled, _) = Target::new(&dyad(0.0625, 0.125), 48_000).final_match_eq(&dyad(8.0, 4.0));
        assert!(scaled.iter().zip(&eq).all(|(a, b)| (a - b).abs() < 0.01));

        // Requested gains approach -40/+40 dB; a saved match must stop at -18/+18.
        let (limited, _) = Target::new(&dyad(0.01, 1.0), 48_000).final_match_eq(&dyad(1.0, 0.01));
        assert_eq!((limited[lo], limited[hi]), (-18.0, 18.0));
        assert!(limited.iter().all(|v| v.abs() <= 18.0));
    }

    #[test]
    fn final_match_uses_only_shared_target_active_frames() {
        let n = 2048;
        let mut target = vec![0.0; 8 * n];
        let mut render = vec![0.0; 4 * n];
        target[n] = 1.0;
        render[n] = 1.0;
        // A bright click during target silence, a dark one beyond the shorter render.
        // The only shared target-active frames contain the identical first click.
        render[3 * n..3 * n + 2].copy_from_slice(&[1.0, -1.0]);
        target[6 * n..6 * n + 2].copy_from_slice(&[1.0, 1.0]);
        let (eq, _) = Target::new(&target, 48_000).final_match_eq(&render);
        assert!(eq.iter().all(|v| v.abs() < 0.001), "{eq:?}");
    }

    #[test]
    fn final_match_is_flat_for_silence_or_less_than_one_fine_frame() {
        let sound = dyad(1.0, 0.5);
        let full = sound.as_slice();
        let short = &full[..2047]; // Enough for the 512-point FFT, not the final match.
        let silent = &[0.0; 2048][..];
        for (target, render) in [
            (full, silent), (silent, full), (short, full), (full, short), (&[][..], &[][..]),
        ] {
            let (eq, hz) = Target::new(target, 48_000).final_match_eq(render);
            assert_eq!(eq, vec![0.0; 40]);
            assert_eq!(hz.len(), eq.len());
            assert!(hz.windows(2).all(|w| w[0] < w[1]));
        }
    }

    #[test]
    fn distortion_is_not_forgiven() {
        let x = tone(110.0, 2.0, 48_000);
        let clipped: Vec<f32> = x.iter().map(|v| (v * 20.0).tanh()).collect();
        let t = Target::new(&x, 48_000);
        assert!(t.compare(&clipped).distance > 2.0);
    }
}
