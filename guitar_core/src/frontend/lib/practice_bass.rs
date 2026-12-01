//! Bass practice uses the sounding pitch (not the fret or string number).
//! The ordinary guitar matcher deliberately accepts octaves; a bass line
//! needs both the right pitch class and the right register.

use super::{
    DueBeat, Frame, PracticeSession, SILENCE_RMS, goertzel_power, match_pitches,
    midi_to_hz,
};
use crate::shared::tab::model::ScoreTrack;
use std::collections::VecDeque;

/// Step of the window-start search inside the timing tolerance.
const OFFSET_STEP_SECS: f64 = 0.02;

/// The importer already infers a GM program from name/tuning for files
/// without one. A low bottom string alone doesn't make a guitar a bass.
pub fn is_bass_track(track: &ScoreTrack) -> bool {
    !track.percussion && (32..=39).contains(&track.program)
}

/// Eight periods give the upper partials room to resolve adjacent frets.
/// About 194 ms on open E1, 82 ms on G2 and 50 ms at the top of the neck.
fn window_secs(pitch: u8) -> f64 {
    (8.0 / midi_to_hz(pitch)).clamp(0.050, 0.200)
}

/// Start bounds and length in actual input samples, including latency and
/// playback speed. A slow low-E window must not listen into the next note.
struct Window {
    first: i64,
    last: i64,
    len: usize,
}

impl Window {
    /// `due` places the beat on the input clock (latency included); later score
    /// times follow the latest measured samples per score second.
    fn new(s: &PracticeSession, due: DueBeat) -> Option<Self> {
        let i = due.index;
        let slope = s.clock.current_slope().unwrap_or(due.slope);
        let at = |t: f64| Some(due.index_of(s.beats[i].secs, t, slope).round() as i64);
        let beat = &s.beats[i];
        let center = at(beat.secs)?;
        let pitch = beat.notes.iter().map(|n| n.1).min().unwrap_or(28);
        let mut len = (window_secs(pitch) * s.sample_rate).round() as i64;
        let tol = s.settings.tolerance_secs.max(0.0);
        let early = i
            .checked_sub(1)
            .map_or(tol, |p| tol.min((beat.secs - s.beats[p].secs) * 0.25));
        let mut last = at(beat.secs + tol)?;
        if let Some(next) = s.beats.get(i + 1) {
            let end = at(next.secs)?;
            let gap = (end - center).max(0);
            len = len.min(gap);
            last = last.min(center + gap / 2).min(end - len);
        }
        Some(Self {
            first: at(beat.secs - early)?,
            last,
            len: len.max(0) as usize,
        })
    }
}

/// The input sample index by which this bass beat's whole window has arrived.
pub(super) fn ready_at(s: &PracticeSession, due: DueBeat) -> Option<f64> {
    Window::new(s, due).map(|w| (w.last + w.len as i64) as f64)
}

/// Normalized disagreement between the waveform and a delayed copy. Linear
/// interpolation keeps the period fractional even after decimation. Compare
/// at least half a period of pairs rather than trust one coincident sample.
fn disagreement(x: &[f32], lag: f64) -> Option<f64> {
    if lag < 1.0 || (x.len() as f64) < 1.5 * lag + 1.0 {
        return None;
    }
    let whole = lag as usize;
    let frac = lag.fract();
    let (mut diff, mut power) = (0.0, 0.0);
    for (&a, pair) in x.iter().zip(x[whole..].windows(2)) {
        let a = f64::from(a);
        let b = f64::from(pair[0]) + frac * f64::from(pair[1] - pair[0]);
        diff += (a - b).powi(2);
        power += a * a + b * b;
    }
    (power > 0.0).then(|| diff / power)
}

