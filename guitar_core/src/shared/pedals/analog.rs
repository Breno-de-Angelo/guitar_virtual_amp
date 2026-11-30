use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FuzzParams {
    pub sustain: f32,
    pub bias: f32,
    pub tone: f32,
    pub level: f32,
}

impl Default for FuzzParams {
    fn default() -> Self {
        Self {
            sustain: 0.62,
            bias: 0.0,
            tone: 0.45,
            level: 0.52,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HarmonicTremoloParams {
    pub rate_hz: f32,
    pub depth: f32,
    pub crossover_hz: f32,
}

impl Default for HarmonicTremoloParams {
    fn default() -> Self {
        Self {
            rate_hz: 3.2,
            depth: 0.72,
            crossover_hz: 650.0,
        }
    }
}

/// Touch sensitivity and center frequency of the wah when no note is sounding.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EnvelopeFilterParams {
    pub sensitivity: f32,
    pub base_hz: f32,
    pub resonance: f32,
    pub release_ms: f32,
    pub mix: f32,
}

impl Default for EnvelopeFilterParams {
    fn default() -> Self {
        Self {
            sensitivity: 0.55,
            base_hz: 260.0,
            resonance: 2.0,
            release_ms: 140.0,
            mix: 0.8,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TapeEchoParams {
    pub time_ms: f32,
    pub feedback: f32,
    /// Depth of both the slow wow and fast flutter of the playback head.
    pub wow: f32,
    pub drive: f32,
    pub mix: f32,
}

impl Default for TapeEchoParams {
    fn default() -> Self {
        Self {
            time_ms: 300.0,
            feedback: 0.42,
            wow: 0.32,
            drive: 0.4,
            mix: 0.32,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpringReverbParams {
    /// Nominal low-frequency decay to -60 dB, in seconds.
    pub decay_s: f32,
    /// Dispersion: how far the high and low partials spread on each lap.
    pub drip: f32,
    pub tone: f32,
    pub mix: f32,
}

impl Default for SpringReverbParams {
    fn default() -> Self {
        Self {
            decay_s: 1.6,
            drip: 0.68,
            tone: 0.62,
            mix: 0.32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::pedals::{PedalDescription as D, PedalInstance};

    #[test]
    fn spring_preset_can_set_one_knob_and_inherit_the_rest() {
        let loaded: PedalInstance =
            serde_json::from_str(r#"{"SpringReverb":{"drip":0.9}}"#).unwrap();
        assert_eq!(
            loaded,
            D::SpringReverb(SpringReverbParams {
                drip: 0.9,
                ..Default::default()
            })
            .into()
        );
        let saved = serde_json::to_string(&loaded).unwrap();
        assert_eq!(
            loaded,
            serde_json::from_str::<PedalInstance>(&saved).unwrap()
        );
    }

    #[test]
    fn partial_palette_presets_load_defaults_and_round_trip_bypass() {
        let json = r#"[{"Fuzz":{"bias":-0.3},"enabled":false},{"EnvelopeFilter":{}},{"HarmonicTremolo":{"depth":0.1}},{"TapeEcho":{"time_ms":432.0}}]"#;
        let loaded: Vec<PedalInstance> = serde_json::from_str(json).unwrap();
        let mut expected = [
            D::Fuzz(FuzzParams {
                bias: -0.3,
                ..Default::default()
            }),
            D::EnvelopeFilter(Default::default()),
            D::HarmonicTremolo(HarmonicTremoloParams {
                depth: 0.1,
                ..Default::default()
            }),
            D::TapeEcho(TapeEchoParams {
                time_ms: 432.0,
                ..Default::default()
            }),
        ]
        .map(PedalInstance::new);
        expected[0].enabled = false;
        assert_eq!(loaded, expected);
        let saved = serde_json::to_string(&loaded).unwrap();
        assert_eq!(
            serde_json::from_str::<Vec<PedalInstance>>(&saved).unwrap(),
            loaded
        );
    }
}
