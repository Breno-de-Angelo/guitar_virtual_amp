use std::f32::consts::TAU;

use super::{
    pedal::Pedal,
    smooth::{Smooth, bounded, pcm, zap},
};
use crate::shared::{
    config::GLOBAL_CONFIG,
    pedals::{PedalDescription, TapeEchoParams},
};

const SAMPLES_PER_MS: f32 = GLOBAL_CONFIG.sample_rate / 1000.0;
const MAX_TIME_MS: f32 = 650.0;
const WOW_MS: f32 = 2.4;
const FLUTTER_MS: f32 = 0.22;
// Include both excursions and the older of the two interpolation samples.
const TAPE_LEN: usize =
    (((MAX_TIME_MS + WOW_MS + FLUTTER_MS) * SAMPLES_PER_MS) as usize + 2).next_power_of_two();
const MASK: usize = TAPE_LEN - 1;

fn targets(p: &TapeEchoParams) -> [f32; 5] {
    [
        bounded(p.time_ms, 35.0, MAX_TIME_MS, 300.0) * SAMPLES_PER_MS,
        bounded(p.feedback, 0.0, 0.85, 0.42),
        bounded(p.wow, 0.0, 1.0, 0.32),
        bounded(p.drive, 0.0, 1.0, 0.4),
        bounded(p.mix, 0.0, 1.0, 0.32),
    ]
}

fn oscillator(phase: &mut f32, hz: f32) -> f32 {
    let value = phase.sin();
    *phase += hz * (TAU / GLOBAL_CONFIG.sample_rate);
    if *phase >= TAU {
        *phase -= TAU;
    }
    value
}

// Below the knee the tape is linear. Above it the slope starts at unity and
// falls smoothly toward zero; even sustained DC cannot record more than ±1.
fn saturate(x: f32, drive: f32) -> f32 {
    let knee = 0.85 - 0.75 * drive;
    let over = x.abs() - knee;
    if over <= 0.0 {
        return x;
    }
    let room = 1.0 - knee;
    (knee + room * over / (room + over)).copysign(x)
}

/// Mono tape delay with a continuously moving playback head. The tape is
/// inline (128 KiB at 48 kHz), so boxing the pedal also allocates its memory.
pub struct TapeEcho {
    tape: [f32; TAPE_LEN],
    write: usize,
    controls: Smooth<5>,
    motor_lag: f32,
    wow_phase: f32,
    flutter_phase: f32,
    playback: f32,
    lowpass_alpha: f32,
}

impl TapeEcho {
    pub fn new(params: TapeEchoParams) -> Self {
        let controls = targets(&params);
        Self {
            tape: [0.0; TAPE_LEN],
            write: 0,
            controls: Smooth::new(controls),
            motor_lag: controls[0],
            wow_phase: 0.0,
            flutter_phase: 0.0,
            playback: 0.0,
            lowpass_alpha: 1.0 - (-TAU * 4200.0 / GLOBAL_CONFIG.sample_rate).exp(),
        }
    }

    // Read before writing: an integer lag of D plays sample zero on frame D.
    fn read_head(&self, lag: f32) -> f32 {
        let whole = lag as usize;
        let frac = lag - whole as f32;
        let near = self.write.wrapping_sub(whole) & MASK;
        let far = near.wrapping_sub(1) & MASK;
        self.tape[near] + frac * (self.tape[far] - self.tape[near])
    }

