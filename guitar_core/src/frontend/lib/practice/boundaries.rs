//! Development regressions separate from the fixed Karplus–Strong holdout.

use super::tests::{SR, tone};
use super::*;

fn key(beat: u16, note: u8) -> NoteKey {
    NoteKey {
        bar: 0,
        voice: 0,
        beat,
        note,
    }
}
fn expected(beat: u16, at: f64, pitches: &[u8]) -> ExpectedBeat {
    ExpectedBeat {
        secs: at,
        notes: pitches
            .iter()
            .enumerate()
            .map(|(i, &p)| (key(beat, i as u8), p))
            .collect(),
    }
}
fn add(audio: &mut [f32], start: f64, pitches: &[u8], duration: f64) {
    for (x, y) in audio
        .iter_mut()
        .skip((start * SR).round() as usize)
        .zip(tone(pitches, duration))
    {
        *x += y;
    }
}
fn check_time(s: &PracticeSession, k: NoteKey, ms: i16) {
    let measured = s.timing_marks().get(&k).copied();
    assert!(
        measured.is_some_and(|got| got.abs_diff(ms) <= 12),
        "{k:?}: expected {ms} ms, got {measured:?}"
    );
}

#[test]
fn practice_timing_each_string_needs_its_own_attack() {
    // One string keeps ringing while a different one is picked into the
    // chord; then both are re-picked with a 62 ms strum.
    let beats = vec![
        expected(0, 0.2, &[45]),
        expected(1, 0.6, &[45, 62]),
        expected(2, 1.0, &[45, 62]),
    ];
    let mut s = PracticeSession::new(beats, SR, PracticeSettings::default());
    let mut audio = vec![0.0; (SR * 1.6) as usize];
    add(&mut audio, 0.2, &[45], 0.65);
    add(&mut audio, 0.63, &[62], 0.18);
    add(&mut audio, 0.968, &[45], 0.35);
    add(&mut audio, 1.030, &[62], 0.35);
    super::tests::play(&mut s, &audio, 0.0);
    assert_eq!(s.stats().notes_judged, 5);
    assert!(!s.marks()[&key(1, 0)], "the A string wasn't picked with the D");
    check_time(&s, key(1, 1), 30);
    check_time(&s, key(2, 0), -32);
    check_time(&s, key(2, 1), 30);
}

#[test]
fn practice_timing_one_pick_does_not_fill_overlapping_repeats() {
    let mut s = PracticeSession::new(
        vec![expected(0, 0.40, &[52]), expected(1, 0.48, &[52])],
        SR,
        Default::default(),
    );
    let mut audio = vec![0.0; SR as usize];
    add(&mut audio, 0.478, &[52], 0.3);
    super::tests::play(&mut s, &audio, 0.0);
    assert!(!s.marks()[&key(0, 0)]);
    check_time(&s, key(1, 0), -2);
}

#[test]
fn practice_timing_a_miss_is_scored_before_its_late_explanation() {
    let settings = PracticeSettings {
        tolerance_secs: 0.050,
        ..Default::default()
    };
    let mut s = PracticeSession::new(vec![expected(0, 0.250, &[55])], SR, settings);
    let mut audio = vec![0.0; (0.6 * SR) as usize];
    add(&mut audio, 0.345, &[55], 0.16);
    let cut = (0.37 * SR) as usize; // past goal + normal pitch look-ahead, before outer look-ahead
    super::tests::play(&mut s, &audio[..cut], 0.0);
    assert_eq!(s.marks().get(&key(0, 0)), Some(&false));
    assert_eq!((s.stats().notes_judged, s.stats().notes_hit), (1, 0));
    assert!(!s.timing_marks().contains_key(&key(0, 0)));
    // Even an immediate knob change must not rescore the note or rewrite
    // the historical goal. The late attack can annotate only this row.
    s.settings.tolerance_secs = 0.200;
    super::tests::play(&mut s, &audio[cut..], cut as f64 / SR);
    check_time(&s, key(0, 0), 95);
    assert_eq!((s.stats().notes_judged, s.stats().notes_hit), (1, 0));
    let take = s.take_run_timing();
    assert_eq!(
        (take.summary.judged, take.summary.matched, take.summary.timing_misses),
        (1, 0, 1)
    );
    assert_eq!(take.attempts.len(), 1);
    assert_eq!(take.attempts[0].outside_tolerance_ms, Some(50));
}

