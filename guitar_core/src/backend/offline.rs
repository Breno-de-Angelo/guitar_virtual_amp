//! Offline rendering through a pedal chain: plays recorded audio through a
//! preset exactly as the live signal would go (48 kHz, i16, 256-sample
//! blocks), for benchmarks and for training data with amp tones.

use super::pedals::pedal::PedalChain;
use crate::shared::pedals::{PedalDescription, PedalInstance};
use crate::shared::preset::Preset;

/// The live chain's sample rate.
pub const RENDER_RATE: u32 = 48_000;

/// The factory preset called `name` (case-insensitive).
pub fn factory_preset(name: &str) -> Option<Preset> {
    crate::shared::factory_presets::factory_presets()
        .into_iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
}

/// Scales the drive of every distortion and amp pedal by `factor`, for
/// more tones from one preset.
pub fn scale_drive(pedals: &mut [PedalInstance], factor: f32) {
    for p in pedals {
        match &mut p.description {
            PedalDescription::Distortion(d) => d.drive = (d.drive * factor).clamp(0.0, 10.0),
            PedalDescription::Amp(a) => a.gain = (a.gain * factor).clamp(0.0, 10.0),
            _ => {}
        }
    }
}

/// `input` (mono, [`RENDER_RATE`]) through `pedals`. The input is scaled to
/// about the RMS of a guitar DI (-20 dBFS) so noise gates and drive act as
/// they do live; peaks are clipped to i16. Returns mono at [`RENDER_RATE`].
pub fn render(pedals: Vec<PedalInstance>, input: &[f32]) -> Vec<f32> {
    render_at(pedals, input, 0.1)
}

/// How the input drives the pedals. A plain `f32` retains the research
/// renderer’s historical RMS scaling; recorded PCM must not be normalized.
#[derive(Clone, Copy, Debug)]
pub enum RenderLevel {
    Rms(f32),
    /// `input` is signed PCM16 divided by 32768, including -1.0 = -32768.
    Recorded,
}

impl From<f32> for RenderLevel {
    fn from(level: f32) -> Self { Self::Rms(level) }
}

pub(super) const RENDER_BLOCK: usize = 256;

/// Shared stateful PCM path for `render_at` and the streaming WAV reamper.
/// A live looper is transport/session state, not part of an offline tone.
pub(super) struct OfflineChain(PedalChain);

impl OfflineChain {
    /// Create an isolated render of a recorded take, not the looper's live transport.
    pub(super) fn recorded(mut pedals: Vec<PedalInstance>) -> Self {
        for pedal in &mut pedals {
            if let PedalDescription::Looper(params) = &mut pedal.description {
                params.session = None;
                params.take_session = None;
                params.command = crate::shared::pedals::LooperCommand::Idle;
            }
        }
        Self(PedalChain::from_description(pedals))
    }

    pub(super) fn render_block(&mut self, block: &mut [i16]) {
        debug_assert!(block.len() <= RENDER_BLOCK);
        self.0.process_block(block);
    }
}

/// [`render`] with either a target RMS level or the exact recorded DI drive.
/// Output is always PCM16 divided by 32768.
pub fn render_at(pedals: Vec<PedalInstance>, input: &[f32], level: impl Into<RenderLevel>) -> Vec<f32> {
    let level = level.into();
    let mut samples: Vec<i16> = match level {
        RenderLevel::Rms(level) => {
            let rms = (input.iter().map(|s| s * s).sum::<f32>() / input.len().max(1) as f32)
                .sqrt()
                .max(1e-6);
            input.iter().map(|s| (s / rms * level * 32767.0).clamp(-32767.0, 32767.0) as i16).collect()
        }
        RenderLevel::Recorded => input.iter().map(|s| (s * 32768.0).round() as i16).collect(),
    };
    let mut chain = match level {
        RenderLevel::Recorded => OfflineChain::recorded(pedals),
        RenderLevel::Rms(_) => OfflineChain(PedalChain::from_description(pedals)),
    };
    for block in samples.chunks_mut(RENDER_BLOCK) {
        chain.render_block(block);
    }
    samples.iter().map(|s| *s as f32 / 32768.0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_drive_round_trips_pcm_but_float_levels_still_set_rms() {
        let samples = [i16::MIN, -1, 0, 1, i16::MAX];
        let input = samples.map(|s| s as f32 / 32768.0);
        assert_eq!(render_at(Vec::new(), &input, RenderLevel::Recorded), input);
        let quiet = [-0.01, 0.01];
        let rms: f32 = 0.25;
        assert_eq!(render_at(Vec::new(), &quiet, rms), [-8191.0 / 32768.0, 8191.0 / 32768.0]);
    }

    #[test]
    fn distortion_presets_add_harmonics() {
        let n = RENDER_RATE as usize;
        let sine: Vec<f32> = (0..n)
            .map(|i| (std::f32::consts::TAU * 110.0 * i as f32 / RENDER_RATE as f32).sin() * 0.1)
            .collect();
        let preset = factory_preset("metal high gain").unwrap();
        let out = render(preset.pedals, &sine);
        assert_eq!(out.len(), n);
        // Energy away from 110 Hz: a clean sine has none.
        let at = |f: f32| {
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for (i, v) in out.iter().enumerate().skip(n / 2) {
                let ph = std::f32::consts::TAU * f * i as f32 / RENDER_RATE as f32;
                re += v * ph.cos();
                im += v * ph.sin();
            }
            (re * re + im * im).sqrt()
        };
        assert!(
            at(330.0) > 0.01 * at(110.0),
            "{} vs {}",
            at(330.0),
            at(110.0)
        );
        let mut gentler = factory_preset("metal high gain").unwrap().pedals;
        scale_drive(&mut gentler, 0.5);
        assert_ne!(gentler, factory_preset("metal high gain").unwrap().pedals);
    }
}
