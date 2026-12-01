//! Frozen, single-pass holdout for practice scoring; no files, devices or fitted parameters.
//! Run: `cargo test --release --workspace --exclude guitar_android practice_timing_holdout -- --nocapture`.
//! `python3 scripts/bench_practice_timing.py` also builds the original pitch-only scorer
//! against this same fixture, with only its unavailable timing observation set to `None`.

use std::collections::{BTreeMap, HashMap};

use super::{NoteKey, PracticeSession, PracticeSettings, expected_beats};
use crate::backend::offline;
use crate::shared::tab::model::{
    MasterBar, Score, ScoreTrack, TICKS_PER_QUARTER, TabBeat, TabNote, TrackBar,
};
use crate::shared::tab::timeline::Timeline;
use crate::tone::pluck;

#[path = "microphone_holdout.rs"]
mod microphone;

fn timing_observation(session: &PracticeSession) -> Option<&HashMap<NoteKey, i16>> {
    Some(session.timing_marks())
}

const RATE: u32 = offline::RENDER_RATE;
const EIGHTH_MS: i32 = 300; // 100 BPM, straight eighths
const DEVICE_MS: i32 = 47; // round trip; not part of the player's early/late offset
const TUNING: [u8; 6] = [64, 59, 55, 50, 45, 40];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ink {
    Pitched,
    Dead,
    Ghost,
    PalmMute,
}

#[derive(Clone, Copy)]
enum Played {
    Pick(i16, f32, u16),   // signed offset (ms), velocity, physical hold (ms)
    Repick(i16, f32, u16), // same, but into a still-sounding note of the same pitch
    Chug(i16, f32),        // signed offset (ms), strength of the damped noise
    Held,                  // written as a fresh note, not a tie; no new attack
    Wrong(u8),             // actual MIDI pitch, picked on time
    Silence,
}

type Slot = (u8, Ink, Played); // written MIDI pitch, notation, actual performance

// Each bar begins with an eighth rest. All eight signed offsets occur on pitched plucks
// and independently on pitchless chugs. Never generate labels or audio from expected_beats:
// in particular the original engine omits dead/ghost notes from its expectations.
const BARS: [[Slot; 7]; 4] = {
    use Ink::*;
    use Played::*;
    [
        [
            (40, Pitched, Pick(-60, 0.76, 900)),
            (40, Pitched, Held),
            (40, Pitched, Repick(40, 0.94, 750)),
            (40, Pitched, Held),
            (40, Pitched, Repick(-80, 0.66, 165)),
            (55, Pitched, Pick(20, 0.54, 125)),
            (59, Pitched, Wrong(60)),
        ],
        [
            (52, Pitched, Silence),
            (45, Pitched, Pick(80, 0.62, 820)),
            (45, Pitched, Held),
            (45, Pitched, Repick(-40, 0.87, 500)),
            (45, Pitched, Held),
            (62, Pitched, Pick(-20, 0.48, 125)),
            (67, Pitched, Pick(60, 0.92, 160)),
        ],
        [
            (50, Dead, Chug(60, 0.65)),
            (43, PalmMute, Chug(-40, 0.75)),
            (47, Ghost, Silence),
            (55, Ghost, Chug(20, 0.34)),
            (52, Pitched, Pick(-20, 0.63, 90)),
            (45, Dead, Chug(-80, 0.54)),
            (45, Dead, Silence),
        ],
        [
            (40, PalmMute, Chug(80, 0.82)),
            (62, Pitched, Wrong(57)),
            (47, Ghost, Chug(-20, 0.39)),
            (43, PalmMute, Silence),
            (52, Dead, Chug(40, 0.59)),
            (50, PalmMute, Chug(-60, 0.70)),
            (64, Pitched, Silence),
        ],
    ]
};

fn slots() -> impl Iterator<Item = (NoteKey, Slot)> {
    BARS.iter().enumerate().flat_map(|(bar, row)| {
        row.iter().copied().enumerate().map(move |(i, slot)| {
            let key = NoteKey {
                bar,
                voice: 0,
                beat: (i + 1) as u16,
                note: 0,
            };
            (key, slot)
        })
    })
}