    fn process(&mut self, input: f32) -> f32 {
        let [lag, feedback, wow, drive, mix] = self.controls.next();
        // A full-range knob edit is far too fast for a 10 ms delay-time ramp.
        // Limit the unmodulated head to 0.5x..1.5x playback speed instead.
        self.motor_lag += (lag - self.motor_lag).clamp(-0.5, 0.5);
        let sway = WOW_MS * oscillator(&mut self.wow_phase, 0.63)
            + FLUTTER_MS * oscillator(&mut self.flutter_phase, 6.7);
        let head = self.read_head(self.motor_lag + wow * SAMPLES_PER_MS * sway);

        // Playback loses treble on *each* trip around the loop. Only fresh
        // input gets record gain: the loop's small-signal gain stays <= 0.85.
        self.playback = zap(self.playback + self.lowpass_alpha * (head - self.playback));
        let record = input * (1.0 + drive) + feedback * self.playback;
        self.tape[self.write] = zap(saturate(record, drive));
        self.write = (self.write + 1) & MASK;
        input * (1.0 - mix) + self.playback * mix
    }
}

impl Pedal for TapeEcho {
    fn apply_effect(&mut self, input: i16) -> i16 {
        let dry = f32::from(input) / 32768.0;
        let output = self.process(dry);
        // Keep recording when dry, without requantizing an unchanged sample.
        if output == dry { input } else { pcm(output) }
    }

