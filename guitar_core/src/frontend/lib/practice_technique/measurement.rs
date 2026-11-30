//! Frozen synthetic holdout for the live practice path, not a detector unit test.
//! Run from the workspace (the desktop crate selects a window backend):
//! `cargo test --release --workspace --exclude guitar_android measure_practice_techniques -- --ignored --nocapture --test-threads=1`
//!
//! The tab supplies the task and clock, not the audio: no timeline MIDI events,
//! grader features, recordings or fitted thresholds are used to make the takes.
//! Keep this panel fixed across revisions; don't use it to tune the detector.

mod routing;

use std::f64::consts::TAU;
use std::time::{Duration, Instant};

use crate::backend::offline;
use crate::frontend::lib::practice::{NoteKey, PracticeSession, PracticeSettings};
use crate::shared::tab::model::{
    Bend, Harmonic, MasterBar, Score, ScoreTrack, SlideIn, SlideOut, TICKS_PER_QUARTER as Q,
    TabBeat, TabNote, TrackBar,
};
use crate::shared::tab::timeline::Timeline;

const SR: f64 = 48_000.0;
const BATCH: usize = 768; // 16 ms, time-stamped at the *end* of the batch.
const TUNING: [u8; 6] = [64, 59, 55, 50, 45, 40];
const SETTINGS: PracticeSettings = PracticeSettings {
    latency_secs: 0.0,
    tolerance_secs: 0.080,
    strictness: 0.5,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gesture {
    Bend,
    PreRelease,
    InBelow,
    InAbove,
    OffDown,
    OffUp,
    Shift,
    Legato,
    Vibrato,
    Natural,
    Artificial,
    Dead,
    Ghost,
    Hammer,
    Pull,
}

impl Gesture {
    const ALL: [Self; 15] = [
        Self::Bend,
        Self::PreRelease,
        Self::InBelow,
        Self::InAbove,
        Self::OffDown,
        Self::OffUp,
        Self::Shift,
        Self::Legato,
        Self::Vibrato,
        Self::Natural,
        Self::Artificial,
        Self::Dead,
        Self::Ghost,
        Self::Hammer,
        Self::Pull,
    ];

    fn linked(self) -> bool {
        matches!(self, Self::Shift | Self::Legato | Self::Hammer | Self::Pull)
    }

    fn interval(self, take: Take) -> i16 {
        match self {
            Self::Hammer => take.step.abs(),
            Self::Pull => -take.step.abs(),
            _ => take.step,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Correct,
    Wrong,
    Omit,
    Plain,
}

impl Case {
    const ALL: [Self; 4] = [Self::Correct, Self::Wrong, Self::Omit, Self::Plain];
}

#[derive(Clone, Copy)]
struct Take {
    seed: u32,
    string: u8,
    fret: i16,
    node: i16, // touched fret for a natural harmonic
    step: i16, // signed slide interval; hammer/pull use its magnitude
    bend_qt: u8,
    bpm: f64,
    offset_ms: f64,
}

// Four distinct performances per gesture, not four replays of one waveform.
// Seeds choose attack phase, partial phases/brightness, pick noise and damping.
// Nuisance variables are paired across *all* counterfactuals and both graders.
const PANEL: [Take; 4] = [
    Take {
        seed: 0x4d27_b819,
        string: 5,
        fret: 7,
        node: 7,
        step: 3,
        bend_qt: 4,
        bpm: 113.0,
        offset_ms: -17.0,
    },
    Take {
        seed: 0xa819_7c53,
        string: 3,
        fret: 9,
        node: 5,
        step: -4,
        bend_qt: 2,
        bpm: 139.0,
        offset_ms: 11.0,
    },
    Take {
        seed: 0x72e3_1d95,
        string: 4,
        fret: 11,
        node: 12,
        step: 2,
        bend_qt: 6,
        bpm: 124.0,
        offset_ms: -6.0,
    },
    Take {
        seed: 0xd652_03af,
        string: 2,
        fret: 8,
        node: 7,
        step: -5,
        bend_qt: 4,
        bpm: 151.0,
        offset_ms: 23.0,
    },
];

fn key(beat: u16) -> NoteKey {
    NoteKey {
        bar: 0,
        voice: 0,
        beat,
        note: 0,
    }
}

struct Fixture {
    g: Gesture,
    take: Take,
    score: Score,
    timeline: Timeline,
    keys: Vec<NoteKey>,
}

impl Fixture {
    fn new(g: Gesture, take: Take) -> Self {
        let note = |fret| TabNote {
            string: take.string,
            fret,
            velocity: 92,
            ..Default::default()
        };
        let mut source = note(match g {
            Gesture::Natural => take.node,
            Gesture::Ghost => take.fret + 3, // ordinary, different pitch for the level reference
            _ => take.fret,
        });
        match g {
            Gesture::Bend => source.bend = Some(Bend::up(take.bend_qt, false)),
            Gesture::PreRelease => {
                source.bend = Some(Bend {
                    points: vec![(0, take.bend_qt), (3, take.bend_qt), (9, 0), (Bend::END, 0)],
                })
            }
            Gesture::InBelow => source.slide_in = Some(SlideIn::FromBelow),
            Gesture::InAbove => source.slide_in = Some(SlideIn::FromAbove),
            Gesture::OffDown => source.slide = Some(SlideOut::Down),
            Gesture::OffUp => source.slide = Some(SlideOut::Up),
            Gesture::Shift => source.slide = Some(SlideOut::Shift),
            Gesture::Legato => source.slide = Some(SlideOut::Legato),
            Gesture::Vibrato => source.vibrato = true,
            Gesture::Natural => source.harmonic = Some(Harmonic::Natural),
            Gesture::Artificial => source.harmonic = Some(Harmonic::Artificial),
            Gesture::Dead => source.dead = true,
            Gesture::Hammer | Gesture::Pull => source.hammer = true, // outgoing, never on destination
            Gesture::Ghost => {}
        }
        let beat = |n: i64, notes| TabBeat {
            start: n * Q,
            duration: Q,
            value: 4,
            notes,
            ..Default::default()
        };
        let mut voice = vec![beat(0, vec![]), beat(1, vec![source])];
        let keys = if g.linked() {
            voice.push(beat(2, vec![note(take.fret + g.interval(take))]));
            vec![key(1), key(2)]
        } else if g == Gesture::Ghost {
            voice.push(beat(
                2,
                vec![TabNote {
                    ghost: true,
                    ..note(take.fret)
                }],
            ));
            vec![key(2)] // do not let the reference earn the ghost a hit
        } else {
            vec![key(1)]
        };
        // A real leading and trailing rest: feed through the final decision and delay tail.
        voice.push(beat(voice.len() as i64, vec![]));
        let bar = MasterBar {
            numerator: voice.len() as u32,
            denominator: 4,
            ..Default::default()
        };
        let track = ScoreTrack {
            name: format!("synthetic {g:?}"),
            tuning: TUNING.to_vec(),
            volume: 100,
            program: 27,
            bars: vec![TrackBar {
                voices: vec![voice],
            }],
            ..Default::default()
        };
        let score = Score {
            initial_tempo: take.bpm,
            bars: vec![bar],
            tracks: vec![track],
            ..Default::default()
        };
        let timeline = Timeline::build(&score);
        Self {
            g,
            take,
            score,
            timeline,
            keys,
        }
    }

    fn onset(&self, beat: i64) -> usize {
        let offset = self.take.offset_ms * if beat == 1 { 1.0 } else { -0.6 };
        frames(self.timeline.occurrences[0].tick_to_secs(beat * Q) + offset * 0.001)
    }
}

fn frames(secs: f64) -> usize {
    (secs * SR).round() as usize
}

// Specified PRNG rather than a dependency/platform RNG. Never seeded by the clock.
struct Noise(u32);
impl Noise {
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f64 / (u32::MAX as f64 + 1.0)
    }
}

#[derive(Clone, Copy)]
enum Color {
    String,
    Chime,
    Mute,
    Scrape,
}

struct Pluck {
    rng: Noise,
    phase: f64,
    partial_phase: [f64; 3],
    gain: f64,
    brightness: f64,
    decay: f64,
    rise: f64,
    tuning_error: f64,
    fast_noise: f64,
    slow_noise: f64,
}

impl Pluck {
    fn new(mut rng: Noise) -> Self {
        Self {
            phase: rng.unit() * TAU,
            partial_phase: std::array::from_fn(|_| rng.unit() * TAU),
            gain: 0.20 + 0.07 * rng.unit(),
            brightness: 0.7 + 0.5 * rng.unit(),
            decay: 1.4 + 1.2 * rng.unit(),
            rise: 0.0012 + 0.002 * rng.unit(),
            tuning_error: (rng.unit() - 0.5) * 0.07,
            fast_noise: 0.0,
            slow_noise: 0.0,
            rng,
        }
    }

    /// Add one portion of the same string. `age` continues across an unpicked
    /// transition; a second pick renews the envelope/noise, not the pitch clock.
    /// Integrate instantaneous frequency (sin(f(t) * t) would be the wrong glide).
    fn play(
        &mut self,
        out: &mut [f32],
        age: f64,
        damp: bool,
        color: Color,
        level: f64,
        midi_at: impl Fn(f64, f64) -> f64,
    ) {
        let len = out.len();
        for (i, x) in out.iter_mut().enumerate() {
            let t = i as f64 / SR;
            let a = age + t;
            let midi =
                midi_at(t, i as f64 / len as f64) + self.tuning_error + 0.06 * (-45.0 * a).exp();
            let p = self.phase;
            self.phase += TAU * 440.0 / SR * ((midi - 69.0) / 12.0).exp2();
            if self.phase >= TAU {
                self.phase -= TAU;
            }
            let white = 2.0 * self.rng.unit() - 1.0;
            self.fast_noise += 0.52 * (white - self.fast_noise);
            self.slow_noise += 0.055 * (white - self.slow_noise);
            let band = self.fast_noise - self.slow_noise;
            let pick = (white - self.slow_noise) * (-a / 0.0045).exp();
            let bright = self.brightness * (-3.8 * a).exp();
            let body = match color {
                Color::String => {
                    p.sin()
                        + bright
                            * (0.46 * (2.0 * p + self.partial_phase[0]).sin()
                                + 0.27 * (3.0 * p + self.partial_phase[1]).sin()
                                + 0.14 * (5.0 * p + self.partial_phase[2]).sin())
                        + 0.58 * pick
                }
                Color::Chime => {
                    p.sin()
                        + bright
                            * (0.17 * (2.0 * p + self.partial_phase[0]).sin()
                                + 0.06 * (3.0 * p + self.partial_phase[1]).sin())
                        + 0.22 * pick
                }
                // Brief band-limited unvoiced impact vs a sustained string rub.
                Color::Mute => (2.8 * band + 0.15 * p.sin()) * (-a / 0.014).exp(),
                Color::Scrape => 1.3 * band * (-a / 0.23).exp(),
            };
            let env = (1.0 - (-a / self.rise).exp()) * (-a * self.decay).exp();
            let release = if damp {
                ((len - i - 1) as f64 / (0.012 * SR)).min(1.0)
            } else {
                1.0
            };
            *x = (level * self.gain * env * release * body) as f32;
        }
    }
}

fn ease(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

// First note's trajectory in semitones. Curves are generated here, not by reading
// the score synth's exact bend steps or a practice detector's search templates.
fn motion(g: Gesture, v: Take, c: Case, t: f64, u: f64) -> f64 {
    if matches!(c, Case::Plain | Case::Omit) {
        return 0.0;
    }
    let wrong = c == Case::Wrong;
    let bend = f64::from(v.bend_qt) * 0.5;
    let span = (2.8 + 0.43 * f64::from(v.step.abs())) * if wrong { -1.0 } else { 1.0 };
    match g {
        Gesture::Bend => (bend + if wrong { 2.0 } else { 0.0 }) * ease((u - 0.05) / 0.46),
        Gesture::PreRelease => {
            let ramp = ease((u - 0.24) / 0.50);
            bend * if wrong { ramp } else { 1.0 - ramp }
        }
        Gesture::InBelow => -span * (1.0 - ease(u / 0.32)),
        Gesture::InAbove => span * (1.0 - ease(u / 0.32)),
        Gesture::OffDown => -span * ease((u - 0.54) / 0.44),
        Gesture::OffUp => span * ease((u - 0.54) / 0.44),
        Gesture::Shift | Gesture::Legato => f64::from(v.step) * ease((u - 0.63) / 0.36),
        Gesture::Vibrato => {
            let rate = if wrong {
                1.0
            } else {
                4.8 + 0.38 * f64::from(v.step.abs())
            };
            (0.26 + 0.04 * f64::from(v.step.abs())) * ease(u / 0.12) * (TAU * rate * t).sin()
        }
        _ => 0.0,
    }
}

fn performance(f: &Fixture, c: Case) -> Vec<f32> {
    let (g, v) = (f.g, f.take);
    let mut out = vec![0.0; frames(f.timeline.duration_secs)];
    let paired = g.linked() || g == Gesture::Ghost;
    if c == Case::Omit && !paired {
        return out;
    }

    let mut rng = Noise(v.seed); // same draw order for every sounding counterfactual
    let duration = frames(60.0 / v.bpm * (0.87 + 0.10 * rng.unit()));
    let ghost_level = 0.23 + 0.08 * rng.unit();
    let mut string = Pluck::new(rng);
    let (on, join) = (f.onset(1), f.onset(2));
    let open = f64::from(TUNING[usize::from(v.string - 1)]);
    let fret = open + f64::from(v.fret);
    let (mut midi, mut color) = (fret, Color::String);
    let gesture_audio = matches!(c, Case::Correct | Case::Wrong);
    match g {
        Gesture::Ghost => midi += 3.0, // same normal reference in all four cases
        Gesture::Natural => {
            // Physical partial of the OPEN string, not the pitch of the written fret.
            let partial: f64 = match v.node {
                12 => 2.0,
                7 => 3.0,
                5 => 4.0,
                _ => unreachable!(),
            };
            midi = if gesture_audio {
                color = Color::Chime;
                let sounding = if c == Case::Correct {
                    partial
                } else if partial == 3.0 {
                    2.0
                } else {
                    3.0
                };
                open + 12.0 * sounding.log2()
            } else {
                open + f64::from(v.node)
            };
        }
        Gesture::Artificial if gesture_audio => {
            color = Color::Chime;
            midi += if c == Case::Correct {
                12.0
            } else {
                12.0 * 3.0_f64.log2()
            };
        }
        Gesture::Dead if gesture_audio => {
            color = if c == Case::Correct {
                Color::Mute
            } else {
                Color::Scrape
            }
        }
        _ => {}
    }
    let repick = match c {
        Case::Correct => matches!(g, Gesture::Shift | Gesture::Ghost),
        Case::Wrong => matches!(g, Gesture::Legato | Gesture::Ghost), // swap shift vs legato
        Case::Plain => true,
        Case::Omit => false,
    };
    let end = if g == Gesture::Ghost {
        join - frames(0.044)
    } else if paired {
        join
    } else {
        on + duration
    };
    let damp = !paired || repick || c == Case::Omit;
    // When the destination is missing, still play its source (including a
    // slide toward the destination), then mute it. Do not erase both cues.
    let source_case = if c == Case::Omit { Case::Correct } else { c };
    string.play(&mut out[on..end], 0.0, damp, color, 1.0, |t, u| {
        midi + motion(g, v, source_case, t, u)
    });
    if !paired || c == Case::Omit {
        return out;
    }

    let age = if repick { 0.0 } else { (join - on) as f64 / SR };
    let mut step = f64::from(g.interval(v));
    let (target, level) = if g == Gesture::Ghost {
        (
            fret + if c == Case::Wrong { 3.0 } else { 0.0 },
            if c == Case::Plain { 1.0 } else { ghost_level },
        )
    } else {
        if matches!(g, Gesture::Hammer | Gesture::Pull) && c == Case::Wrong {
            step += 2.0 * step.signum();
        }
        (fret + step, 1.0)
    };
    string.play(
        &mut out[join..join + duration],
        age,
        true,
        Color::String,
        level,
        |t, _| {
            // Finger contact changes speaking length rapidly but does not re-strike the string.
            if matches!(g, Gesture::Hammer | Gesture::Pull) && !repick {
                target - step * (1.0 - ease(t / 0.005))
            } else {
                target
            }
        },
    );
    out
}

fn rms(pcm: &[f32]) -> f32 {
    (pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len() as f32).sqrt()
}

fn grade(f: &Fixture, pcm: &[f32], check_techniques: bool) -> Option<bool> {
    let mut session = PracticeSession::for_track(
        &f.score.tracks[0],
        &f.timeline,
        SR,
        SETTINGS,
        check_techniques,
    );
    let mut end = 0;
    for chunk in pcm.chunks(BATCH) {
        end += chunk.len();
        session.feed(chunk, end as f64 / SR, true);
    }
    // Require an explicit verdict on *every* selected key, regardless of where
    // the grader attaches an outgoing technique. A missing mark is not a miss.
    f.keys
        .iter()
        .try_fold(true, |ok, k| session.marks().get(k).map(|&hit| ok && hit))
}

#[derive(Default, Clone, Copy)]
struct Counts {
    hit: u32,
    miss: u32,
    ungraded: u32,
}
impl Counts {
    fn record(&mut self, mark: Option<bool>) {
        match mark {
            Some(true) => self.hit += 1,
            Some(false) => self.miss += 1,
            None => self.ungraded += 1,
        }
    }

    fn cell(self, want_hit: bool) -> String {
        let n = self.hit + self.miss + self.ungraded;
        let count = if want_hit { self.hit } else { self.miss };
        format!("{count}/{n}:{}", self.ungraded)
    }
}

#[derive(Clone, Copy, Default)]
struct Row {
    trials: [Counts; Case::ALL.len()],
    grading: Duration,
}

#[test]
#[ignore]
fn measure_practice_techniques() {
    let start = Instant::now();
    let preset = offline::factory_preset("Blues Crunch").expect("factory Blues Crunch preset");
    assert_eq!(SR, f64::from(offline::RENDER_RATE), "offline input clock");
    println!(
        "Synthetic holdout v1 | {} fixed takes x {} trials x {} gestures; {} Hz mono, {}-sample end-stamped feeds; latency {} ms, tolerance {} ms, strictness {}.",
        PANEL.len(),
        Case::ALL.len(),
        Gesture::ALL.len(),
        SR,
        BATCH,
        SETTINGS.latency_secs * 1000.0,
        SETTINGS.tolerance_secs * 1000.0,
        SETTINGS.strictness
    );
    println!(
        "One score + timeline per take. Same PCM for technique on and legacy/off. Crunch = one fresh factory chain per whole performance, unity input scaling, no per-note leveling."
    );
    println!(
        "Wrong = overbend / inverted release / opposite slide-in or -off / swapped destination pick (shift-legato) / 1 Hz wobble / wrong harmonic partial / long scrape / quiet wrong fret / wrong legato interval (hammer-pull)."
    );
    println!(
        "Omit = silence at target (source/reference retained for pairs). Plain = normal picked fretted pitch(es), no technique; for hammer/pull this is the correct interval re-picked."
    );
    println!(
        "Cells = count/all:ungraded. A=correct accepted, W=wrong rejected, O=omission rejected, FP=plain accepted. Absent marks count ONLY as ungraded. Linked gestures require both keys; ghost only its own key. ms = grading time, excludes synthesis/FX."
    );
    println!(
        "{:<12} {:<7} | {:^34} | {:^34}",
        "", "", "technique on", "legacy/off"
    );
    println!(
        "{:<12} {:<7} | {:>6} {:>6} {:>6} {:>6} {:>6} | {:>6} {:>6} {:>6} {:>6} {:>6}",
        "gesture", "signal", "A", "W", "O", "FP", "ms", "A", "W", "O", "FP", "ms"
    );
    for g in Gesture::ALL {
        let mut counts = [[Row::default(); 2]; 2]; // signal, grader
        for v in PANEL {
            let f = Fixture::new(g, v);
            for (col, c) in Case::ALL.into_iter().enumerate() {
                let dry = performance(&f, c);
                // render_at normally levels the input; passing its own RMS preserves
                // the DI gain into the amp, including a quiet note after a loud one.
                let wet = offline::render_at(preset.pedals.clone(), &dry, rms(&dry));
                for (signal, pcm) in [dry.as_slice(), wet.as_slice()].into_iter().enumerate() {
                    for (grader, check) in [true, false].into_iter().enumerate() {
                        let row = &mut counts[signal][grader];
                        let start_grade = Instant::now();
                        row.trials[col].record(grade(&f, pcm, check));
                        row.grading += start_grade.elapsed();
                    }
                }
            }
        }
        let name = format!("{g:?}");
        for (signal, rows) in ["dry", "crunch"].into_iter().zip(counts) {
            print!("{name:<12} {signal:<7}");
            for row in rows {
                let [a, w, o, fp] = row.trials;
                print!(
                    " | {:>6} {:>6} {:>6} {:>6} {:>6}",
                    a.cell(true),
                    w.cell(false),
                    o.cell(false),
                    fp.cell(true),
                    row.grading.as_millis()
                );
            }
            println!();
        }
    }
    let performances = Gesture::ALL.len() * PANEL.len() * Case::ALL.len();
    println!(
        "{performances} synthetic performances, {} session replays; wall {:.2}s including synthesis, factory rendering and grading.",
        performances * 4,
        start.elapsed().as_secs_f64()
    );
    println!(
        "Not player accuracy: four monophonic modeled takes, one chain, no room/latency variation. At natural fret 12 even a plain fret shares the harmonic's pitch."
    );
}

#[test]
fn fixture_preserves_reference_and_outgoing_articulation() {
    let v = PANEL[0];
    let ghost = Fixture::new(Gesture::Ghost, v);
    let right = performance(&ghost, Case::Correct);
    let omit = performance(&ghost, Case::Omit);
    assert_eq!(right, performance(&ghost, Case::Correct));
    let (on, join, width) = (ghost.onset(1), ghost.onset(2), frames(0.10));
    assert_eq!(&right[..join], &omit[..join]);
    assert!(omit[join..].iter().all(|&s| s == 0.0));
    let ratio = rms(&right[join..join + width]) / rms(&right[on..on + width]);
    assert!(
        (0.15..0.45).contains(&ratio),
        "ghost/reference RMS: {ratio}"
    );
    assert_eq!(ghost.keys, [key(2)]);
    for g in [Gesture::Hammer, Gesture::Pull] {
        let f = Fixture::new(g, v);
        let beats = &f.score.tracks[0].bars[0].voices[0];
        let (src, dst) = (&beats[1].notes[0], &beats[2].notes[0]);
        assert!(src.hammer && !dst.hammer);
        assert_eq!(src.string, dst.string);
        assert_eq!(dst.fret > src.fret, g == Gesture::Hammer);
        assert_eq!(f.keys, [key(1), key(2)]);
    }
}