fn score() -> Score {
    let eighth = TabBeat {
        value: 8,
        duration: TICKS_PER_QUARTER / 2,
        ..Default::default()
    };
    let mut track = ScoreTrack {
        tuning: TUNING.to_vec(),
        bars: vec![
            TrackBar {
                voices: vec![vec![eighth.clone()]]
            };
            BARS.len()
        ],
        ..Default::default()
    };
    for (key, (pitch, ink, _)) in slots() {
        let s = TUNING
            .iter()
            .position(|&open| open <= pitch)
            .expect("playable fixture pitch");
        let note = TabNote {
            string: (s + 1) as u8,
            fret: i16::from(pitch - TUNING[s]),
            velocity: 90, // the score does not tell the detector the played strength
            dead: ink == Ink::Dead,
            ghost: ink == Ink::Ghost,
            palm_mute: ink == Ink::PalmMute,
            ..Default::default()
        };
        track.bars[key.bar].voices[0].push(TabBeat {
            start: i64::from(key.beat) * eighth.duration,
            palm_mute: note.palm_mute,
            notes: vec![note],
            ..eighth.clone()
        });
    }
    Score {
        initial_tempo: 100.0,
        bars: vec![
            MasterBar {
                numerator: 4,
                denominator: 4,
                ..Default::default()
            };
            BARS.len()
        ],
        tracks: vec![track],
        ..Default::default()
    }
}

fn frames(ms: i32) -> usize {
    ms as usize * RATE as usize / 1000
}

// Low-passed noise with a 1 ms attack and exponential damping; deliberately no oscillator
// at the written pitch. One fixed noise stream, not a host RNG or a recorded sample.
fn add_chug(out: &mut [f32], ink: Ink, strength: f32, seed: &mut u32) {
    let (colour, decay_ms) = match ink {
        Ink::Dead => (0.25, 8.0),
        Ink::Ghost => (0.16, 9.0),
        Ink::PalmMute => (0.08, 13.0),
        Ink::Pitched => unreachable!("chugs have rhythm-only notation"),
    };
    let decay = (-1000.0 / (RATE as f32 * decay_ms)).exp();
    let (mut low, mut envelope) = (0.0, 1.0);
    for (i, x) in out.iter_mut().enumerate() {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let white = (*seed >> 8) as f32 / 8_388_608.0 - 1.0;
        low += colour * (white - low);
        let attack = (i as f32 / frames(1) as f32).min(1.0);
        *x += strength * attack * envelope * low;
        envelope *= decay;
    }
}

fn rendered_input(preset: Option<&str>) -> Vec<f32> {
    let mut plucks = Vec::new();
    let mut chugs = Vec::new();
    for (key, (pitch, ink, played)) in slots() {
        let nominal_ms = (8 * key.bar as i32 + i32::from(key.beat)) * EIGHTH_MS + DEVICE_MS;
        let (actual, offset, velocity, hold) = match played {
            Played::Pick(ms, v, hold) | Played::Repick(ms, v, hold) => (pitch, ms, v, hold),
            Played::Wrong(other) => (other, 0, 0.80, 120),
            Played::Chug(ms, strength) => {
                chugs.push((frames(nominal_ms + i32::from(ms)), ink, strength));
                continue;
            }
            Played::Held | Played::Silence => continue,
        };
        let start_ms = nominal_ms + i32::from(offset);
        plucks.push(pluck::Note {
            start: f64::from(start_ms) / 1000.0,
            end: f64::from(start_ms + i32::from(hold)) / 1000.0,
            pitch: actual,
            velocity,
        });
    }
    // A single additive take: no cut/reset before a re-pick, no per-note RMS normalization.
    // Damping only starts at release; omit the optional long DI-colour convolution.
    let model = pluck::Model {
        release_secs: 0.08,
        di_eq: false,
        ..Default::default()
    };
    let mut dry = pluck::render_with(
        &model,
        &plucks,
        frames(BARS.len() as i32 * 8 * EIGHTH_MS),
        RATE,
    );
    let mut seed = 0x738d_a213;
    for (start, ink, strength) in chugs {
        add_chug(
            &mut dry[start..start + frames(60)],
            ink,
            strength,
            &mut seed,
        );
    }
    let chain = preset.map(|name| offline::factory_preset(name).expect("factory preset").pedals).unwrap_or_default();
    offline::render(chain, &dry) // one gain for the whole take, normal i16 chain path
}

