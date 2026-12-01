//! MIDI 1.0 input on the wire. Neither decoding nor clock tracking needs a device or a UI clock.

use super::MidiTrigger;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiEvent {
    /// Note-off and note-on with velocity zero both release the same note with value zero.
    Input(MidiTrigger, u8),
    Clock,
    Start,
    Continue,
    Stop,
}

/// One decoder per byte stream, not per callback: a callback can split or combine messages.
#[derive(Default)]
pub struct MidiDecoder {
    status: u8,
    first_data: Option<u8>,
}

impl MidiDecoder {
    /// Supplies one byte. Real-time bytes can occur anywhere, even inside SysEx or a partial CC.
    pub fn push(&mut self, byte: u8) -> Option<MidiEvent> {
        match byte {
            0xF8 => return Some(MidiEvent::Clock),
            0xFA => return Some(MidiEvent::Start),
            0xFB => return Some(MidiEvent::Continue),
            0xFC => return Some(MidiEvent::Stop),
            0xF9 | 0xFD..=0xFF => return None, // Other real-time bytes don't disturb running status.
            0x80..=0xF7 => {
                // System common, including SysEx start/end, cancels running status. Its data
                // is therefore ignored without buffering a payload. A new channel status also
                // resynchronizes an unterminated SysEx or an incomplete channel message.
                self.status = if byte < 0xF0 { byte } else { 0 };
                self.first_data = None;
                return None;
            }
            _ => {}
        }

        let channel = self.status & 0x0F;
        let (trigger, value) = match self.status >> 4 {
            0xC => (MidiTrigger::ProgramChange { channel }, byte),
            kind @ (0x8 | 0x9 | 0xB) => {
                let Some(key) = self.first_data.take() else {
                    self.first_data = Some(byte);
                    return None;
                };
                match kind {
                    0xB => (
                        MidiTrigger::ControlChange {
                            channel,
                            controller: key,
                        },
                        byte,
                    ),
                    _ => (
                        MidiTrigger::Note { channel, note: key },
                        if kind == 0x8 { 0 } else { byte },
                    ),
                }
            }
            _ => return None, // Stray data, SysEx/system common, pressure or pitch bend.
        };
        Some(MidiEvent::Input(trigger, value))
    }
}

const PPQN: usize = 24;
const US_PER_TICK_AT_1_BPM: u64 = 60_000_000 / PPQN as u64;
const MIN_BPM: u64 = 30;
const MAX_BPM: u64 = 300;
const MIN_PERIOD: u64 = US_PER_TICK_AT_1_BPM / MAX_BPM;
const MAX_PERIOD: u64 = US_PER_TICK_AT_1_BPM.div_ceil(MIN_BPM);
const WARMUP: usize = 4;
// Allow +/-3 ms timestamp jitter at either endpoint, including at the two tempo limits.
const SPAN_SLACK_US: u64 = 6_000;

/// Estimates quarter-note BPM from capture timestamps. Use a fresh tracker for a new input
/// generation or transport restart; MIDI timestamps have no shared epoch between connections.
#[derive(Clone, Debug, Default)]
pub struct ClockTracker {
    times: [u64; PPQN],
    next: usize,
    len: usize,
}

