use super::{
    pedal::Pedal,
    smooth::{Smooth, bounded, pcm, zap},
};
use crate::shared::{
    config::GLOBAL_CONFIG,
    pedals::{EnvelopeFilterParams, PedalDescription},
};
use std::f32::consts::PI;

const SR: f32 = GLOBAL_CONFIG.sample_rate;

// One-pole RC follower: the step is smaller for longer time constants.
const fn follower_step(ms: f32) -> f32 {
    1.0 / (1.0 + ms * (0.001 * SR))
}

/// Touch wah: picking harder raises the center of a constant-peak bandpass.
pub struct EnvelopeFilter {
    controls: Smooth<5>,
    envelope: f32,
    ic1: f32,
    ic2: f32,
}

impl EnvelopeFilter {
    pub fn new(params: EnvelopeFilterParams) -> Self {
        Self {
            controls: Smooth::new(Self::targets(&params)),
            envelope: 0.0,
            ic1: 0.0,
            ic2: 0.0,
        }
    }

    fn targets(p: &EnvelopeFilterParams) -> [f32; 5] {
        [
            bounded(p.sensitivity, 0.0, 1.0, 0.55),
            bounded(p.base_hz, 100.0, 1000.0, 260.0),
            bounded(p.resonance, 0.6, 3.5, 2.0).recip(),
            follower_step(bounded(p.release_ms, 30.0, 600.0, 140.0)),
            bounded(p.mix, 0.0, 1.0, 0.8),
        ]
    }

    fn process_f32(&mut self, input: f32) -> f32 {
        let [sens, base, damping, release, mix] = self.controls.next();
        let delta = input.abs() - self.envelope;
        let step = if delta > 0.0 {
            follower_step(3.0)
        } else {
            release
        };
        self.envelope = zap(self.envelope + step * delta);
        let hz = base + 4000.0 * sens * self.envelope; // 100–5000 Hz for normalized input

        // Trapezoidal state-variable filter. Scaling the band output by 1/Q
        // keeps its center gain at unity as resonance narrows the passband.
        let g = ((PI / SR) * hz).tan();
        let band = (self.ic1 + g * (input - self.ic2)) / (1.0 + g * (g + damping));
        self.ic1 = zap(2.0 * band - self.ic1);
        self.ic2 = zap(self.ic2 + 2.0 * g * band);
        (1.0 - mix) * input + mix * (damping * band)
    }
}

impl Pedal for EnvelopeFilter {
    fn apply_effect(&mut self, input: i16) -> i16 {
        let dry = f32::from(input) / 32768.0;
        let out = self.process_f32(dry);
        // Keep tracking while dry, but don't requantize an unchanged sample.
        if out == dry { input } else { pcm(out) }
    }