fn reference(ink: Ink, played: Played) -> (&'static str, Option<i16>) {
    match played {
        Played::Pick(ms, ..) => ("pick", Some(ms)),
        Played::Repick(ms, ..) => ("re-pick", Some(ms)),
        Played::Chug(ms, _) => (
            match ink {
                Ink::Dead => "dead",
                Ink::Ghost => "ghost",
                Ink::PalmMute => "palm-muted",
                Ink::Pitched => unreachable!(),
            },
            Some(ms),
        ),
        Played::Held => ("held", None),
        Played::Wrong(_) => ("wrong pitch", None),
        Played::Silence => ("silence", None),
    }
}

#[derive(Default)]
struct Counts {
    tp: usize,
    fp: usize,
    missed: usize, // FN
    tn: usize,
    unjudged: usize,
}

impl Counts {
    fn observe(&mut self, positive: bool, mark: Option<bool>) {
        self.unjudged += usize::from(mark.is_none());
        match (positive, mark) {
            (true, Some(true)) => self.tp += 1,
            (true, _) => self.missed += 1, // both an explicit miss and a missing mark are FNs
            (false, Some(true)) => self.fp += 1,
            (false, Some(false)) => self.tn += 1,
            (false, None) => {} // missing negative: unjudged, not a successful rejection
        }
    }
}

fn evaluate(session: &PracticeSession, offsets: Option<&HashMap<NoteKey, i16>>, preset: Option<&str>) {
    let mut all = Counts::default();
    let mut groups: BTreeMap<&str, Counts> = BTreeMap::new();
    let mut errors = Vec::new();
    for (key, (_, ink, played)) in slots() {
        let (group, truth) = reference(ink, played);
        let mark = session.marks().get(&key).copied();
        all.observe(truth.is_some(), mark);
        groups
            .entry(group)
            .or_default()
            .observe(truth.is_some(), mark);
        if let (Some(want), Some(true), Some(&got)) =
            (truth, mark, offsets.and_then(|m| m.get(&key)))
        {
            errors.push(i32::from(got) - i32::from(want)); // positive bias means reported late
        }
    }

    let precision = all.tp as f64 / (all.tp + all.fp).max(1) as f64;
    let recall = all.tp as f64 / (all.tp + all.missed) as f64;
    let stats = session.stats();
    println!(
        "{} holdout: judged={}/{} TP={} FP={} FN={} TN={} unjudged={} precision={precision:.3} recall={recall:.3}",
        preset.unwrap_or("dry"),
        stats.notes_judged,
        slots().count(),
        all.tp,
        all.fp,
        all.missed,
        all.tn,
        all.unjudged
    );
    for (name, c) in &groups {
        println!(
            "  {name}: TP={} FP={} FN={} TN={} unjudged={}",
            c.tp, c.fp, c.missed, c.tn, c.unjudged
        );
    }
    let n = errors.len();
    let timing = errors.iter().map(|e| e.abs()).max().map(|max| {
        let mae = errors.iter().map(|e| f64::from(e.abs())).sum::<f64>() / n as f64;
        let bias = f64::from(errors.iter().sum::<i32>()) / n as f64;
        (mae, bias, max)
    });
    if let Some((mae, bias, max)) = timing {
        println!(
            "  timed={n}/{} TP: MAE={mae:.2} ms, bias={bias:+.2} ms, max_abs={max} ms",
            all.tp
        );
    } else {
        println!("  timed=0/{} TP: MAE=n/a, bias=n/a, max_abs=n/a", all.tp);
    }

    // One pass and one note per written beat: no overwritten marks or off-sheet predictions.
    assert_eq!(all.tp + all.missed, 17, "frozen positive denominator");
    assert_eq!(session.marks().len() + all.unjudged, slots().count());
    assert_eq!(stats.notes_judged as usize, session.marks().len());
    assert_eq!(stats.notes_hit as usize, all.tp + all.fp);
    if offsets.is_none() || preset.is_some() {
        return; // Report the old scorer and optional wet-tap stress test, without dry-input gates.
    }

    assert_eq!(
        all.unjudged, 0,
        "every written note needs an explicit judgement"
    );
    assert!(
        precision >= 0.90 && recall >= 0.85,
        "precision={precision}, recall={recall}"
    );
    assert_eq!(groups["held"].fp, 0, "ringing is not a new pick");
    assert_eq!(
        groups["silence"].fp, 0,
        "silence is not a rhythm hit either"
    );
    for (group, minimum) in [("re-pick", 2), ("dead", 2), ("ghost", 1), ("palm-muted", 2)] {
        assert!(
            groups[group].tp >= minimum,
            "too few correct {group} attacks"
        );
    }
    assert_eq!(n, all.tp, "every TP must have a timing mark");
    let (mae, bias, max) = timing.expect("no correct timed matches");
    // Average error within one 60 Hz frame, systematic bias below the smallest offset.
    assert!(
        mae <= 16.0 && bias.abs() <= 12.0 && max <= 40,
        "MAE={mae}, bias={bias}, max={max} ms"
    );
}

