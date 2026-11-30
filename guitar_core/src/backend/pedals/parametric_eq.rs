use super::{
    pedal::Pedal,
    smooth::{Smooth, pcm, zap},
};
use crate::shared::pedals::{EqBandParams, ParametricEqParams, PedalDescription};

struct Bell {
    knobs: Smooth<3>,
    s1: f32,
    s2: f32,
}
impl Bell {
    fn new(p: EqBandParams) -> Self {
        Self {
            knobs: Smooth::new(p.coefficients()),
            s1: 0.0,
            s2: 0.0,
        }
    }
    fn tick(&mut self, x: f32) -> f32 {
        let [g, k, m] = self.knobs.next();
        let v = (self.s1 + g * (x - self.s2)) / (1.0 + g * (g + k));
        self.s1 = zap(2.0 * v - self.s1);
        self.s2 = zap(self.s2 + 2.0 * g * v);
        // Zero gain gives exactly the input, even with charged integrators.
        x + m * v
    }
}
pub struct ParametricEq {
    bells: [Bell; 2],
}
impl ParametricEq {
    pub fn new(p: ParametricEqParams) -> Self {
        Self {
            bells: p.bands.map(Bell::new),
        }
    }
    fn process(&mut self, x: f32) -> f32 {
        let y = self.bells[0].tick(x);
        self.bells[1].tick(y)
    }
}
impl Pedal for ParametricEq {
    fn apply_effect(&mut self, input: i16) -> i16 {
        pcm(self.process(f32::from(input) / 32768.0))
    }
    fn update_in_place(&mut self, d: &PedalDescription) -> bool {
        let PedalDescription::ParametricEq(p) = d else {
            return false;
        };
        for (bell, band) in self.bells.iter_mut().zip(p.bands) {
            bell.knobs.set(band.coefficients());
        }
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parametric_flat_is_exact_and_extreme_controls_recover() {
        let mut eq = ParametricEq::new(Default::default());
        for x in i16::MIN..=i16::MAX {
            assert_eq!(eq.apply_effect(x), x);
        }
        for v in [f32::NAN, f32::MIN, f32::MAX] {
            let p = ParametricEqParams {
                bands: [EqBandParams {
                    frequency_hz: v,
                    gain_db: v,
                    q: v,
                }; 2],
            };
            assert!(eq.update_in_place(&PedalDescription::ParametricEq(p)));
            for n in 0..72000 {
                let x = match n / 8000 {
                    0 => 1.0,
                    1 => -1.0,
                    2 if n % 2 == 0 => 1.0,
                    2 => -1.0,
                    _ => 0.0,
                };
                let y = eq.process(x);
                assert!(y.is_finite() && y.abs() < 40.0);
                if n == 71999 {
                    assert_eq!(pcm(y), 0)
                }
            }
        }
    }
}