    fn update_in_place(&mut self, description: &PedalDescription) -> bool {
        let PedalDescription::TapeEcho(params) = description else {
            return false;
        };
        self.controls.set(targets(params));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wet_at(time_ms: f32) -> TapeEchoParams {
        TapeEchoParams {
            time_ms,
            feedback: 0.0,
            wow: 0.0,
            drive: 0.0,
            mix: 1.0,
        }
    }

    fn checked_sample(echo: &mut TapeEcho, input: f32) -> f32 {
        let y = echo.process(input);
        // Check the float path: PCM clipping/casting could mask overflow or NaN.
        assert!(y.abs() <= 1.000_001, "unbounded raw output: {y}");
        y
    }

    #[test]
    fn malformed_and_extreme_controls_are_sanitized_before_smoothing() {
        let bad = TapeEchoParams {
            time_ms: f32::NAN,
            feedback: f32::INFINITY,
            wow: f32::NEG_INFINITY,
            drive: f32::NAN,
            mix: f32::NAN,
        };
        let high = TapeEchoParams {
            time_ms: f32::MAX,
            feedback: f32::MAX,
            wow: f32::MAX,
            drive: f32::MAX,
            mix: f32::MAX,
        };
        let low = TapeEchoParams {
            time_ms: f32::MIN,
            feedback: f32::MIN,
            wow: f32::MIN,
            drive: f32::MIN,
            mix: f32::MIN,
        };
        assert_eq!(
            targets(&bad),
            [300.0 * SAMPLES_PER_MS, 0.42, 0.32, 0.4, 0.32]
        );
        assert_eq!(
            targets(&high),
            [650.0 * SAMPLES_PER_MS, 0.85, 1.0, 1.0, 1.0]
        );
        assert_eq!(targets(&low), [35.0 * SAMPLES_PER_MS, 0.0, 0.0, 0.0, 0.0]);

        let mut echo = TapeEcho::new(bad);
        assert!((checked_sample(&mut echo, 1.0) - 0.68).abs() < 1e-6);
        for p in [
            high,
            low,
            TapeEchoParams {
                time_ms: f32::NAN,
                ..wet_at(35.0)
            },
        ] {
            assert!(echo.update_in_place(&PedalDescription::TapeEcho(p)));
            for i in 0..2 * TAPE_LEN {
                checked_sample(&mut echo, if i % 2 == 0 { 1.0 } else { -1.0 });
            }
        }
    }

    #[test]
    fn silence_full_scale_and_dc_remain_bounded_and_tail_dies_away() {
        let mut echo = TapeEcho::new(TapeEchoParams {
            feedback: 0.85,
            wow: 1.0,
            drive: 1.0,
            ..wet_at(35.0)
        });
        let period = (35.0 * SAMPLES_PER_MS) as usize;
        for _ in 0..2 * period {
            assert_eq!(echo.process(0.0), 0.0);
        }
        for i in 0..8 * period {
            checked_sample(&mut echo, if i % 2 == 0 { 1.0 } else { -1.0 });
        }
        for dc in [-1.0, 1.0] {
            let mut last = 0.0;
            for _ in 0..10 * period {
                last = checked_sample(&mut echo, dc);
            }
            assert!(dc * last > 0.5, "missing full-scale echo: {last}");
        }
        let mut end_peak = 0.0_f32;
        for i in 0..60 * period {
            let y = checked_sample(&mut echo, 0.0);
            if i >= 59 * period {
                end_peak = end_peak.max(y.abs());
            }
        }
        assert!(end_peak < 0.001, "feedback latched after DC: {end_peak}");
    }

    #[test]
    fn zero_mix_is_bit_exact_over_the_entire_pcm_range() {
        let settings = |mix| TapeEchoParams {
            feedback: 0.85,
            wow: 1.0,
            drive: 1.0,
            mix,
            ..wet_at(35.0)
        };
        let mut echo = TapeEcho::new(settings(0.0));
        for x in i16::MIN..=i16::MAX {
            assert_eq!(echo.apply_effect(x), x);
        }
        // Dial the wet signal back in. The tape recorded the loud end of the
        // ramp even while dry, and the mix must fade in rather than jump.
        assert!(echo.update_in_place(&PedalDescription::TapeEcho(settings(1.0))));
        assert!(echo.process(0.0).abs() < 0.01);
        for _ in 0..(10.0 * SAMPLES_PER_MS) as usize {
            echo.process(0.0);
        }
        assert!(echo.process(0.0) > 0.4);
    }

    #[test]
    fn unmodulated_first_repeat_is_on_time_at_both_limits_and_default() {
        for ms in [35.0, 300.0, 650.0] {
            let mut echo = TapeEcho::new(wet_at(ms));
            let delay = (ms * SAMPLES_PER_MS) as usize;
            for i in 0..delay {
                assert_eq!(echo.process(if i == 0 { 0.5 } else { 0.0 }), 0.0);
            }
            assert!(echo.process(0.0) > 0.1, "missing echo at frame {delay}");
            for _ in 1..delay {
                echo.process(0.0);
            }
            assert!(echo.process(0.0).abs() < 1e-7, "unexpected second repeat");
        }
    }

    // One short sine burst then silence; measure the settled middle of the dry
    // burst and each of three isolated repeats. No stored audio or large arrays.
    fn burst_rms(hz: f32, level: f32, drive: f32) -> [f32; 4] {
        let mut echo = TapeEcho::new(TapeEchoParams {
            feedback: 0.7,
            drive,
            ..wet_at(50.0)
        });
        let period = (50.0 * SAMPLES_PER_MS) as usize;
        let mut sums = [0.0; 4];
        for i in 0..3 * period + 640 {
            let pass = i / period;
            let offset = i % period;
            let x = if i < 640 {
                level * (TAU * hz * i as f32 / GLOBAL_CONFIG.sample_rate).sin()
            } else {
                0.0
            };
            let y = echo.process(x);
            if (128..640).contains(&offset) {
                let sample = if pass == 0 { x } else { y };
                sums[pass] += sample * sample;
            }
        }
        sums.map(|s| (s / 512.0).sqrt())
    }

    #[test]
    fn repeats_decay_and_lose_more_treble_with_every_pass() {
        let low = burst_rms(375.0, 0.2, 0.0);
        let high = burst_rms(9000.0, 0.2, 0.0);
        println!("RMS [dry, first, second, third]: 375 Hz {low:?}, 9 kHz {high:?}");
        assert!(low[1] > 0.9 * low[0] && high[1] < 0.65 * high[0]);
        for n in 2..=3 {
            assert!((0.6..0.75).contains(&(low[n] / low[n - 1])));
            assert!((0.15..0.45).contains(&(high[n] / high[n - 1])));
        }
    }

    #[test]
    fn drive_compresses_loud_hits_not_just_the_output_level() {
        let gain = |level, drive| {
            let [dry, first, ..] = burst_rms(375.0, level, drive);
            first / dry
        };
        let clean = gain(1.0, 0.0) / gain(0.04, 0.0);
        let driven = gain(1.0, 1.0) / gain(0.04, 1.0);
        println!("loud/quiet echo gain: clean {clean:.3}, driven {driven:.3}");
        assert!(clean > 0.9 && driven > 0.0 && driven < 0.7 * clean);
    }

    // Track the arrival time of clicks spaced 20 ms apart. The peak-to-peak
    // drift captures slow wow; second differences reject a steady/slow sweep
    // and reveal the faster flutter. Keep only the last two observations.
    fn head_motion(wow: f32) -> (i32, f32) {
        let mut echo = TapeEcho::new(TapeEchoParams {
            wow,
            ..wet_at(50.0)
        });
        let spacing = (20.0 * SAMPLES_PER_MS) as usize;
        let start = (50.0 * SAMPLES_PER_MS) as usize - spacing / 2;
        let clicks = 150;
        let (mut lo, mut hi) = (i32::MAX, i32::MIN);
        let (mut peak, mut pos, mut last, mut last_delta) = (0.0, 0, 0, 0);
        let mut bend_energy = 0.0;
        for i in 0..start + clicks * spacing {
            let y = echo.process(if i % spacing == 0 { 0.5 } else { 0.0 });
            if i < start {
                continue;
            }
            let offset = (i - start) % spacing;
            if y > peak {
                peak = y;
                pos = offset as i32;
            }
            if offset + 1 == spacing {
                assert!(peak > 0.05, "lost click");
                lo = lo.min(pos);
                hi = hi.max(pos);
                let delta = pos - last;
                if (i - start) / spacing >= 2 {
                    bend_energy += ((delta - last_delta) as f32).powi(2);
                }
                last = pos;
                last_delta = delta;
                peak = 0.0;
            }
        }
        (hi - lo, (bend_energy / (clicks - 2) as f32).sqrt())
    }

    #[test]
    fn wow_moves_the_echo_in_time_and_flutter_rides_on_top() {
        assert_eq!(head_motion(0.0), (0, 0.0));
        let (span, bend) = head_motion(1.0);
        println!("click arrival span: {span} samples, second-difference RMS: {bend:.2} samples");
        assert!(span as f32 > 3.0 * SAMPLES_PER_MS);
        assert!(bend > 0.05 * SAMPLES_PER_MS);
    }

    #[test]
    fn live_time_edit_glides_without_erasing_the_recorded_tail() {
        let settings = |ms| TapeEchoParams {
            feedback: 0.7,
            ..wet_at(ms)
        };
        let mut echo = TapeEcho::new(settings(35.0));
        let old = (35.0 * SAMPLES_PER_MS) as usize;
        let new = 650.0 * SAMPLES_PER_MS;
        // Play the first echo. Edit with only the feedback copy still pending,
        // 128 frames before it would have returned at the old motor speed.
        for i in 0..2 * old - 128 {
            let y = checked_sample(&mut echo, if i == 0 { 0.5 } else { 0.0 });
            if i == old {
                assert!(y > 0.1, "missing first echo");
            }
        }
        assert!(!echo.update_in_place(&PedalDescription::Delay(Default::default())));
        assert!(echo.update_in_place(&PedalDescription::TapeEcho(settings(650.0))));
        let mut arrival = None;
        for i in 0..2 * TAPE_LEN {
            let previous = echo.motor_lag;
            let y = checked_sample(&mut echo, 0.0);
            assert!((0.0..=0.501).contains(&(echo.motor_lag - previous)));
            if y > 0.05 && arrival.is_none() {
                arrival = Some(i);
            }
        }
        let arrival = arrival.expect("time edit erased the recording");
        println!("time edit: pending echo arrived after {arrival} frames (128 without glide)");
        assert!((160..350).contains(&arrival), "head jumped or ignored edit");
        assert!(
            (echo.motor_lag - new).abs() < 0.1,
            "motor never reached target"
        );
    }
}