impl ClockTracker {
    /// Returns an estimate after four intervals. Measures up to one quarter note end to end:
    /// timestamp jitter in all the *intermediate* clocks cancels instead of being converted
    /// into tempo swings. A reversal, duplicate, long gap, or abrupt departure from a locked
    /// period starts over rather than turning a pause into a spurious tempo change.
    pub fn tick(&mut self, micros: u64) -> Option<f32> {
        let oldest = self.times[if self.len == PPQN { self.next } else { 0 }];
        if self.len != 0 {
            let last = self.times[(self.next + PPQN - 1) % PPQN];
            let delta = micros.saturating_sub(last);
            let jumped = self.len > WARMUP && {
                let period = (last - oldest) / (self.len - 1) as u64;
                delta.abs_diff(period) > period / 2 + SPAN_SLACK_US
            };
            if delta == 0 || delta > MAX_PERIOD * 3 / 2 || jumped {
                self.next = 0;
                self.len = 0;
            }
        }
        let intervals = self.len;
        self.times[self.next] = micros;
        self.next = (self.next + 1) % PPQN;
        self.len = (intervals + 1).min(PPQN);
        if intervals < WARMUP {
            return None;
        }
        let span = micros - oldest;
        let n = intervals as u64;
        // Allow endpoint jitter without pinning clearly out-of-range clocks to 30 or 300.
        if span + SPAN_SLACK_US < n * MIN_PERIOD || span > n * MAX_PERIOD + SPAN_SLACK_US {
            return None;
        }
        let bpm = (US_PER_TICK_AT_1_BPM * n) as f64 / span as f64;
        Some(bpm.clamp(MIN_BPM as f64, MAX_BPM as f64) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MidiEvent::{Clock, Continue, Input, Start, Stop};

    fn decode(decoder: &mut MidiDecoder, bytes: &[u8]) -> Vec<MidiEvent> {
        bytes.iter().filter_map(|&byte| decoder.push(byte)).collect()
    }

    #[test]
    fn running_status_survives_packet_boundaries_and_realtime() {
        let mut d = MidiDecoder::default();
        let cc = MidiTrigger::ControlChange {
            channel: 2,
            controller: 80,
        };
        let pc = MidiTrigger::ProgramChange { channel: 15 };
        assert_eq!(decode(&mut d, &[0xB2, 80, 0xFA]), [Start]);
        assert_eq!(
            decode(&mut d, &[127, 80, 0xF8, 0xFE, 0]),
            [Input(cc, 127), Clock, Input(cc, 0)]
        );
        assert_eq!(
            decode(&mut d, &[0xCF, 0xFB, 0, 0xFC, 127]),
            [Continue, Input(pc, 0), Stop, Input(pc, 127)]
        );
    }

    #[test]
    fn both_note_release_encodings_emit_zero() {
        let mut d = MidiDecoder::default();
        let note = MidiTrigger::Note { channel: 4, note: 60 };
        assert_eq!(
            decode(&mut d, &[0x94, 60, 19, 60, 0, 0x84, 60, 73]),
            [Input(note, 19), Input(note, 0), Input(note, 0)]
        );
    }

    #[test]
    fn sysex_and_system_common_cancel_running_status_but_not_realtime() {
        let mut d = MidiDecoder::default();
        let note = MidiTrigger::Note { channel: 1, note: 62 };
        let pc = MidiTrigger::ProgramChange { channel: 1 };
        assert!(decode(&mut d, &[24, 7, 0x91, 60, 0xF0, 0x7D, 1]).is_empty());
        assert_eq!(decode(&mut d, &[0xF8, 0, 0xFA, 2, 0xF7, 60, 127]), [Clock, Start]);
        assert_eq!(
            decode(&mut d, &[0x91, 62, 100, 0xF2, 1, 2, 62, 127]),
            [Input(note, 100)]
        );
        // Unsupported channel messages and a missing SysEx terminator can't leak old notes.
        assert_eq!(
            decode(&mut d, &[0xA1, 62, 9, 0xD1, 7, 0xE1, 0, 64, 0xF0, 7, 0xC1, 11]),
            [Input(pc, 11)]
        );
    }

    fn tick_time(i: u64, bpm: u64) -> u64 {
        // Script the sender independently of the tracker: 24 pulses per quarter note.
        let pulses_per_minute = 24 * bpm;
        (i * 60_000_000 + pulses_per_minute / 2) / pulses_per_minute
    }

    #[test]
    fn clock_relocks_after_pause_reversal_or_duplicate_and_at_tempo_limits() {
        let mut clock = ClockTracker::default();
        for (start, bpm) in [(0, 120), (9_000_000, 30), (0, 300)] {
            assert_eq!(clock.tick(start), None);
            for i in 1..=48 {
                let value = clock.tick(start + tick_time(i, bpm));
                if i < WARMUP as u64 {
                    assert!(value.is_none());
                } else {
                    assert!((value.unwrap() - bpm as f32).abs() < 0.01);
                }
            }
        }
        let last = tick_time(48, 300);
        assert!(clock.tick(last).is_none(), "duplicate timestamp starts a new window");
        for i in 1..=24 {
            let value = clock.tick(last + tick_time(i, 60));
            if i == 24 {
                assert_eq!(value, Some(60.0));
            }
        }
    }

    #[test]
    fn clock_recovers_from_a_missed_pulse_and_follows_a_tempo_step() {
        let mut clock = ClockTracker::default();
        for i in 0..=64 {
            if i != 38 {
                let value = clock.tick(tick_time(i, 120));
                if i == 39 {
                    assert!(value.is_none(), "a doubled interval at this tempo is a discontinuity");
                } else if i == 64 {
                    assert_eq!(value, Some(120.0));
                }
            }
        }
        let start = tick_time(64, 120);
        for i in 1..=24 {
            let value = clock.tick(start + tick_time(i, 180));
            if i == 24 {
                assert!((value.unwrap() - 180.0).abs() < 0.01);
            }
        }
        for bpm in [20, 400] {
            let mut clock = ClockTracker::default();
            for i in 0..=48 {
                let value = clock.tick(tick_time(i, bpm));
                if i >= 24 {
                    assert_eq!(value, None, "sustained {bpm} BPM is outside the metronome range");
                }
            }
        }
    }

    #[test]
    fn clock_seeded_timestamp_jitter_vs_single_intertick() {
        // A scripted capture, not a wall-clock timing test. Identical timestamps, settled
        // samples and 30..300 output limits for both estimators, including at the endpoints.
        const SEED: u32 = 0x4D49_4449;
        const SAMPLES: u64 = 480;
        for bpm in [30, 60, 90, 120, 180, 240, 300] {
            let mut rng = SEED;
            let mut clock = ClockTracker::default();
            let mut prev = 0;
            let (mut base_sum, mut base_max) = (0.0, 0.0_f64);
            let (mut track_sum, mut track_max) = (0.0, 0.0_f64);
            for i in 0..24 + SAMPLES {
                rng ^= rng << 13;
                rng ^= rng >> 17;
                rng ^= rng << 5;
                let micros = 1_000_000 + tick_time(i, bpm) + (rng % 3001) as u64 - 1500;
                let estimate = clock.tick(micros);
                if i >= 24 {
                    let single = (60_000_000.0 / (24.0 * (micros - prev) as f64)).clamp(30.0, 300.0);
                    let base_err = (single - bpm as f64).abs();
                    let track_err = (f64::from(estimate.expect("continuous clock")) - bpm as f64).abs();
                    base_sum += base_err;
                    base_max = base_max.max(base_err);
                    track_sum += track_err;
                    track_max = track_max.max(track_err);
                }
                prev = micros;
            }
            let (base_mae, track_mae) = (base_sum / SAMPLES as f64, track_sum / SAMPLES as f64);
            eprintln!(
                "{bpm} BPM, n={SAMPLES}, seed={SEED:#x}, +/-1500 us: intertick MAE/max {base_mae:.3}/{base_max:.3} BPM; tracker {track_mae:.3}/{track_max:.3} BPM"
            );
            assert!(track_mae < base_mae / 10.0 && track_max < 5.0, "at {bpm} BPM");
        }
    }
}
