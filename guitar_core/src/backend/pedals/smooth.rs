//! Sample-rate control ramps for live knob edits. Filters, LFOs and delay
//! lines keep running while coefficients move; a new pedal starts at target.

use crate::shared::config::GLOBAL_CONFIG;

const RAMP: u16 = (GLOBAL_CONFIG.sample_rate * 0.010) as u16;

pub(super) struct Smooth<const N: usize> {
    value: [f32; N],
    target: [f32; N],
    step: [f32; N],
    left: u16,
}

impl<const N: usize> Smooth<N> {
    pub(super) fn new(value: [f32; N]) -> Self {
        Self {
            value,
            target: value,
            step: [0.0; N],
            left: 0,
        }
    }

    pub(super) fn set(&mut self, target: [f32; N]) {
        if self.target != target {
            self.target = target;
            self.step = std::array::from_fn(|i| (target[i] - self.value[i]) / f32::from(RAMP));
            self.left = RAMP;
        }
    }

    #[inline]
    pub(super) fn next(&mut self) -> [f32; N] {
        if self.left != 0 {
            self.left -= 1;
            if self.left == 0 {
                self.value = self.target;
            } else {
                for (v, delta) in self.value.iter_mut().zip(self.step) {
                    *v += delta;
                }
            }
        }
        self.value
    }
}

pub(super) fn bounded(value: f32, lo: f32, hi: f32, default: f32) -> f32 {
    if value.is_finite() {
        zap(value).clamp(lo, hi)
    } else {
        default
    }
}

/// Drop inaudible filter tails before they enter the subnormal range.
#[inline]
pub(super) fn zap(sample: f32) -> f32 {
    if sample.abs() < 1e-20 { 0.0 } else { sample }
}

#[inline]
pub(super) fn pcm(sample: f32) -> i16 {
    // Rust's saturating float-to-int cast also handles +1.0 (32768).
    (sample * 32768.0).round() as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_chain_messages_do_not_restart_a_ramp() {
        let mut knobs = Smooth::new([0.0, 1.0]);
        for n in 1..=RAMP {
            knobs.set([1.0, 0.0]);
            let [up, down] = knobs.next();
            let fraction = f32::from(n) / f32::from(RAMP);
            assert!((up - fraction).abs() < 1e-5 && (down - (1.0 - fraction)).abs() < 1e-5);
        }
        assert_eq!(knobs.next(), [1.0, 0.0]);
        knobs.set([0.0, 0.3]);
        for _ in 0..RAMP / 2 {
            knobs.next();
        }
        let before = knobs.value;
        knobs.set([1.0, 0.7]);
        let after = knobs.next();
        assert!(after[0] > before[0] && after[0] - before[0] < 0.002);
    }
}
