//! A mono spring tank, not a room reverb: two unequal propagation paths,
//! each dispersing and losing treble on every trip through the spring.

use super::{
    pedal::Pedal,
    smooth::{Smooth, bounded, pcm, zap},
};
use crate::shared::{
    config::GLOBAL_CONFIG,
    pedals::{PedalDescription, SpringReverbParams},
};
use std::f32::consts::TAU;

const SR: f32 = GLOBAL_CONFIG.sample_rate;
const SHORT: usize = (SR * 0.023) as usize;
const LONG: usize = (SR * 0.032) as usize;
const STAGES: usize = 12;

/// Cascaded lossless allpasses: H(z)=(z^-D − a)/(1 − a*z^-D).
/// At a=0 this is a pure delay. Positive a delays low frequencies longer
/// than treble, turning a single muted pick into a descending chirp. Each
/// stage uses the same tap spacing and can share one advancing index.
struct Spring<const N: usize, const D: usize> {
    line: [f32; N],
    head: usize,
    coil: [[f32; D]; STAGES],
    tap: usize,
    damped: f32,
}

impl<const N: usize, const D: usize> Spring<N, D> {
    fn new() -> Self {
        Self {
            line: [0.0; N],
            head: 0,
            coil: [[0.0; D]; STAGES],
            tap: 0,
            damped: 0.0,
        }
    }

    fn tick(&mut self, excitation: f32, a: f32, feedback: f32, brightness: f32) -> f32 {
        let mut x = self.line[self.head];
        for section in &mut self.coil {
            let delayed = section[self.tap];
            let y = delayed - a * x;
            section[self.tap] = zap(x + a * y);
            x = y;
        }
        self.tap = (self.tap + 1) % D;
        self.damped = zap(self.damped + brightness * (x - self.damped));
        self.line[self.head] = zap(excitation + feedback * self.damped);
        self.head += 1;
        if self.head == N {
            self.head = 0;
        }
        self.damped
    }
}

pub struct SpringReverb {
    short: Spring<SHORT, 3>,
    long: Spring<LONG, 5>,
    // Dispersion, two per-lap feedback gains, treble loss, mix.
    controls: Smooth<5>,
    last_in: f32,
    coupled: f32,
    dc_pole: f32,
}

impl SpringReverb {
    pub fn new(p: SpringReverbParams) -> Self {
        Self {
            short: Spring::new(),
            long: Spring::new(),
            controls: Smooth::new(Self::targets(&p)),
            last_in: 0.0,
            coupled: 0.0,
            dc_pole: (-TAU * 85.0 / SR).exp(),
        }
    }

    fn targets(p: &SpringReverbParams) -> [f32; 5] {
        let d = SpringReverbParams::default();
        let decay = bounded(p.decay_s, 0.35, 3.5, d.decay_s);
        let a = 0.80 * bounded(p.drip, 0.0, 1.0, d.drip);
        let tone = bounded(p.tone, 0.0, 1.0, d.tone);
        // Set the nominal low-frequency RT60 independently for each path;
        // compensate for the allpasses' additional low-frequency lap time.
        // Higher partials die out sooner, as they do in a mechanical tank.
        let gain = |n: usize, spacing: usize, coeff: f32| {
            let lap = n as f32 + (STAGES * spacing) as f32 * (1.0 + coeff) / (1.0 - coeff);
            0.001_f32.powf(lap / (SR * decay))
        };
        [
            a,
            gain(SHORT, 3, a),
            gain(LONG, 5, a * 0.91),
            1.0 - (-TAU * (1500.0 + 6500.0 * tone * tone) / SR).exp(),
            bounded(p.mix, 0.0, 1.0, d.mix),
        ]
    }

