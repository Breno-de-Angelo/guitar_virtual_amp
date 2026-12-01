use crate::{
    backend::{pedals::pedal::Pedal, ring_buffer::RingBuffer},
    shared::{
        config::GLOBAL_CONFIG,
        pedals::{DelayParams, PedalDescription},
    },
};

pub struct Delay {
    buffer: RingBuffer<f32>,
    params: DelayParams,
    delay_samples: usize,
    last_feedback: f32,
}

impl Delay {
    /// Imported presets may not have gone through the pedalboard knobs.
    fn bounded(mut params: DelayParams) -> DelayParams {
        params.taps = params.taps.clamp(1, 8);
        params.delay_ms = if params.delay_ms.is_finite() { params.delay_ms.clamp(1.0, 2000.0) } else { 2000.0 };
        params
    }

    fn samples_for(delay_ms: f32) -> usize {
        ((delay_ms / 1000.0) * GLOBAL_CONFIG.sample_rate)
            .round()
            .max(1.0) as usize
    }

    pub fn new(params: DelayParams) -> Self {
        let params = Self::bounded(params);
        Self {
            // The Time and Taps knobs can move during a sustained note. Reserve their
            // full horizon once; even the eighth tap of a 30 BPM quarter must be audible.
            buffer: RingBuffer::new(Self::samples_for(2000.0) * 8),
            delay_samples: Self::samples_for(params.delay_ms),
            params,
            last_feedback: 0.0,
        }
    }
}

impl Pedal for Delay {
    fn update_in_place(&mut self, description: &PedalDescription) -> bool {
        let PedalDescription::Delay(params) = description else {
            return false;
        };
        // Move the read taps, not the recorded audio or the feedback filter.
        let params = Self::bounded(*params);
        self.delay_samples = Self::samples_for(params.delay_ms);
        self.params = params;
        true
    }

    fn apply_effect(&mut self, input: i16) -> i16 {
        let input_f = input as f32;

        // Multi-tap: somar taps com múltiplos do delay principal
        let mut delayed_sum = 0.0_f32;
        for tap in 1..=self.params.taps {
            let tap_delay = self.delay_samples * tap;
            if self.buffer.len() >= tap_delay {
                delayed_sum += self.buffer[self.buffer.len() - tap_delay];
            }
        }
        delayed_sum *= self.params.gain / self.params.taps as f32;

        // Feedback com filtro passa-baixa (damping)
        let feedback_sample = delayed_sum * self.params.feedback;
        let filtered_feedback = self.last_feedback * (1.0 - self.params.damping)
            + feedback_sample * self.params.damping;
        self.last_feedback = filtered_feedback;

        // Escrever no buffer
        self.buffer.push(input_f + filtered_feedback);

        // Mix wet/dry
        let wet = self.params.mix.clamp(0.0, 1.0);
        let dry = 1.0 - wet;
        let out_f = input_f * dry + delayed_sum * wet;

        out_f.clamp(-32768.0, 32767.0) as i16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_second_delay_plays_every_selected_tap() {
        let mut pedal = Delay::new(DelayParams {
            delay_ms: 2000.0, taps: 2, feedback: 0.0, gain: 1.0, mix: 1.0, ..Default::default()
        });
        assert_eq!(pedal.apply_effect(12_000), 0);
        let echoes: Vec<_> = (1..=192_000).filter_map(|i| {
            let sample = pedal.apply_effect(0);
            (sample != 0).then_some((i, sample))
        }).collect();
        assert_eq!(echoes, [(96_000, 6000), (192_000, 6000)]);
    }

    #[test]
    fn imported_values_cannot_request_unbounded_history_or_zero_taps() {
        for (taps, expected) in [(0, 1), (usize::MAX, 8)] {
            let delay = Delay::new(DelayParams { delay_ms: f32::MAX, taps, ..Default::default() });
            assert_eq!((delay.delay_samples, delay.params.taps), (96_000, expected));
        }
    }

    #[test]
    fn midi_slowest_clock_and_maximum_taps_are_audible() {
        let mut delay = Delay::new(DelayParams { delay_ms: 2000.0, taps: 8, gain: 1.0, mix: 1.0, feedback: 0.0, damping: 0.0 });
        let quarter = Delay::samples_for(2000.0);
        assert_eq!(delay.apply_effect(16_000), 0);
        let mut echoes = Vec::new();
        for sample in 1..=8 * quarter {
            let out = delay.apply_effect(0);
            if out != 0 { echoes.push((sample, out)); }
        }
        assert_eq!(echoes, (1..=8).map(|tap| (tap * quarter, 2000)).collect::<Vec<_>>());
    }

    #[test]
    fn retiming_a_pending_echo_keeps_the_audio_and_feedback_history() {
        let params = DelayParams {
            delay_ms: 10.0,
            taps: 1,
            gain: 1.0,
            mix: 1.0,
            feedback: 0.5,
            damping: 0.5,
        };
        let mut delay = Delay::new(params);
        assert_eq!(delay.apply_effect(12_000), 0);
        let retimed = DelayParams {
            delay_ms: 5.0,
            gain: 0.5,
            ..params
        };
        let span = (0.005 * GLOBAL_CONFIG.sample_rate).round() as usize;
        for _ in 1..span {
            assert_eq!(delay.apply_effect(0), 0);
        }
        assert!(delay.update_in_place(&PedalDescription::Delay(retimed)));
        assert_eq!(delay.apply_effect(0), 6000);
        // Stop feeding new echoes back, but let the damping filter ring out.
        let tail = DelayParams {
            feedback: 0.0,
            gain: 1.0,
            ..retimed
        };
        assert!(delay.update_in_place(&PedalDescription::Delay(tail)));
        for _ in 1..span {
            assert_eq!(delay.apply_effect(0), 0);
        }
        assert_eq!(delay.apply_effect(0), 1500);
        assert_eq!(delay.apply_effect(0), 750);
    }
}