#[test]
fn practice_timing_miss_prefers_a_valid_pick_and_cannot_borrow_a_neighbor() {
    // A stronger 100 ms-late A must not hide the quite soft, on-time A.
    // One D attack is inside the next beat's window. A hit on that D
    // cannot also explain the preceding unpitched beat. The far E is
    // beyond even the observation window: don't invent a timestamp.
    let beats = vec![
        expected(0, 0.40, &[57]),
        expected(1, 0.90, &[RHYTHM_ONLY]),
        expected(2, 1.04, &[62]),
        expected(3, 1.55, &[64]),
    ];
    let settings = PracticeSettings {
        tolerance_secs: 0.045,
        ..Default::default()
    };
    let mut s = PracticeSession::new(beats, SR, settings);
    let mut audio = vec![0.0; (2.0 * SR) as usize];
    add(&mut audio, 0.410, &[57], 0.075);
    audio.iter_mut().for_each(|x| *x *= 0.25);
    add(&mut audio, 0.50, &[57], 0.14);
    add(&mut audio, 1.010, &[62], 0.12);
    add(&mut audio, 1.74, &[64], 0.13);
    super::tests::play(&mut s, &audio, 0.0);
    assert_eq!((s.stats().notes_hit, s.stats().notes_judged), (2, 4));
    check_time(&s, key(0, 0), 10);
    assert!(!s.timing_marks().contains_key(&key(1, 0)));
    check_time(&s, key(2, 0), -30);
    assert!(!s.timing_marks().contains_key(&key(3, 0)));
}

#[test]
fn practice_timing_miss_reserves_the_next_window_before_its_score_anchor() {
    let settings = PracticeSettings {
        latency_secs: -0.1,
        tolerance_secs: 0.110,
        ..Default::default()
    };
    let mut s = PracticeSession::new(
        vec![expected(0, 0.45, &[RHYTHM_ONLY]), expected(1, 0.65, &[50])],
        SR,
        settings,
    );
    let mut audio = vec![0.0; (SR * 1.0) as usize];
    // First beat reaches its decision at score time 0.604 (< next beat
    // at 0.650). The D is 40 ms early for beat 2, not a 160 ms-late chug.
    add(&mut audio, 0.65 - 0.1 - 0.04, &[50], 0.15);
    super::tests::play(&mut s, &audio, 0.0);
    assert!(!s.marks()[&key(0, 0)] && !s.timing_marks().contains_key(&key(0, 0)));
    assert!(s.marks()[&key(1, 0)]);
    check_time(&s, key(1, 0), -40);
}

#[test]
fn practice_timing_misses_from_both_sides_of_a_wrap_stay_in_their_own_pass() {
    // 400 ms loop. The ending note is 70 ms *late*, heard in the next
    // pass; that pass starts with an explicitly *early* chug. Both earn
    // zero points, but neither is silence, and the trainer must not mix them.
    let settings = PracticeSettings {
        latency_secs: 0.06,
        tolerance_secs: 0.03,
        ..Default::default()
    };
    let mut s = PracticeSession::new(
        vec![expected(0, 0.16, &[RHYTHM_ONLY]), expected(1, 0.37, &[55])],
        SR,
        settings,
    );
    let mut audio = vec![0.0; (0.91 * SR) as usize];
    add(&mut audio, 0.16 + 0.06, &[47], 0.06);
    add(&mut audio, 0.37 + 0.06 + 0.070, &[55], 0.07);
    // A separate, pitchless, muted noise strike. Unlike a clean sine,
    // it isn't confusable with the tail of the pitched note over the wrap.
    let start = ((0.4 + 0.16 + 0.06 - 0.055) * SR).round() as usize;
    let mut seed = 110_311u32;
    for (i, s) in audio[start..].iter_mut().take(1920).enumerate() {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = f64::from(seed >> 8) / 8_388_608.0 - 1.0;
        *s += (0.45 * noise * (-100.0 * i as f64 / SR).exp()) as f32;
    }
    let mut fed = 0;
    let mut completed = Vec::new();
    for chunk in audio.chunks(640) {
        fed += chunk.len();
        let t = fed as f64 / SR;
        s.set_transport(
            1.0,
            Some(LoopClock {
                start: 0.0,
                end: 0.4,
                passes: (t / 0.4) as u32,
            }),
        );
        s.feed(chunk, t % 0.4, true);
        if let Some(pass) = s.take_finished_pass() {
            completed.push(pass);
            assert_eq!(s.last_pass_timing().unwrap().timing_misses, 1);
        }
    }
    assert_eq!(completed, vec![(1, Some(0.5))]);
    assert_eq!(s.current_timing().timing_misses, 1);
    assert!(!s.marks()[&key(0, 0)] && !s.marks()[&key(1, 0)]);
    check_time(&s, key(0, 0), -55);
    check_time(&s, key(1, 0), 70);
}