    fn update_in_place(&mut self, description: &PedalDescription) -> bool {
        if let PedalDescription::EnvelopeFilter(p) = description {
            self.controls.set(Self::targets(p));
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn params(
        [sensitivity, base_hz, resonance, release_ms, mix]: [f32; 5],
    ) -> EnvelopeFilterParams {
        EnvelopeFilterParams {
            sensitivity,
            base_hz,
            resonance,
            release_ms,
            mix,
        }
    }

    #[test]
    fn harder_pick_shifts_the_audible_response_up() {
        // Same note and sixth harmonic at both levels. Project the raw output
        // onto both quadratures over whole periods so phase can't hide gain.
        fn gains(level: f32, sensitivity: f32) -> [f32; 2] {
            let mut pedal = EnvelopeFilter::new(EnvelopeFilterParams {
                sensitivity,
                ..Default::default()
            });
            let period = (SR / 250.0) as usize;
            let window = 20 * period;
            let mut bins = [(0.0_f32, 0.0_f32); 2];
            for i in 0..2 * window {
                let phase = TAU * (i % period) as f32 / period as f32;
                let basis = [phase.sin_cos(), (6.0 * phase).sin_cos()];
                let y = pedal.process_f32(0.5 * level * (basis[0].0 + basis[1].0));
                if i >= window {
                    for ((a, b), (s, c)) in bins.iter_mut().zip(basis) {
                        *a += y * s;
                        *b += y * c;
                    }
                }
            }
            bins.map(|(a, b)| 4.0 * a.hypot(b) / (level * window as f32))
        }

        let [ql, qh] = gains(0.025, 0.55);
        let [hl, hh] = gains(0.85, 0.55);
        println!(
            "Envelope Filter gains at 250 / 1500 Hz: quiet {ql:.3} / {qh:.3}, hard {hl:.3} / {hh:.3}"
        );
        assert!(ql > 0.5 && hh > 0.5 && ql > 2.0 * hl && hh > 2.0 * qh);
        // With sensitivity off, level alone must not change spectral balance.
        for (a, b) in gains(0.025, 0.0).into_iter().zip(gains(0.85, 0.0)) {
            assert!((a - b).abs() < 1e-4);
        }
    }

    #[test]
    fn invalid_and_extreme_controls_stay_bounded_before_pcm() {
        for (bad, valid) in [
            (
                [
                    f32::NAN,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NAN,
                    f32::INFINITY,
                ],
                [0.55, 260.0, 2.0, 140.0, 0.8],
            ),
            ([f32::MAX; 5], [1.0, 1000.0, 3.5, 600.0, 1.0]),
            ([f32::MIN; 5], [0.0, 100.0, 0.6, 30.0, 0.0]),
        ] {
            let mut pedal = EnvelopeFilter::new(params(bad));
            let mut reference = EnvelopeFilter::new(params(valid));
            for i in 0..4096 {
                let x = match i / 1024 {
                    0 => 0.0,
                    1 => 1.0,
                    2 => -1.0,
                    _ if i % 2 == 0 => 1.0,
                    _ => -1.0,
                };
                let y = pedal.process_f32(x);
                assert!(y.is_finite() && y.abs() < 2.0, "raw output {y}");
                assert_eq!(y, reference.process_f32(x));
                if i < 1024 {
                    assert_eq!(y, 0.0);
                }
                if i == 2047 || i == 3071 {
                    // Once settled, only the dry branch passes DC.
                    assert!((y - (1.0 - valid[4]) * x).abs() < 0.001);
                }
            }
        }
    }

    #[test]
    fn resonance_does_not_boost_a_full_scale_tone() {
        let period = (SR / 1000.0) as usize;
        for q in [0.6, 3.5] {
            let mut pedal = EnvelopeFilter::new(params([0.0, 1000.0, q, 30.0, 1.0]));
            let mut peak = 0.0_f32;
            for i in 0..64 * period {
                let y = pedal.process_f32((TAU * (i % period) as f32 / period as f32).sin());
                assert!(y.is_finite() && y.abs() < 1.1);
                if i >= 32 * period {
                    peak = peak.max(y.abs());
                }
            }
            assert!((0.98..1.02).contains(&peak), "Q={q}: raw peak {peak}");
        }
    }

    #[test]
    fn attacks_quickly_and_releases_at_the_selected_speed() {
        let mut fast = EnvelopeFilter::new(params([1.0, 260.0, 2.0, 30.0, 1.0]));
        let mut slow = EnvelopeFilter::new(params([1.0, 260.0, 2.0, 600.0, 1.0]));
        for _ in 0..(0.010 * SR) as usize {
            fast.process_f32(-1.0);
            slow.process_f32(1.0);
        }
        let peak = fast.envelope;
        assert!(peak > 0.9 && peak == slow.envelope);
        for _ in 0..(0.030 * SR) as usize {
            fast.process_f32(0.0);
            slow.process_f32(0.0);
        }
        assert!((0.34..0.40).contains(&(fast.envelope / peak)));
        assert!((0.92..0.98).contains(&(slow.envelope / peak)));
        for _ in 0..(4.0 * SR) as usize {
            fast.process_f32(0.0);
        }
        assert_eq!((fast.envelope, fast.ic1, fast.ic2), (0.0, 0.0, 0.0));
    }

    #[test]
    fn update_ramps_to_exact_dry_without_resetting_state() {
        let mut pedal = EnvelopeFilter::new(EnvelopeFilterParams {
            mix: 1.0,
            ..Default::default()
        });
        for _ in 0..2048 {
            pedal.process_f32(1.0);
        }
        let state = (pedal.envelope, pedal.ic1, pedal.ic2);
        assert!(!pedal.update_in_place(&PedalDescription::WahWah(Default::default())));
        let dry = PedalDescription::EnvelopeFilter(EnvelopeFilterParams {
            mix: 0.0,
            ..Default::default()
        });
        assert!(pedal.update_in_place(&dry));
        assert_eq!((pedal.envelope, pedal.ic1, pedal.ic2), state);
        // Settled bandpass has no DC output: the 10 ms mix ramp is directly audible here.
        let half = (0.005 * SR) as usize;
        assert!(pedal.process_f32(1.0).abs() < 0.01);
        for _ in 1..half {
            pedal.process_f32(1.0);
        }
        assert!(pedal.update_in_place(&dry));
        assert!((0.45..0.55).contains(&pedal.process_f32(1.0)));
        for _ in 0..half {
            pedal.process_f32(1.0);
        }
        for x in [i16::MIN, -32767, -12345, -1, 0, 1, 12345, 32766, i16::MAX] {
            assert_eq!(pedal.apply_effect(x), x);
        }
    }
}
