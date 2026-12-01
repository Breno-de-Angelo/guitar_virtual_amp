mod bend_stages;
mod retry;
mod vibrato_readout;

use super::*;
use crate::frontend::lib::practice::NoteKey;
use crate::shared::tab::model::{MasterBar, Score, SlideOut, TabBeat, TabNote, TrackBar};

const SR: f64 = 48_000.0;
const ROOT: u8 = 57; // A3
const LEN: f64 = 0.80;

/// Separate from the frozen panel: deterministic direct checks of the stated
/// thresholds and timing. Phase is integrated, not `sin(frequency(t) * t)`.
fn tone(
    secs: f64,
    cents: impl Fn(f64) -> f64,
    level: impl Fn(f64) -> f64,
    bright: bool,
) -> Vec<f32> {
    let mut phase: f64 = 0.13;
    (0..(SR * secs).round() as usize)
        .map(|i| {
            let t = i as f64 / SR;
            phase += TAU * midi_to_freq(f64::from(ROOT) + cents(t) / 100.0, 440.0) / SR;
            let mut value = phase.sin();
            if bright {
                for h in 2..=6 {
                    value += (f64::from(h) * phase).sin() / f64::from(h);
                }
            }
            (value * level(t) * (-0.8 * t).exp()) as f32
        })
        .collect()
}
fn guitar(cents: impl Fn(f64) -> f64) -> Vec<f32> {
    tone(LEN, cents, |_| 0.13, true)
}
fn check(kind: Check, input: &[f32], pitch: u8, base: Option<i32>) -> Option<bool> {
    let on = 0.2;
    let len = input.len() as f64 / SR;
    let mut data = VecDeque::from(vec![0.0; (SR * on) as usize]);
    data.extend(input);
    data.extend(vec![0.0; 8000]);
    let goal = Goal {
        checks: vec![kind],
        on,
        off: on + len,
        until: on + len,
        pitch,
        fundamental: base,
        reference: None,
    };
    goal.judge(
        History {
            samples: &data,
            first: 0,
            min: 0,
            end: data.len() as u64,
            rate: SR,
        },
        0.08,
        |s| Some(s * SR),
    )
    .map(|g| g.notes[0])
}
fn up(t: f64) -> f64 {
    ((t - 0.045) / 0.26).clamp(0.0, 1.0)
}

#[test]
fn bend_must_land_within_a_quarter_semitone_not_just_cross_it() {
    for (peak, hit) in [
        (0.0, false),
        (155.0, false),
        (179.0, true),
        (221.0, true),
        (245.0, false),
    ] {
        assert_eq!(
            check(
                Check::Bend(Bend::up(4, false)),
                &guitar(|t| up(t) * peak),
                ROOT,
                None
            ),
            Some(hit),
            "{peak}"
        );
    }
    assert_eq!(
        check(
            Check::Bend(Bend::up(4, false)),
            &guitar(|_| 200.0),
            ROOT,
            None
        ),
        Some(false),
        "struck at the destination without bending"
    );
    assert_eq!(
        check(
            Check::Bend(Bend::up(4, false)),
            &guitar(|t| 100.0 + up(t) * 200.0),
            ROOT,
            None
        ),
        Some(false),
        "right shape one fret sharp"
    );
}

#[test]
fn release_and_prebend_need_their_notated_start_turn_and_end() {
    let release = |t: f64| ((t - 0.43) / 0.19).clamp(0.0, 1.0);
    let prebend = Bend {
        points: vec![(0, 4), (6, 4), (12, 0)],
    };
    for (bend, start_high, hit) in [
        (prebend.clone(), true, true),
        (prebend, false, false),
        (Bend::up(4, true), false, true),
        (Bend::up(4, true), true, false),
    ] {
        let pcm = guitar(|t| {
            200.0
                * (if start_high {
                    1.0
                } else {
                    ((t - 0.02) / 0.17).clamp(0.0, 1.0)
                })
                * (1.0 - release(t))
        });
        assert_eq!(check(Check::Bend(bend), &pcm, ROOT, None), Some(hit));
    }
    assert_eq!(
        check(
            Check::Bend(Bend::up(4, true)),
            &guitar(|t| up(t) * 200.0),
            ROOT,
            None
        ),
        Some(false)
    );
}