    fn process(&mut self, dry: f32) -> f32 {
        let [a, short_fb, long_fb, tone, mix] = self.controls.next();
        self.coupled = zap((dry - self.last_in) + self.dc_pole * self.coupled);
        self.last_in = dry;
        // Soft-limit the driver (not the dry signal). A string of loud,
        // resonant notes cannot make the energy in a real spring unlimited.
        let drive = self.coupled / (1.0 + self.coupled.abs());
        let short = self.short.tick(drive, a, short_fb, tone);
        let long = self.long.tick(drive, 0.91 * a, long_fb, tone);
        let pickup = 0.55 * short + 0.45 * long;
        // Soft saturation at the pickup, with unit small-signal gain.
        let wet = pickup / (1.0 + 0.4 * pickup.abs());
        dry + mix * (wet - dry)
    }
}

impl Pedal for SpringReverb {
    fn apply_effect(&mut self, input: i16) -> i16 {
        pcm(self.process(f32::from(input) / 32768.0))
    }

    fn update_in_place(&mut self, description: &PedalDescription) -> bool {
        let PedalDescription::SpringReverb(p) = description else {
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
    fn dry_is_bit_exact_and_keeps_the_live_tank_ringing() {
        let mut p = SpringReverbParams {
            mix: 0.0,
            ..Default::default()
        };
        let mut spring = SpringReverb::new(p);
        for x in i16::MIN..=i16::MAX {
            assert_eq!(spring.apply_effect(x), x);
        }
        // New note 3 ms before opening the wet path: nothing further is sent
        // to excite the tank. An edit which threw away its state would be mute.
        for i in 0..144 {
            spring.apply_effect(if i < 32 { 20000 } else { 0 });
        }
        p.mix = 1.0;
        assert!(spring.update_in_place(&PedalDescription::SpringReverb(p)));
        assert!(
            (0..4800)
                .map(|_| spring.apply_effect(0).unsigned_abs())
                .max()
                .unwrap()
                > 20
        );
    }

    #[test]
    fn full_scale_silence_dc_and_corrupt_controls_do_not_latch() {
        for v in [f32::MIN, f32::MAX, f32::NAN] {
            let mut spring = SpringReverb::new(SpringReverbParams {
                decay_s: v,
                drip: v,
                tone: v,
                mix: v,
            });
            for _ in 0..4000 {
                assert_eq!(spring.process(0.0), 0.0);
            }
            for i in 0..24_000 {
                let y = spring.process(match i / 6000 {
                    0 => 1.0,
                    1 => -1.0,
                    _ if i % 2 == 0 => 1.0,
                    _ => -1.0,
                });
                assert!(y.is_finite() && y.abs() < 2.5, "raw wet/dry output: {y}");
            }
            // Deliberately change decay, dispersion and tone on a charged tank.
            let cut = SpringReverbParams {
                decay_s: 0.35,
                tone: 0.0,
                drip: 0.0,
                mix: 1.0,
            };
            assert!(spring.update_in_place(&PedalDescription::SpringReverb(cut)));
            for _ in 0..SR as usize {
                assert!(spring.process(0.0).abs() < 2.5);
            }
            for _ in 0..4000 {
                assert_eq!(spring.apply_effect(0), 0);
            }
        }
    }

    #[test]
    fn tone_attenuates_treble_on_the_first_return() {
        fn energy(hz: f32, tone: f32) -> f64 {
            let mut pedal = SpringReverb::new(SpringReverbParams {
                mix: 1.0,
                drip: 0.0,
                tone,
                ..Default::default()
            });
            let mut sum = 0.0;
            // First return of the short line, before the long line arrives.
            for n in 0..SHORT + 300 {
                let dry = if n < 240 {
                    0.2 * (TAU * hz * n as f32 / SR).sin()
                } else {
                    0.0
                };
                let y = pedal.process(dry);
                if n >= SHORT {
                    sum += f64::from(y).powi(2);
                }
            }
            sum
        }
        let low = (energy(400.0, 0.0) / energy(400.0, 1.0)).sqrt();
        let high = (energy(6000.0, 0.0) / energy(6000.0, 1.0)).sqrt();
        println!("Spring dark/bright RMS ratio: at 400 Hz {low:.3}, at 6 kHz {high:.3}");
        assert!(low > 0.90 && high < 0.45);
    }
}