#[test]
fn practice_timing_holdout() {
    measure(None);
}

#[test]
#[ignore = "optional processed-analysis tap, identical score and performance"]
fn practice_timing_holdout_post_pedals() {
    measure(Some("Metal High Gain"));
}

fn play_performance(preset: Option<&str>, tolerance_secs: f64) -> PracticeSession {
    let score = score();
    let timeline = Timeline::build(&score);
    let settings = PracticeSettings {
        latency_secs: f64::from(DEVICE_MS) / 1000.0,
        tolerance_secs,
        strictness: 0.5,
    };
    let mut session = PracticeSession::new(
        expected_beats(&score.tracks[0], &timeline),
        f64::from(RATE),
        settings,
    );
    let audio = rendered_input(preset);
    let started = std::time::Instant::now();
    let mut fed = 0;
    // A UI drain gathers 2-4 whole 256-frame callbacks (~60 Hz on average). Its anchor is
    // score time at the END of the batch, at 1x, not the callback start or a latency-shifted time.
    for blocks in [3, 3, 4, 2, 3, 4, 3, 3].into_iter().cycle() {
        let end = (fed + blocks * 256).min(audio.len());
        session.feed(&audio[fed..end], end as f64 / f64::from(RATE), true);
        fed = end;
        if fed == audio.len() {
            break;
        }
    }
    println!("  feeding {:.2} audio seconds: {:.1} ms wall", fed as f64 / f64::from(RATE), started.elapsed().as_secs_f64() * 1000.0);
    session
}

fn measure(preset: Option<&str>) {
    let session = play_performance(preset, 0.12);
    evaluate(&session, timing_observation(&session), preset);
}

/// The exact same take with a tighter practice goal. This measures advice,
/// not extra credit: near misses must stay red, and silence gets no timestamp.
#[test]
fn practice_timing_holdout_strict_goal() {
    let session = play_performance(None, 0.050);
    let mut in_time = 0;
    let mut outside = 0;
    let mut correctly_explained = 0;
    let mut wrong_explanations = 0;
    let mut errors = Vec::new();
    let offsets = timing_observation(&session);
    if offsets.is_none() { return; } // Predates any per-note timing feedback.
    for (key, (_, ink, played)) in slots() {
        let (_, wanted) = reference(ink, played);
        let hit = session.marks()[&key];
        let measured = offsets.and_then(|m| m.get(&key)).copied();
        match wanted {
            Some(ms) if ms.unsigned_abs() < 50 => { in_time += 1; assert!(hit, "in-time attack lost: {key:?}"); }
            Some(ms) => {
                outside += 1;
                assert!(!hit, "outside tolerance must not earn credit: {key:?}");
                if let Some(got) = measured {
                    correctly_explained += usize::from(got.signum() == ms.signum());
                    errors.push(got.abs_diff(ms));
                }
            }
            None => { wrong_explanations += usize::from(measured.is_some()); }
        }
    }
    let mae = errors.iter().map(|&e| f64::from(e)).sum::<f64>() / errors.len().max(1) as f64;
    let error = if errors.is_empty() { "n/a".to_owned() } else { format!("{mae:.2} ms") };
    println!("strict 50 ms: in time {in_time}, outside {outside}, correctly explained {correctly_explained}/{outside}, false explanations {wrong_explanations}/11; timing MAE over {} explanations: {error}", errors.len());
    assert_eq!((in_time, outside), (9, 8));
    assert_eq!(session.stats().notes_hit, in_time);
    assert_eq!(session.stats().notes_judged, slots().count() as u32);
    assert_eq!(wrong_explanations, 0);
    assert_eq!(correctly_explained, outside);
    assert!(mae < 12.0);
}