#[test]
fn vibrato_requires_pitched_repeated_modulation_in_the_rate_and_depth_band() {
    for (hz, depth, offset, hit) in [
        (4.0, 26.0, 0.0, true),
        (6.0, 30.0, 0.0, true),
        (8.0, 24.0, 0.0, true),
        (9.5, 32.0, 0.0, false),
        (2.0, 30.0, 0.0, false),
        (6.0, 12.0, 0.0, false),
        (6.0, 32.0, 100.0, false),
        (6.0, 0.0, 0.0, false),
    ] {
        let pcm = guitar(|t| offset + depth * (TAU * hz * t).sin());
        assert_eq!(
            check(Check::Vibrato, &pcm, ROOT, None),
            Some(hit),
            "{hz} Hz, {depth} cents, center {offset}"
        );
    }
    assert_eq!(
        check(Check::Vibrato, &guitar(|_| 0.0)[..4000], ROOT, None),
        None,
        "too short to hear two cycles is not a player's miss"
    );
}

#[test]
fn expressive_combinations_require_both_a_landed_bend_and_held_vibrato() {
    // At 72 bpm the bend occupies the first half of the beat. There is time
    // for two cycles at the top but not for vibrato across the whole note.
    let mut s = score(vec![beat(
        0,
        vec![TabNote {
            bend: Some(Bend::up(4, false)),
            vibrato: true,
            ..note(0)
        }],
    )]);
    s.initial_tempo = 72.0;
    for (top, wiggle, expect) in [
        (200.0, 30.0, true),
        (200.0, 0.0, false),
        (150.0, 30.0, false),
    ] {
        let pcm = tone(
            1.0,
            |t| {
                ((t - 0.044) / 0.35).clamp(0.0, 1.0) * top
                    + if t > 0.42 {
                        wiggle * (TAU * 5.5 * (t - 0.42)).sin()
                    } else {
                        0.0
                    }
            },
            |_| 0.13,
            true,
        );
        let mut session = session(&s, true);
        play(&mut session, &pcm, 1.0);
        assert_eq!(
            session.marks().get(&key(0)),
            Some(&expect),
            "top {top} depth {wiggle}, last check {:?}",
            session.techniques.last().map(|r| r.name)
        );
        assert_eq!(session.techniques.counts(), (u32::from(expect), 1));
        if top == 200.0 && wiggle == 0.0 {
            assert_eq!(session.techniques.last().unwrap().name, "Vibrato");
        }
    }
}

#[test]
fn entering_and_leaving_slides_need_motion_in_order() {
    for sign in [-1.0, 1.0] {
        let from = if sign > 0.0 {
            SlideIn::FromBelow
        } else {
            SlideIn::FromAbove
        };
        let glide = |t: f64| ((t - 0.03) / 0.115).clamp(0.0, 1.0);
        assert_eq!(
            check(
                Check::SlideIn(from),
                &guitar(|t| sign * 300.0 * (glide(t) - 1.0)),
                ROOT,
                None
            ),
            Some(true)
        );
        assert_eq!(
            check(
                Check::SlideIn(from),
                &guitar(|t| -sign * 300.0 * (glide(t) - 1.0)),
                ROOT,
                None
            ),
            Some(false)
        );
        assert_eq!(
            check(
                Check::SlideIn(from),
                &guitar(|t| if t < 0.09 { -300.0 * sign } else { 0.0 }),
                ROOT,
                None
            ),
            Some(false),
            "instantaneous jump"
        );
        assert_eq!(
            check(
                Check::SlideOff(sign),
                &guitar(|t| 360.0 * sign * glide(t - 0.58)),
                ROOT,
                None
            ),
            Some(true)
        );
        assert_eq!(
            check(Check::SlideOff(sign), &guitar(|_| 0.0), ROOT, None),
            Some(false)
        );
    }
}

#[test]
fn harmonic_is_the_clean_partial_not_a_fretted_note_or_the_string_root() {
    let pure = tone(0.24, |_| 0.0, |_| 0.13, false);
    let plain = guitar(|_| 0.0);
    let both: Vec<_> = pure
        .iter()
        .zip(tone(0.24, |_| -1200.0, |_| 0.09, false))
        .map(|(a, b)| a + b)
        .collect();
    for kind in [Harmonic::Natural, Harmonic::Artificial] {
        assert_eq!(
            check(
                Check::Harmonic(kind),
                &pure,
                ROOT,
                Some(i32::from(ROOT) - 12)
            ),
            Some(true)
        );
        assert_eq!(
            check(
                Check::Harmonic(kind),
                &plain,
                ROOT,
                Some(i32::from(ROOT) - 12)
            ),
            Some(false)
        );
        assert_eq!(
            check(
                Check::Harmonic(kind),
                &both,
                ROOT,
                Some(i32::from(ROOT) - 12)
            ),
            Some(false)
        );
    }
}