#[test]
fn practice_timing_chugs_require_a_transient_above_stationary_input() {
    // An interface can carry a little noise and mains hum even without
    // a pick. This isn't a pitch test: one quiet broadband strike midway
    // should count, but the unchanged background before/after may not.
    let beat_secs = [0.25, 0.55, 0.85, 1.15, 1.45];
    let beats = beat_secs
        .iter()
        .enumerate()
        .map(|(i, &t)| expected(i as u16, t, &[RHYTHM_ONLY]))
        .collect();
    let mut s = PracticeSession::new(beats, SR, Default::default());
    let mut seed = 935_731_u32;
    let audio: Vec<_> = (0..(SR * 1.8) as usize)
        .map(|i| {
            let t = i as f64 / SR;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = f64::from(seed >> 8) / 8_388_608.0 - 1.0;
            let hit = if t >= 0.87 {
                0.18 * (-105.0 * (t - 0.87)).exp()
            } else {
                0.0
            };
            (0.025 * (std::f64::consts::TAU * 60.0 * t).sin() + (0.006 + hit) * noise) as f32
        })
        .collect();
    super::tests::play(&mut s, &audio, 0.0);
    assert_eq!((s.stats().notes_hit, s.stats().notes_judged), (1, 5));
    check_time(&s, key(2, 0), 20);
}

#[test]
fn practice_timing_last_attack_between_ui_frames_belongs_to_the_ended_pass() {
    // A 1.0..1.4 score-second loop at half speed. The final attack is
    // written just 2 ms (wall) before the wrap, after the last UI anchor.
    // Its actual guitar input arrives *after* playback has restarted.
    let settings = PracticeSettings {
        latency_secs: 0.075,
        tolerance_secs: 0.090,
        ..Default::default()
    };
    let beats = vec![
        expected(0, 1.065, &[55]),
        expected(1, 1.399, &[45]),
        expected(2, 1.4, &[67]),
    ];
    let mut s = PracticeSession::new(beats, SR, settings);
    let mut audio = vec![0.0; (1.56 * SR) as usize];
    add(&mut audio, 0.130 + 0.075 - 0.020, &[55], 0.12);
    add(&mut audio, 0.798 + 0.075 + 0.040, &[45], 0.16);
    // New pass: deliberately miss the first pick. It must not change
    // the old pass's accuracy (and old marks must not clear this miss).
    let mut first_finish = None;
    let mut fed = 0;
    for chunk in audio.chunks(1024) {
        fed += chunk.len();
        let wall = fed as f64 / SR;
        let clock = LoopClock {
            start: 1.0,
            end: 1.4,
            passes: (wall / 0.8) as u32,
        };
        s.set_transport(0.5, Some(clock));
        s.feed(chunk, 1.0 + (wall % 0.8) * 0.5, true);
        if let Some(pass) = s.take_finished_pass() {
            assert!(first_finish.is_none());
            check_time(&s, key(0, 0), -20);
            check_time(&s, key(1, 0), 40);
            first_finish = Some((wall, pass));
        }
    }
    let (finished_at, pass) = first_finish.expect("completed pass");
    assert!(finished_at >= 0.798 + 0.075 + 0.090 + WINDOW as f64 / SR);
    assert_eq!(pass, (1, Some(1.0)));
    assert_eq!((s.stats().notes_hit, s.stats().notes_judged), (2, 3));
    assert!(!s.marks()[&key(0, 0)]);
    assert!(!s.timing_marks().contains_key(&key(0, 0)));
    assert!(!s.marks().contains_key(&key(2, 0)), "loop end is exclusive");
    let (mean, spread) = s.last_pass_timing().unwrap().mean_spread_ms().unwrap();
    assert!(
        (mean - 10.0).abs() <= 8.0 && (spread - 30.0).abs() <= 8.0,
        "{mean} +/- {spread}"
    );
}

#[test]
fn practice_timing_short_loops_queue_every_pass_even_with_more_latency_than_a_loop() {
    let settings = PracticeSettings {
        latency_secs: 0.35,
        tolerance_secs: 0.04,
        ..Default::default()
    };
    let mut s = PracticeSession::new(vec![expected(0, 0.07, &[57])], SR, settings);
    let mut audio = vec![0.0; (1.08 * SR) as usize];
    // 0.17 s loop. Passes 1, 3 and 4 have a pick, pass 2 has none.
    for pass in [0, 2, 3] {
        add(&mut audio, 0.07 + 0.35 + pass as f64 * 0.17, &[57], 0.09);
    }
    let mut fed = 0;
    let mut passes = vec![];
    for chunk in audio.chunks(800) {
        fed += chunk.len();
        let wall = fed as f64 / SR;
        s.set_transport(
            1.0,
            Some(LoopClock {
                start: 0.0,
                end: 0.17,
                passes: (wall / 0.17) as u32,
            }),
        );
        s.feed(chunk, wall % 0.17, true);
        while let Some(score) = s.take_finished_pass() {
            passes.push(score);
        }
    }
    assert_eq!(
        passes,
        vec![(1, Some(1.0)), (2, Some(0.0)), (3, Some(1.0)), (4, Some(1.0))]
    );
}
