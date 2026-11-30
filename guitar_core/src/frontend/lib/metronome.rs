use std::time::{Duration, Instant};

const MIN_BPM: f32 = 30.0;
const MAX_BPM: f32 = 300.0;
/// Taps older than this are considered a new tapping sequence, not a
/// continuation of the previous one.
const TAP_TIMEOUT: Duration = Duration::from_secs(2);

/// Tempo state driving the metronome UI panel: current BPM, running/stopped
/// transport, tap-tempo averaging, and beat-tick detection so time-based
/// pedals (Delay/Tremolo) can be synced to it. The audible click and the
/// beat lights are driven by the audio thread (`backend::capture`).
pub struct Metronome {
    pub bpm: f32,
    pub running: bool,
    tap_times: Vec<Instant>,
}

impl Default for Metronome {
    fn default() -> Self {
        Self::new()
    }
}

impl Metronome {
    pub fn new() -> Self {
        Self {
            bpm: 120.0,
            running: false,
            tap_times: Vec::new(),
        }
    }

    /// Records a tap and, once at least two taps are within `TAP_TIMEOUT` of
    /// each other, updates `bpm` to the average interval between them.
    pub fn tap(&mut self) {
        self.tap_at(Instant::now());
    }

    /// MIDI may be dispatched several frames after the callback received it.
    pub(crate) fn tap_at(&mut self, now: Instant) {
        // A local key/button can already have supplied a newer tap.
        if self.tap_times.last().is_some_and(|last| now <= *last) { return; }
        self.tap_times
            .retain(|t| now.duration_since(*t) <= TAP_TIMEOUT);
        self.tap_times.push(now);

        if self.tap_times.len() >= 2 {
            let intervals: Vec<f64> = self
                .tap_times
                .windows(2)
                .map(|w| w[1].duration_since(w[0]).as_secs_f64())
                .collect();
            let avg_secs = intervals.iter().sum::<f64>() / intervals.len() as f64;
            if avg_secs > 0.0 {
                self.bpm = (60.0 / avg_secs).clamp(MIN_BPM as f64, MAX_BPM as f64) as f32;
            }
        }
    }

    pub fn start(&mut self) {
        self.running = true;
    }

    pub fn stop(&mut self) {
        self.running = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_tempo_computes_bpm_from_interval() {
        let mut metronome = Metronome::new();
        // Explicit times: a real sleep overran on a busy macOS CI runner.
        let start = Instant::now();
        metronome.tap_at(start);
        metronome.tap_at(start + Duration::from_millis(500));

        // 500ms between taps -> 120 BPM.
        assert!(
            (metronome.bpm - 120.0).abs() < 10.0,
            "expected ~120 BPM, got {}",
            metronome.bpm
        );
    }

    #[test]
    fn thirty_bpm_is_reachable_and_a_later_tap_starts_over() {
        let mut m = Metronome::new();
        let start = Instant::now();
        m.tap_at(start);
        m.tap_at(start + Duration::from_secs(2));
        assert_eq!(m.bpm, 30.0);
        m.tap_at(start + Duration::from_secs(5));
        m.tap_at(start + Duration::from_millis(5500));
        assert_eq!(m.bpm, 120.0);
    }

    #[test]
    fn a_delayed_midi_tap_does_not_reorder_a_newer_local_tap() {
        let mut m = Metronome::new();
        let start = Instant::now();
        m.tap_at(start);
        m.tap_at(start + Duration::from_millis(500));
        m.tap_at(start + Duration::from_millis(250)); // queued before the local tap
        m.tap_at(start + Duration::from_millis(500)); // duplicate timestamp
        m.tap_at(start + Duration::from_secs(1));
        assert_eq!(m.bpm, 120.0);
    }

    #[test]
    fn single_tap_does_not_change_bpm() {
        let mut metronome = Metronome::new();
        let initial = metronome.bpm;
        metronome.tap();
        assert_eq!(metronome.bpm, initial);
    }
}
