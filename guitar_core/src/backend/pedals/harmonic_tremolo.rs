//! Harmonic tremolo: the bass and treble pulse in opposite directions,
//! unlike a conventional tremolo which turns the whole guitar up and down.

use super::{
    pedal::Pedal,
    smooth::{Smooth, bounded, pcm, zap},
};
use crate::shared::{
    config::GLOBAL_CONFIG,
    pedals::{HarmonicTremoloParams, PedalDescription},
};

const SR: f32 = GLOBAL_CONFIG.sample_rate;

pub struct HarmonicTremolo {
    controls: Smooth<3>,
    phase: f64,
    state: f32,
}

impl HarmonicTremolo {
    pub fn new(params: HarmonicTremoloParams) -> Self {
        Self {
            controls: Smooth::new(Self::targets(&params)),
            phase: 0.0,
            state: 0.0,
        }
    }

    fn targets(p: &HarmonicTremoloParams) -> [f32; 3] {
        let d = HarmonicTremoloParams::default();
        let hz = bounded(p.crossover_hz, 150.0, 2400.0, d.crossover_hz);
        let g = (std::f32::consts::PI * hz / SR).tan();
        [
            bounded(p.rate_hz, 0.2, 12.0, d.rate_hz) / SR,
            bounded(p.depth, 0.0, 1.0, d.depth),
            g / (1.0 + g),
        ]
    }

    fn process(&mut self, x: f32) -> f32 {
        let [cycles, depth, coeff] = self.controls.next();
        // Complementary trapezoidal one-pole crossover. low + high == x,
        // so at zero depth the two bands recombine to the exact dry input.
        let v = (x - self.state) * coeff;
        let low = self.state + v;
        self.state = zap(low + v);
        let lfo = (std::f64::consts::TAU * self.phase).sin() as f32;
        self.phase += f64::from(cycles);
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        let d = 0.5 * depth;
        // low*(1-d+d*lfo) + high*(1-d-d*lfo)
        x * (1.0 - d) + (2.0 * low - x) * (d * lfo)
    }
}

impl Pedal for HarmonicTremolo {
    fn apply_effect(&mut self, input: i16) -> i16 {
        pcm(self.process(f32::from(input) / 32768.0))
    }

    fn update_in_place(&mut self, description: &PedalDescription) -> bool {
        let PedalDescription::HarmonicTremolo(p) = description else {
            return false;
        };
        self.controls.set(Self::targets(p));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bass_and_treble_pulse_in_opposite_directions_at_the_selected_rate() {
        let p = HarmonicTremoloParams {
            rate_hz: 4.0,
            depth: 1.0,
            crossover_hz: 650.0,
        };
        let (mut bass, mut treble) = (HarmonicTremolo::new(p), HarmonicTremolo::new(p));
        // 10 ms RMS windows contain exactly 1 / 40 periods respectively.
        let window = (0.010 * SR) as usize;
        let mut points = Vec::new();
        for i in 0..201 {
            let mut power = [0.0; 2];
            for n in 0..window {
                let phi = std::f32::consts::TAU * n as f32 / window as f32;
                power[0] += bass.process(0.2 * phi.sin()).powi(2);
                power[1] += treble.process(0.2 * (40.0 * phi).sin()).powi(2);
            }
            if i > 0 {
                points.push(power.map(|p| (p / window as f32).sqrt()));
            }
        }
        let avg = |k: usize| points.iter().map(|p| p[k]).sum::<f32>() / points.len() as f32;
        let (lo, hi) = (avg(0), avg(1));
        let (mut cov, mut l2, mut h2) = (0.0_f32, 0.0, 0.0);
        for &[l, h] in &points {
            cov += (l - lo) * (h - hi);
            l2 += (l - lo).powi(2);
            h2 += (h - hi).powi(2);
        }
        let corr = cov / (l2 * h2).sqrt();
        let crossings: Vec<_> = points
            .windows(2)
            .enumerate()
            .filter(|(_, p)| p[0][0] < lo && p[1][0] >= lo)
            .map(|(i, _)| i)
            .collect();
        assert!(crossings.len() >= 6);
        let hz = 100.0 * (crossings.len() - 1) as f32
            / (crossings.last().unwrap() - crossings[0]) as f32;
        println!(
            "Harmonic Tremolo: 100 Hz/4 kHz RMS envelope correlation {corr:.3}, measured {hz:.2} Hz (Rate 4)"
        );
        assert!(corr < -0.95 && (hz - 4.0).abs() < 0.05);
        assert!(points.iter().any(|p| p[0] > 0.13 && p[1] < 0.035));
        assert!(points.iter().any(|p| p[1] > 0.13 && p[0] < 0.035));
    }

    #[test]
    fn edits_preserve_the_lfo_and_converge_to_bit_exact_dry() {
        let mut trem = HarmonicTremolo::new(Default::default());
        for _ in 0..2048 {
            trem.apply_effect(32767);
        }
        let old_phase = trem.phase;
        let params = HarmonicTremoloParams {
            depth: 0.0,
            crossover_hz: 2000.0,
            ..Default::default()
        };
        assert!(trem.update_in_place(&PedalDescription::HarmonicTremolo(params)));
        assert_eq!(trem.phase, old_phase);
        for _ in 0..512 {
            trem.apply_effect(i16::MIN);
        }
        for x in i16::MIN..=i16::MAX {
            assert_eq!(trem.apply_effect(x), x);
        }
    }

    #[test]
    fn extremes_stay_finite_for_silence_dc_and_alternating_full_scale() {
        for v in [f32::MAX, f32::MIN, f32::NAN] {
            let mut trem = HarmonicTremolo::new(HarmonicTremoloParams {
                rate_hz: v,
                depth: v,
                crossover_hz: v,
            });
            for n in 0..80_000 {
                let x = match n / 16000 {
                    0 | 4 => 0.0,
                    1 => 1.0,
                    2 => -1.0,
                    _ if n % 2 == 0 => 1.0,
                    _ => -1.0,
                };
                let y = trem.process(x);
                assert!(y.is_finite() && y.abs() < 2.0);
                if n < 16_000 || n == 79_999 {
                    assert_eq!(y, 0.0);
                }
            }
        }
    }
}
