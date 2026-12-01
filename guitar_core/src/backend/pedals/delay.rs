use crate::{
    backend::{pedals::pedal::Pedal, ring_buffer::RingBuffer},
    shared::{config::GLOBAL_CONFIG, pedals::DelayParams},
};

pub struct Delay {
    buffer: RingBuffer<f32>,
    params: DelayParams,
    delay_samples: usize,
    last_feedback: f32,
}

impl Delay {
    pub fn new(mut params: DelayParams) -> Self {
        // Imported presets may not have gone through the pedalboard knobs.
        params.taps = params.taps.clamp(1, 8);
        let delay_samples = ((params.delay_ms.clamp(1.0, 2000.0) / 1000.0) * GLOBAL_CONFIG.sample_rate)
            .round()
            .max(1.0) as usize;

        Self {
            // A 30 BPM quarter alone takes 96,000 frames; retain every selected tap.
            buffer: RingBuffer::new(delay_samples * params.taps),
            params,
            delay_samples,
            last_feedback: 0.0,
        }
    }
}

impl Pedal for Delay {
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
}
