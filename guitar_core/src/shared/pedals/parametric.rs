use crate::shared::config::GLOBAL_CONFIG;
use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EqBandParams {
    pub frequency_hz: f32,
    pub gain_db: f32,
    pub q: f32,
}
impl Default for EqBandParams {
    fn default() -> Self {
        Self {
            frequency_hz: 320.0,
            gain_db: 0.0,
            q: 1.0,
        }
    }
}
impl EqBandParams {
    pub const MIN_HZ: f32 = 40.0;
    pub const MAX_HZ: f32 = 10_000.0;
    pub const MAX_DB: f32 = 12.0;
    pub const MIN_Q: f32 = 0.35;
    pub const MAX_Q: f32 = 8.0;
    /// Trapezoidal SVF tuning, damping and bandpass output multiplier. This
    /// realizes the same peaking response as the bilinear RBJ bell.
    pub(crate) fn coefficients(self) -> [f32; 3] {
        let finite =
            |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        let f = finite(self.frequency_hz, Self::MIN_HZ, Self::MAX_HZ, 320.0);
        let gain = finite(self.gain_db, -Self::MAX_DB, Self::MAX_DB, 0.0);
        let a = 10_f32.powf(gain / 40.0);
        let k = 1.0 / (a * finite(self.q, Self::MIN_Q, Self::MAX_Q, 1.0));
        [
            (std::f32::consts::PI * f / GLOBAL_CONFIG.sample_rate).tan(),
            k,
            k * (a * a - 1.0),
        ]
    }
}
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParametricEqParams {
    pub bands: [EqBandParams; 2],
}
impl Default for ParametricEqParams {
    fn default() -> Self {
        Self {
            bands: [
                EqBandParams::default(),
                EqBandParams {
                    frequency_hz: 2400.0,
                    ..Default::default()
                },
            ],
        }
    }
}
impl ParametricEqParams {
    /// Steady-state magnitude of the two cascaded sections, before PCM clipping.
    pub fn response_db(&self, hz: f32) -> f32 {
        let u = (std::f64::consts::PI
            * f64::from(hz.clamp(EqBandParams::MIN_HZ, EqBandParams::MAX_HZ))
            / f64::from(GLOBAL_CONFIG.sample_rate))
        .tan();
        self.bands
            .iter()
            .map(|b| {
                let [g, k, m] = b.coefficients().map(f64::from);
                let x = (g * g - u * u).powi(2);
                let y = g * u;
                (10.0 * ((x + ((k + m) * y).powi(2)) / (x + (k * y).powi(2))).log10()) as f32
            })
            .sum()
    }
}