fn right_period(x: &[f32], pitch: u8, rate: f64) -> bool {
    // A staccato note can end in a rest without a following score onset to
    // cap the window. Don't compare part of the pluck to trailing silence.
    // The full window already had to pass the harmonic and energy checks.
    let peak = x.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
    let gate = (0.05 * peak).max(SILENCE_RMS as f32);
    let active = |v: &f32| v.abs() >= gate;
    let (Some(start), Some(end)) = (x.iter().position(active), x.iter().rposition(active)) else {
        return false;
    };
    let x = &x[start..=end];
    let period = rate / midi_to_hz(pitch);
    let (Some(own), Some(half)) = (disagreement(x, period), disagreement(x, period / 2.0)) else {
        return false;
    };
    // At the right pitch successive periods agree, but successive *halves*
    // differ. At an octave up both agree; at an octave down alternating
    // periods differ. The margins allow noise, clipping and a decaying note.
    own < 0.35
        && half > own + 0.06
        && disagreement(x, 2.0 * period).is_none_or(|twice| own < twice + 0.10)
}

/// A chord has no single waveform period. Look for odd partials exclusive
/// to this note (an octave up only explains its even ones). Likewise, odd
/// partials of the octave below are evidence *against* this note. Mask out
/// partials another written note can explain, e.g. the fifth in a double stop.
fn chord_octave_ok(frame: &Frame, pitch: u8, pitches: &[u8], rate: f64) -> bool {
    let bin = rate / frame.windowed.len() as f64;
    let odd_share = |fundamental: f64| {
        let mut power = 0.0;
        let mut measured = false;
        for h in [1, 3, 5, 7] {
            let f = fundamental * h as f64;
            if f > (rate * 0.45).min(super::MAX_HARMONIC_HZ) {
                break;
            }
            if pitches.iter().copied().any(|p| {
                let other = midi_to_hz(p);
                p != pitch && (f - other * (f / other).round().max(1.0)).abs() < bin
            }) {
                continue;
            }
            measured = true;
            power += goertzel_power(&frame.windowed, f, rate);
        }
        measured.then(|| 2.0 * power / (frame.window_sum.powi(2) * frame.power))
    };
    let f = midi_to_hz(pitch);
    let floor = 0.06 / pitches.len() as f64;
    // In a notated octave pair the upper note has no exclusive partial. In
    // that genuinely ambiguous case keep the ordinary chord match for it.
    odd_share(f).is_none_or(|v| v > floor) && odd_share(f / 2.0).is_none_or(|v| v < floor)
}