#[test]
fn dead_note_is_a_brief_unpitched_attack_not_silence_or_sustained_noise() {
    let mut seed = 29u32;
    let noise: Vec<_> = (0..(SR * 0.22) as usize)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            0.2 * ((seed >> 8) as f32 / 8_388_608.0 - 1.0)
        })
        .collect();
    let percussive: Vec<_> = noise
        .iter()
        .enumerate()
        .map(|(i, &n)| n * (-(i as f32) / (0.018 * SR as f32)).exp())
        .collect();
    let pitched = tone(0.22, |_| 0.0, |t| if t < 0.07 { 0.16 } else { 0.0 }, true);
    for (pcm, hit) in [
        (&percussive, true),
        (&noise, false),
        (&pitched, false),
        (&vec![0.0; noise.len()], false),
    ] {
        assert_eq!(check(Check::Dead, pcm, ROOT, None), Some(hit));
    }
}
fn note(fret: i16) -> TabNote {
    TabNote {
        string: 1,
        fret,
        velocity: 94,
        ..Default::default()
    }
}
fn beat(start: i64, notes: Vec<TabNote>) -> TabBeat {
    TabBeat {
        start,
        duration: 960,
        value: 4,
        notes,
        ..Default::default()
    }
}
fn score(voice: Vec<TabBeat>) -> Score {
    Score {
        initial_tempo: 120.0,
        bars: vec![MasterBar {
            numerator: 4,
            denominator: 4,
            ..Default::default()
        }],
        tracks: vec![ScoreTrack {
            tuning: vec![ROOT, 50, 45],
            bars: vec![TrackBar {
                voices: vec![voice],
            }],
            ..Default::default()
        }],
        ..Default::default()
    }
}
fn session(s: &Score, opt_in: bool) -> PracticeSession {
    PracticeSession::for_track(
        &s.tracks[0],
        &Timeline::build(s),
        SR,
        PracticeSettings {
            tolerance_secs: 0.05,
            ..Default::default()
        },
        opt_in,
    )
}
fn play(s: &mut PracticeSession, pcm: &[f32], speed: f64) {
    let mut total = 0;
    for c in pcm.chunks(600) {
        total += c.len();
        s.feed(c, total as f64 / SR * speed, true);
    }
}
fn key(beat: u16) -> NoteKey {
    NoteKey {
        bar: 0,
        voice: 0,
        beat,
        note: 0,
    }
}

#[test]
fn score_plan_uses_capo_and_skips_polyphony_or_missing_dynamic_reference() {
    let mut s = score(vec![
        beat(
            0,
            vec![TabNote {
                ghost: true,
                ..note(2)
            }],
        ),
        beat(
            960,
            vec![TabNote {
                harmonic: Some(Harmonic::Natural),
                ..note(7)
            }],
        ),
        beat(
            1920,
            vec![
                TabNote {
                    dead: true,
                    ..note(1)
                },
                note(4),
            ],
        ),
        beat(
            2880,
            vec![TabNote {
                hammer: true,
                ..note(1)
            }],
        ),
    ]);
    s.tracks[0].capo = 2;
    let session = session(&s, true);
    let goals = &session.techniques.goals;
    assert_eq!(
        goals.len(),
        1,
        "chord, unreferenced ghost and dangling link aren't assigned a made-up target"
    );
    let g = &goals[&0.5f64.to_bits()];
    assert_eq!(
        (g.pitch, g.fundamental),
        (ROOT + 2 + 19, Some(i32::from(ROOT) + 2))
    );
    let mut overlap = s.clone();
    overlap.tracks[0].bars[0].voices.push(vec![beat(
        880,
        vec![TabNote {
            string: 2,
            ..note(0)
        }],
    )]);
    assert!(
        PracticeSession::for_track(
            &overlap.tracks[0],
            &Timeline::build(&overlap),
            SR,
            PracticeSettings::default(),
            true
        )
        .techniques
        .goals
        .is_empty()
    );
    s.tracks[0].percussion = true;
    assert_eq!(
        PracticeSession::for_track(
            &s.tracks[0],
            &Timeline::build(&s),
            SR,
            PracticeSettings::default(),
            true
        )
        .beat_count(),
        0
    );
}

