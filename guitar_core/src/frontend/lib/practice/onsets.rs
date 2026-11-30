//! Short-window spectral flux supplies attack *times*. The longer pitch
//! window in `practice` decides *what* was played. Both use sample indices,
//! so neither the UI's frame rate nor an A–B wrap resets a ringing string.

use std::collections::VecDeque;
use std::sync::Arc;

use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

use super::{MAX_HARMONIC_HZ, MAX_HARMONICS, RHYTHM_ONLY, midi_to_hz};

struct Spectrum {
    sample: u64,
    /// (Amplitude, positive rise above recent levels), in sine-peak units.
    bins: Vec<(f32, f32)>,
}

pub(super) struct Onsets {
    rate: f64,
    fft: Arc<dyn Fft<f32>>,
    hann: Vec<f32>,
    buf: Vec<Complex32>,
    scratch: Vec<Complex32>,
    next_center: u64,
    frames: VecDeque<Spectrum>,
    pitch_bins: Vec<Vec<usize>>,
    broad_bins: Vec<usize>,
}

impl Onsets {
    pub fn new(rate: f64) -> Self {
        let n = ((rate * 0.020) as usize).clamp(32, 4096).next_power_of_two();
        let fft = FftPlanner::new().plan_fft_forward(n);
        let norm = 4.0 / n as f32;
        let hann = (0..n)
            .map(|i| norm * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()))
            .collect();
        let last = ((6000.0 * n as f64 / rate).ceil() as usize).clamp(1, n / 2);
        let pitch_bins = (0..128)
            .map(|p| {
                let mut bins = Vec::new();
                for h in 1..=MAX_HARMONICS {
                    let hz = midi_to_hz(p) * h as f64;
                    if hz > MAX_HARMONIC_HZ.min(rate * 0.45) {
                        break;
                    }
                    let bin = (hz * n as f64 / rate).round() as usize;
                    bins.extend(bin.saturating_sub(1).max(1)..=(bin + 1).min(last));
                }
                bins.sort_unstable();
                bins.dedup();
                bins
            })
            .collect();
        Self {
            rate,
            buf: vec![Complex32::default(); n],
            scratch: vec![Complex32::default(); fft.get_inplace_scratch_len()],
            fft,
            hann,
            next_center: 0,
            frames: VecDeque::new(),
            pitch_bins,
            broad_bins: (1..=last).collect(),
        }
    }

    fn hop(&self) -> u64 {
        (self.hann.len() / 4) as u64
    }

    pub fn reset(&mut self) {
        self.frames.clear();
        self.next_center = 0;
    }

    /// Compute each spectrum once, shared by every note that can hear it.
    pub fn feed(&mut self, samples: &VecDeque<f32>, first: u64) {
        let n = self.hann.len() as u64;
        let end = first + samples.len() as u64;
        let hop = self.hop();
        if self.next_center + n / 2 < first {
            self.next_center = first + n / 2;
        }
        while self.next_center + n / 2 <= end {
            let left = self.next_center as i64 - (n / 2) as i64 - first as i64;
            for (j, (z, &w)) in self.buf.iter_mut().zip(&self.hann).enumerate() {
                let at = left + j as i64;
                *z = Complex32::new(if at < 0 { 0.0 } else { samples[at as usize] * w }, 0.0);
            }
            self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
            let mut bins = if self.frames.front().is_some_and(|f| f.sample + n < first) {
                self.frames.pop_front().expect("checked nonempty").bins
            } else {
                vec![(0.0, 0.0); self.broad_bins.len() + 1]
            };
            for (i, bin) in bins.iter_mut().enumerate().skip(1) {
                let amp = self.buf[i].norm();
                // Compare against the loudest of the frames 2–4 hops back:
                // the normal cycle of a low ringing string isn't a re-pick.
                let before = self
                    .frames
                    .iter()
                    .rev()
                    .skip(1)
                    .take(3)
                    .fold(0.0f32, |m, f| m.max(f.bins[i].0));
                *bin = (amp, (amp - 1.3 * before - 0.0003).max(0.0));
            }
            // A flux difference spans about two hops; date it at the middle,
            // not the end of that interval or the UI frame that observed it.
            self.frames.push_back(Spectrum {
                sample: self.next_center.saturating_sub(hop),
                bins,
            });
            self.next_center += hop;
        }
        while self.frames.front().is_some_and(|f| f.sample + n < first) {
            self.frames.pop_front();
        }
    }

    /// Up to four distinct local attack peaks, strongest first. A chug
    /// examines the whole band; a fretted note examines its own harmonics.
    pub fn candidates(&self, pitch: u8, lo: f64, hi: f64) -> Vec<u64> {
        if hi < lo || hi < 0.0 {
            return Vec::new();
        }
        let rhythm = pitch == RHYTHM_ONLY;
        let bins = if rhythm {
            &self.broad_bins
        } else {
            &self.pitch_bins[pitch as usize]
        };
        let margin = 3 * self.hop();
        let start = self.frames.partition_point(|f| ((f.sample + margin) as f64) < lo);
        let scores: Vec<_> = self
            .frames
            .iter()
            .skip(start)
            .take_while(|f| f.sample as f64 <= hi + margin as f64)
            .map(|f| {
                let (mut rise, mut energy) = (0.0, 0.0);
                for &i in bins {
                    let (a, d) = f.bins[i];
                    energy += a * a;
                    rise += d * d;
                }
                let relative = if rhythm { 0.035 } else { 0.008 };
                (
                    f.sample,
                    if rise > (0.0025f32).powi(2) && rise > relative * energy {
                        rise
                    } else {
                        0.0
                    },
                )
            })
            .collect();
        let mut peaks: Vec<_> = scores
            .iter()
            .enumerate()
            .filter_map(|(i, &(at, value))| {
                if value == 0.0 || (at as f64) < lo || at as f64 > hi {
                    return None;
                }
                // Test peaks *outside* the tolerance too: the slope of an
                // out-of-time attack must not become a peak just inside it.
                let peak = scores[i.saturating_sub(3)..i].iter().all(|s| s.1 < value)
                    && scores[i + 1..(i + 4).min(scores.len())].iter().all(|s| s.1 <= value);
                peak.then_some((value, at))
            })
            .collect();
        peaks.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let mut attacks: Vec<u64> = Vec::new();
        for (_, at) in peaks {
            if attacks.iter().all(|old| old.abs_diff(at) as f64 > self.rate * 0.025) {
                attacks.push(at);
                if attacks.len() == 4 {
                    break;
                }
            }
        }
        attacks
    }
}