pub(super) fn judge(s: &PracticeSession, due: DueBeat) -> Option<Vec<bool>> {
    let i = due.index;
    let min_index = s.first_index;
    let end_index = s.first_index + s.samples.len() as u64;
    let w = Window::new(s, due)?;
    let lo = w.first.max(min_index as i64);
    let hi = w.last.min(end_index as i64 - w.len as i64);
    if lo > hi {
        return None; // No complete window in the retained history.
    }
    let pitches: Vec<_> = s.beats[i].notes.iter().map(|n| n.1).collect();
    // Bass harmonics of interest are low. Average each input block before
    // decimation; filter the entire search span once, not once per offset.
    let stride = (s.sample_rate / 8_000.0).floor().max(1.0) as usize;
    let rate = s.sample_rate / stride as f64;
    let n = w.len / stride;
    if n < 4 {
        return Some(vec![false; pitches.len()]);
    }
    let offset = (lo as u64 - s.first_index) as usize;
    let count = (hi - lo) as usize + w.len;
    let mut input = s.samples.range(offset..offset + count).copied();
    let audio: Vec<_> = (0..count / stride)
        .map(|_| input.by_ref().take(stride).sum::<f32>() / stride as f32)
        .collect();
    let hann: Vec<_> = (0..n)
        .map(|j| 0.5 - 0.5 * (std::f64::consts::TAU * j as f64 / (n - 1) as f64).cos())
        .collect();
    let step = (OFFSET_STEP_SECS * s.sample_rate).round().max(1.0) as usize;
    let threshold = s.settings.min_fraction(pitches.len());
    let mut best: Option<(usize, f64, usize, Frame)> = None;
    for start in (lo..hi).step_by(step).chain(std::iter::once(hi)) {
        let j = (start - lo) as usize / stride;
        let frame = Frame::new(audio[j..j + n].iter().copied(), &hann);
        if frame.power < SILENCE_RMS * SILENCE_RMS {
            continue;
        }
        let (mut strong, mut score) = (0, 0.0);
        for &p in &pitches {
            let share = frame.pitch_fraction(p, rate);
            strong += usize::from(share >= threshold);
            score += share;
        }
        if best
            .as_ref()
            .is_none_or(|(k, v, ..)| strong > *k || (strong == *k && score > *v))
        {
            best = Some((strong, score, j, frame));
        }
    }
    let Some((_, _, j, frame)) = best else {
        return Some(vec![false; pitches.len()]);
    };
    let matches = match_pitches(&frame, &pitches, &s.settings, rate);
    Some(
        matches
            .into_iter()
            .zip(&pitches)
            .map(|((hit, _), &p)| {
                hit && if pitches.len() == 1 {
                    right_period(&audio[j..j + n], p, rate)
                } else {
                    chord_octave_ok(&frame, p, &pitches, rate)
                }
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::super::{ExpectedBeat, NoteKey, PracticeSettings};
    use super::*;
    use std::f64::consts::{PI, TAU};

    const SR: f64 = 48_000.0;
    const ONSET: f64 = 0.14;
    const STANDARD: [u8; 4] = [28, 33, 38, 43]; // E1 A1 D2 G2

    fn beat(number: u16, secs: f64, pitches: &[u8]) -> ExpectedBeat {
        ExpectedBeat {
            secs,
            notes: pitches
                .iter()
                .enumerate()
                .map(|(i, &p)| {
                    (
                        NoteKey {
                            bar: 0,
                            voice: 0,
                            beat: number,
                            note: i as u8,
                        },
                        p,
                    )
                })
                .collect(),
        }
    }

    fn play(s: &mut PracticeSession, audio: &[f32], speed: f64) {
        let mut fed = 0;
        for block in audio.chunks(733) {
            fed += block.len();
            s.feed(block, speed * fed as f64 / SR, true);
        }
    }

    #[test]
    fn gm_bass_family_not_low_guitar_strings_or_percussion() {
        let mut track = ScoreTrack {
            tuning: vec![64, 59, 55, 50, 45, 38, 33, 28],
            ..Default::default()
        };
        for program in 0..=127 {
            track.program = program;
            assert_eq!(
                is_bass_track(&track),
                (32..40).contains(&program),
                "GM {program}"
            );
        }
        track.tuning = vec![43, 38, 33, 28];
        track.program = 33;
        assert!(is_bass_track(&track));
        track.percussion = true;
        assert!(!is_bass_track(&track));
    }

    /// Additive pluck, not a recording. Each take varies tuning (±16 cents),
    /// pluck position, fundamental strength, phases, decay, attack and noise.
    /// Second-order sine recurrences keep the full fret grid cheap in CI.
    fn pluck(pitch: u8, length: usize, mut seed: u32) -> Vec<f32> {
        let mut draw = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from(seed) / f64::from(u32::MAX)
        };
        let freq = midi_to_hz(pitch) * 2f64.powf((32.0 * draw() - 16.0) / 1200.0);
        let position = 0.12 + 0.23 * draw();
        let fundamental = 0.22 + 0.83 * draw();
        let attack = SR * (0.002 + 0.005 * draw());
        let decay = (-(1.8 + 2.0 * draw()) / SR).exp();
        let mut gain = 0.24 + 0.16 * draw();
        let mut partials: [_; 7] = std::array::from_fn(|i| {
            let h = (i + 1) as f64;
            let a = (PI * h * position).sin() / h * if i == 0 { fundamental } else { 1.0 };
            let w = TAU * freq * h / SR;
            let phase = TAU * draw();
            (2.0 * w.cos(), a * phase.sin(), a * (phase - w).sin())
        });
        (0..length)
            .map(|i| {
                let mut total = 0.0;
                for (coeff, x, prev) in &mut partials {
                    total += *x;
                    (*x, *prev) = (*coeff * *x - *prev, *x);
                }
                gain *= decay;
                (gain * (i as f64 / attack).min(1.0) * total + 0.002 * (2.0 * draw() - 1.0)) as f32
            })
            .collect()
    }

    #[test]
    fn low_notes_wait_for_more_periods_at_the_actual_playback_speed() {
        let expected = vec![beat(0, 0.24, &[28])];
        let mut s = PracticeSession::new(
            expected,
            SR,
            PracticeSettings {
                tolerance_secs: 0.0,
                latency_secs: 0.06,
                ..Default::default()
            },
        );
        assert!(!s.bass);
        s.bass = true;
        // 2x speed: the compensated beat at score time .30 is at sample 7200
        // (24,000 input samples per score second).
        let due = DueBeat { index: 0, center: 7200.0, tolerance: 0.0, slope: 24_000.0, loop_end: None };
        let e = Window::new(&s, due).unwrap();
        assert_eq!((e.first, e.last), (7200, 7200));
        assert!((9300..9400).contains(&e.len), "open E1: {}", e.len);
        s.beats[0].notes[0].1 = 55;
        assert_eq!(
            Window::new(&s, due).unwrap().len,
            2400,
            "G3 uses 50 ms"
        );
        s.beats[0].notes[0].1 = 28;
        // The practice engine adds device latency in physical time: 0.24 score s at 2x is
        // 5760 samples, plus 60 ms (2880) of round trip = sample 8640.
        let mut audio = vec![0.0; 8640];
        audio.extend(pluck(28, 10_000, 0x12d2));
        // Waiting 194 score ms at 2x would give only half the physical window.
        play(&mut s, &audio, 2.0);
        assert_eq!((s.stats().notes_hit, s.stats().notes_judged), (1, 1));
    }

    #[test]
    fn short_beats_cannot_borrow_the_next_notes_pitch() {
        let dur = 0.075;
        let beats: Vec<_> = (0..3).map(|b| beat(b, f64::from(b) * dur, &[28])).collect();
        let mut s = PracticeSession::new(beats, SR, PracticeSettings::default());
        s.bass = true;
        let n = (SR * dur) as usize;
        let mut audio = pluck(40, n, 0x123); // not an E1, even though it is an E
        audio.extend(pluck(28, n, 0x124));
        audio.extend(pluck(29, (SR * 0.45) as usize, 0x125));
        play(&mut s, &audio, 1.0);
        assert_eq!(s.stats().notes_judged, 3);
        let marks: Vec<_> = s.beats.iter().map(|b| s.marks()[&b.notes[0].0]).collect();
        assert_eq!(marks, [false, true, false]);
    }

    #[test]
    fn short_staccato_note_in_a_rest_is_not_silence_or_an_octave() {
        let target = beat(0, ONSET, &[28]);
        for (played, expected) in [
            (None, false),
            (Some(28), true),
            (Some(40), false),
            (Some(16), false),
        ] {
            let mut audio = vec![0.0; (ONSET * SR) as usize];
            if let Some(p) = played {
                audio.extend(pluck(p, (0.065 * SR) as usize, 72));
            }
            audio.resize((0.50 * SR) as usize, 0.0);
            let mut s = PracticeSession::new(vec![target.clone()], SR, PracticeSettings::default());
            s.bass = true;
            play(&mut s, &audio, 1.0);
            assert_eq!(s.marks()[&target.notes[0].0], expected, "played {played:?}");
        }
    }

    #[test]
    fn a_low_note_at_the_loop_end_can_finish_after_the_wrap() {
        let target = beat(0, 0.35, &[28]);
        let mut s = PracticeSession::new(
            vec![target.clone()],
            SR,
            PracticeSettings {
                tolerance_secs: 0.0,
                ..Default::default()
            },
        );
        s.bass = true;
        let mut audio = vec![0.0; (target.secs * SR) as usize];
        audio.extend(pluck(28, (0.28 * SR) as usize, 0xd01));
        let mut fed = 0;
        let mut was_settling = false;
        for chunk in audio.chunks(480) {
            fed += chunk.len();
            s.feed(chunk, (fed as f64 / SR) % 0.40, true);
            was_settling |= s.settling();
        }
        assert!(was_settling && !s.settling());
        assert_eq!((s.stats().notes_hit, s.stats().notes_judged), (1, 1));
    }

    #[test]
    fn double_stop_keeps_the_fifth_but_requires_the_written_low_register() {
        let target = beat(0, 0.0, &[28, 35]);
        for (low, expected) in [(28, [true, true]), (40, [false, true])] {
            let a = pluck(low, 17_000, 123);
            let b = pluck(35, a.len(), 456);
            let audio: Vec<_> = a.into_iter().zip(b).map(|(x, y)| 0.5 * (x + y)).collect();
            let mut s = PracticeSession::new(vec![target.clone()], SR, PracticeSettings::default());
            s.bass = true;
            play(&mut s, &audio, 1.0);
            let marks: Vec<_> = target.notes.iter().map(|(key, _)| s.marks()[key]).collect();
            assert_eq!(marks, expected, "lower note played at {low}");
        }
    }

    #[test]
    fn bass_held_out_paired_fret_grid() {
        // Fixed evaluation seed separate from the development takes. One
        // rendered buffer per item feeds both actual session implementations.
        const HOLDOUT_SEED: u32 = 0x8f25_19dc;
        const OFFSETS: [i8; 5] = [0, -1, 1, -12, 12];
        let mut totals = [[0u32; 5]; 2]; // clean / driven x performed interval
        let mut correct = [[[0u32; 5]; 2]; 2]; // timbre x bass off/on x interval
        for (string, open) in STANDARD.into_iter().enumerate() {
            for fret in 0..=12 {
                let pitch = open + fret;
                let target = beat(0, ONSET, &[pitch]);
                for (k, delta) in OFFSETS.into_iter().enumerate() {
                    let case = ((13 * string + usize::from(fret)) * OFFSETS.len() + k) as u32;
                    let seed = HOLDOUT_SEED.wrapping_add(0x9e37_79b9u32.wrapping_mul(case));
                    let jitter =
                        (f64::from(seed.rotate_left(13)) / f64::from(u32::MAX) - 0.5) * 0.036;
                    let mut clean = vec![0.0; ((ONSET + jitter) * SR) as usize];
                    clean.extend(pluck(
                        pitch.checked_add_signed(delta).unwrap(),
                        (0.36 * SR) as usize,
                        seed,
                    ));
                    let driven: Vec<_> = clean.iter().map(|x| 0.55 * (9.0 * x).tanh()).collect();
                    for (voice, audio) in [&clean, &driven].into_iter().enumerate() {
                        totals[voice][k] += 1;
                        for (mode, bass) in [false, true].into_iter().enumerate() {
                            let mut s = PracticeSession::new(
                                vec![target.clone()],
                                SR,
                                PracticeSettings::default(),
                            );
                            s.bass = bass;
                            play(&mut s, audio, 1.0);
                            assert_eq!(
                                s.stats().notes_judged,
                                1,
                                "skipped string {string}, fret {fret}, {delta:+}"
                            );
                            correct[voice][mode][k] +=
                                u32::from(s.marks()[&target.notes[0].0] == (delta == 0));
                        }
                    }
                }
            }
        }
        for (voice, [off, on]) in correct.into_iter().enumerate() {
            assert_eq!(totals[voice], [52; 5]);
            eprintln!(
                "bass paired grid {} [right, -1, +1, -12, +12], correct / 52: off {off:?}; on {on:?}",
                ["clean", "distorted"][voice]
            );
            assert!(
                on[0] >= 50 && on[0] + 1 >= off[0],
                "right-note recall: {on:?} vs {off:?}"
            );
            assert!(
                on[1..].iter().all(|&v| v >= 50),
                "wrong-note rejections: {on:?}"
            );
            assert!(
                on[3] + on[4] >= off[3] + off[4] + 26,
                "octave rejections: {on:?} vs {off:?}"
            );
            assert!(
                on.iter().sum::<u32>() >= off.iter().sum::<u32>() + 26,
                "need at least 10 percentage points gain: {on:?} vs {off:?}"
            );
        }
    }
}