#[test]
fn legacy_and_opt_in_use_different_marks_and_reset_their_own_stats() {
    let s = score(vec![beat(
        960,
        vec![TabNote {
            bend: Some(Bend::up(4, false)),
            ..note(0)
        }],
    )]);
    let mut pcm = vec![0.0; (0.5 * SR) as usize];
    pcm.extend(guitar(|_| 0.0));
    for (opt, expected) in [(false, true), (true, false)] {
        let mut session = session(&s, opt);
        play(&mut session, &pcm, 1.0);
        assert_eq!(session.marks().get(&key(0)), Some(&expected));
        assert_eq!(
            session.techniques.counts(),
            if opt { (0, 1) } else { (0, 0) }
        );
        assert_eq!(
            session.stats().notes_judged,
            1,
            "one gesture is not two scored notes"
        );
        session.reset();
        assert!(session.marks().is_empty());
        assert_eq!(session.techniques.counts(), (0, 0));
    }
}

#[test]
fn bend_feedback_reports_the_peak_and_time_first_landed() {
    let s = score(vec![beat(
        0,
        vec![TabNote {
            bend: Some(Bend::up(4, false)),
            ..note(0)
        }],
    )]);
    let mut session = session(&s, true);
    play(&mut session, &guitar(|t| up(t) * 200.0), 1.0);
    let last = session.techniques.last().expect("coaching feedback");
    let reading = last.bend.expect("measured bend");
    assert!(last.hit && (reading.peak_cents - 200).abs() <= 5);
    assert_eq!(reading.target_cents, 200);
    assert!(matches!(reading.reached_ms, Some(240..=310)), "{reading:?}");
    assert!(session.techniques.marked.contains(&key(0)));
    session.clear_marks_in(0..=0);
    assert!(session.techniques.marked.is_empty());
    assert_eq!(
        session.techniques.counts(),
        (1, 1),
        "new loop clears badges but keeps totals"
    );
}

#[test]
fn slow_trainer_retains_the_attack_of_a_six_second_bend_and_release() {
    let mut marked = beat(
        0,
        vec![TabNote {
            bend: Some(Bend::up(4, true)),
            ..note(0)
        }],
    );
    marked.duration = 2880;
    let mut s = score(vec![marked]);
    s.initial_tempo = 60.0;
    let mut session = session(&s, true);
    let pcm = tone(
        6.25,
        |t| {
            200.0 * ((t - 0.14) / 1.22).clamp(0.0, 1.0) * (1.0 - ((t - 3.1) / 1.36).clamp(0.0, 1.0))
        },
        |t| 0.11 * (0.64 * t).exp(),
        true,
    );
    play(&mut session, &pcm, 0.5);
    assert_eq!(session.marks().get(&key(0)), Some(&true));
    assert!(session.techniques.history_secs <= 12.0);
}

#[test]
fn looping_before_a_link_arrives_does_not_grade_the_next_pass_as_its_target() {
    let s = score(vec![
        beat(
            960,
            vec![TabNote {
                hammer: true,
                ..note(0)
            }],
        ),
        beat(1920, vec![note(2)]),
    ]);
    let mut session = session(&s, true);
    let pcm = tone(1.33, |_| 0.0, |_| 0.14, true);
    let mut frames = 0;
    for c in pcm.chunks(600) {
        frames += c.len();
        session.feed(c, (frames as f64 / SR) % 1.0, true);
    }
    assert!(!session.settling());
    assert_eq!(session.techniques.counts(), (0, 0));
    assert!(!session.marks().contains_key(&key(0)));
}

#[test]
fn slower_playback_and_latency_shift_the_window_not_the_vibrato_rate() {
    let s = score(vec![beat(
        960,
        vec![TabNote {
            vibrato: true,
            ..note(0)
        }],
    )]);
    let mut session = session(&s, true);
    session.settings.latency_secs = 0.065;
    let speed = 0.5;
    let mut pcm = vec![0.0; ((0.5 + 0.065) * SR / speed) as usize];
    pcm.extend(tone(1.0, |t| 28.0 * (TAU * 6.5 * t).sin(), |_| 0.14, true));
    pcm.extend(vec![0.0; 8000]);
    play(&mut session, &pcm, speed);
    assert_eq!(session.marks().get(&key(0)), Some(&true));
}

