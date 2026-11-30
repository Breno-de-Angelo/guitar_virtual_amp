use serde::{Deserialize, Serialize};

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
