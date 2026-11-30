//! A two-stage fuzz with an asymmetric second clipping stage. The tone
//! control blends low-pass and high-pass arms on either side of a mid scoop.

use std::f32::consts::TAU;

use super::{
    pedal::Pedal,
    smooth::{Smooth, bounded, pcm, zap},
};
use crate::shared::{
    config::GLOBAL_CONFIG,
    pedals::{FuzzParams, PedalDescription},
};

const SR: f32 = GLOBAL_CONFIG.sample_rate;

struct CouplingCap {
    last_in: f32,
    last_out: f32,
    pole: f32,
}

impl CouplingCap {
    fn new(hz: f32) -> Self {
        Self {
            last_in: 0.0,
            last_out: 0.0,
            pole: (-TAU * hz / SR).exp(),
        }
    }

    fn high_pass(&mut self, x: f32) -> f32 {
        self.last_out = zap((x - self.last_in) + self.pole * self.last_out);
        self.last_in = x;
        self.last_out
    }
}

struct LowPass {
    y: f32,
    alpha: f32,
}

impl LowPass {
    fn new(hz: f32, rate: f32) -> Self {
        Self {
            y: 0.0,
            alpha: 1.0 - (-TAU * hz / rate).exp(),
        }
    }

    fn tick(&mut self, x: f32) -> f32 {
        self.y = zap(self.y + self.alpha * (x - self.y));
        self.y
    }
}

// Saturates at ±1 with a continuous first derivative at both knees.
fn clip(x: f32) -> f32 {
    let x = x.clamp(-1.0, 1.0);
    x * (1.5 - 0.5 * x * x)
}

pub struct Fuzz {
    controls: Smooth<4>,
    input_cap: CouplingCap,
    output_cap: CouplingCap,
    previous: f32,
    rolloff: LowPass,
    bass: LowPass,
    treble: LowPass,
}

impl Fuzz {
    fn targets(p: &FuzzParams) -> [f32; 4] {
        let d = FuzzParams::default();
        let sustain = bounded(p.sustain, 0.0, 1.0, d.sustain);
        [
            1.4 + 36.0 * sustain * sustain,
            bounded(p.bias, -1.0, 1.0, d.bias),
            0.08 + 0.84 * bounded(p.tone, 0.0, 1.0, d.tone),
            bounded(p.level, 0.0, 1.0, d.level),
        ]
    }

    pub fn new(params: FuzzParams) -> Self {
        Self {
            controls: Smooth::new(Self::targets(&params)),
            input_cap: CouplingCap::new(32.0),
            output_cap: CouplingCap::new(22.0),
            previous: 0.0,
            rolloff: LowPass::new(7600.0, SR * 2.0),
            bass: LowPass::new(360.0, SR),
            treble: LowPass::new(1250.0, SR),
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let [gain, bias, blend, level] = self.controls.next();
        let input = self.input_cap.high_pass(x);
        // Clip at twice the live rate, then roll off and average before
        // decimating. Subtract the bias operating point so a live Bias edit
        // on a silent input doesn't turn into a thump at the output cap.
        let idle = clip(bias);
        let stage = |v: f32| clip(1.65 * clip(v * gain) + bias) - idle;
        let half = self.rolloff.tick(stage(0.5 * (self.previous + input)));
        let full = self.rolloff.tick(stage(input));
        self.previous = input;
        let wet = self.output_cap.high_pass(0.5 * (half + full));
        let low = self.bass.tick(wet);
        let high = wet - self.treble.tick(wet);
        level * (low + blend * (high - low))
    }
}

impl Pedal for Fuzz {
    fn apply_effect(&mut self, input: i16) -> i16 {
        pcm(self.process(f32::from(input) / 32768.0))
    }

    fn update_in_place(&mut self, description: &PedalDescription) -> bool {
        let PedalDescription::Fuzz(p) = description else {
            return false;
        };
        self.controls.set(Self::targets(p));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Harmonic/fundamental amplitudes from the settled output of a 125 Hz,
    // -18.4 dBFS peak sine. Integer periods, both quadratures, no window loss.
    fn harmonics(sustain: f32, bias: f32, tone: f32) -> [f64; 3] {
        let mut fuzz = Fuzz::new(FuzzParams {
            sustain,
            bias,
            tone,
            level: 0.7,
        });
        let period = (SR / 125.0) as usize;
        let mut bins = [(0.0, 0.0); 3];
        for i in 0..80 * period {
            let phase = std::f64::consts::TAU * (i % period) as f64 / period as f64;
            let y = f64::from(fuzz.process(0.12 * phase.sin() as f32));
            if i >= 64 * period {
                for (h, (s, c)) in bins.iter_mut().enumerate() {
                    let (sin, cos) = ((h + 1) as f64 * phase).sin_cos();
                    *s += y * sin;
                    *c += y * cos;
                }
            }
        }
        let fundamental = bins[0].0.hypot(bins[0].1);
        bins.map(|(s, c)| s.hypot(c) / fundamental)
    }

    #[test]
    fn sustain_adds_odd_harmonics_and_bias_adds_even_harmonics() {
        let soft = harmonics(0.0, 0.0, 0.5);
        let hard = harmonics(0.9, 0.0, 0.5);
        let skew = harmonics(0.25, 0.8, 0.5);
        println!(
            "Fuzz 125 Hz: third/fundamental {:.4} -> {:.4} (Sustain 0 -> 0.9); second/fundamental {:.4} (Bias 0.8)",
            soft[2], hard[2], skew[1]
        );
        assert!(soft[2] < 0.04 && hard[2] > 0.15 && hard[2] > 5.0 * soft[2]);
        assert!(hard[1] < 0.001 && skew[1] > 0.1);
        let dark = harmonics(0.9, 0.0, 0.0);
        let bright = harmonics(0.9, 0.0, 1.0);
        assert!(bright[2] > 1.5 * dark[2]);
    }

    #[test]
    fn silence_dc_and_full_scale_are_stable_at_control_limits() {
        for extreme in [f32::MIN, f32::MAX, f32::NAN] {
            let mut fuzz = Fuzz::new(FuzzParams {
                sustain: extreme,
                bias: extreme,
                tone: extreme,
                level: extreme,
            });
            for x in [0.0, 1.0, -1.0, 0.0] {
                for _ in 0..24_000 {
                    let y = fuzz.process(x);
                    assert!(y.is_finite() && y.abs() < 3.0);
                }
                assert_eq!(
                    pcm(fuzz.process(x)),
                    0,
                    "DC must not be sustained by the bias"
                );
            }
            for i in 0..4096 {
                assert!(fuzz.process(if i % 2 == 0 { 1.0 } else { -1.0 }).abs() < 3.0);
            }
        }
    }

    #[test]
    fn bias_edits_on_silence_make_no_transient() {
        let mut fuzz = Fuzz::new(Default::default());
        for bias in [1.0, -1.0, 0.0] {
            assert!(fuzz.update_in_place(&PedalDescription::Fuzz(FuzzParams {
                bias,
                ..Default::default()
            })));
            for _ in 0..1024 {
                assert_eq!(fuzz.apply_effect(0), 0);
            }
        }
    }
}