#[test]
fn linked_gestures_require_the_target_and_legato_listens_for_a_new_pick() {
    for sign in [-1.0, 1.0] {
        let c = sign * 300.0;
        for (is_slide, repick, annotation, expect) in [
            (true, false, Some(SlideOut::Legato), true),
            (true, true, Some(SlideOut::Legato), false),
            (true, true, Some(SlideOut::Shift), true),
            (true, false, Some(SlideOut::Shift), false),
            (false, false, None, true),
            (false, true, None, false),
            (false, false, Some(SlideOut::Legato), false),
        ] {
            let src = TabNote {
                slide: annotation,
                hammer: annotation.is_none(),
                ..note(4)
            };
            let s = score(vec![
                beat(0, vec![src]),
                beat(960, vec![note((4.0 + sign * 3.0) as i16)]),
            ]);
            let mut pcm = tone(
                1.2,
                |t| {
                    400.0
                        + c * if is_slide {
                            ((t - 0.36) / 0.14).clamp(0.0, 1.0)
                        } else {
                            ((t - 0.498) / 0.004).clamp(0.0, 1.0)
                        }
                },
                |_| 0.14,
                true,
            );
            if repick {
                for (i, x) in pcm.iter_mut().enumerate() {
                    let t = i as f64 / SR - 0.5;
                    if (0.0..0.01).contains(&t) {
                        *x += (0.26 * (TAU * 4800.0 * t).sin() * (-t * 250.0).exp()) as f32;
                    }
                }
            }
            let mut session = session(&s, true);
            play(&mut session, &pcm, 1.0);
            assert_eq!(
                session.marks().get(&key(0)),
                Some(&expect),
                "sign {sign} glide {is_slide} repick {repick}, link {annotation:?}"
            );
        }
    }
}

#[test]
fn hammer_across_non_unit_backing_sync_uses_the_played_arrival() {
    use crate::shared::tab::timeline::SyncMap;

    let chart = score(vec![
        beat(960, vec![TabNote { hammer: true, ..note(0) }]),
        beat(1920, vec![note(3)]),
    ]);
    // Recording clock: the .5 -> 1.0 score-second link spans a sync point.
    // Its physical start/join are .600/1.050 s, not .600/.900 s as a
    // projection of the final slope from the source note would suggest.
    let sync = SyncMap::Points(vec![(0.0, 0.0), (0.75, 0.9), (1.25, 1.2)]);
    let mut results = Vec::new();
    for semitones in [3.0, 1.0] {
        let mut session = session(&chart, true);
        session.settings.latency_secs = 0.040;
        let mut pcm = vec![0.0; (0.640 * SR) as usize];
        pcm.extend(tone(
            0.85,
            |t| semitones * 100.0 * ((t - 0.448) / 0.004).clamp(0.0, 1.0),
            |_| 0.14,
            true,
        ));
        let mut fed = 0;
        for chunk in pcm.chunks(600) {
            fed += chunk.len();
            session.feed(chunk, sync.audio_to_score(fed as f64 / SR), true);
        }
        let pair = [0, 1].map(|i| session.marks().get(&key(i)).copied());
        eprintln!("sync hammer +{semitones} frets: source/destination {pair:?}, technique {:?}", session.techniques.counts());
        results.push((pair, session.techniques.counts()));
    }
    assert_eq!(results, [([Some(true); 2], (1, 1)), ([Some(false); 2], (0, 1))]);
}

#[test]
fn ghost_requires_both_pitch_and_a_quieter_attack_than_its_neighbor() {
    let s = score(vec![
        beat(0, vec![note(3)]),
        beat(
            960,
            vec![TabNote {
                ghost: true,
                ..note(0)
            }],
        ),
    ]);
    for (db, fret, expect) in [(-9.0, 0.0, true), (0.0, 0.0, false), (-9.0, 100.0, false)] {
        let mut pcm = tone(0.46, |_| 300.0, |_| 0.16, true);
        pcm.resize((SR * 0.5) as usize, 0.0);
        pcm.extend(tone(
            0.7,
            |_| fret,
            |_| 0.16 * 10.0f64.powf(db / 20.0),
            true,
        ));
        let mut session = session(&s, true);
        play(&mut session, &pcm, 1.0);
        assert_eq!(
            session.marks().get(&key(1)),
            Some(&expect),
            "{db} dB, {fret} cents"
        );
    }
}
