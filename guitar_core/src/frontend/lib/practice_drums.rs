//! Timing-only drum practice. GM keys describe what the *score* asks for;
//! a single microphone, pad or key attack can play a whole simultaneous group.
//! We do not try to identify a drum by its sound.

use std::collections::VecDeque;

use super::{ExpectedBeat, NoteKey, PracticeSession, PracticeSettings, SEEK_JUMP_SECS};
use crate::shared::tab::{model::ScoreTrack, timeline::Timeline};

/// Percussion targets in playback order. A GP percussion note's fret is its GM
/// key, not an offset from an open string. A ghost stroke is still a stroke;
/// a rest or a tie continuation has no attack. Only equal score times merge.
pub fn expected_hits(track: &ScoreTrack, timeline: &Timeline) -> Vec<ExpectedBeat> {
    let mut hits = Vec::new();
    if !track.percussion {
        return hits;
    }
    for occ in &timeline.occurrences {
        let Some(bar) = track.bars.get(occ.bar) else {
            continue;
        };
        for (voice, beats) in bar.voices.iter().enumerate() {
            for (beat, group) in beats.iter().enumerate() {
                let notes: Vec<_> = group
                    .notes
                    .iter()
                    .enumerate()
                    .filter(|(_, stroke)| !stroke.tie && (0..=127).contains(&stroke.fret))
                    .map(|(note, stroke)| {
                        let key = NoteKey {
                            bar: occ.bar,
                            voice: voice as u8,
                            beat: beat as u16,
                            note: note as u8,
                        };
                        (key, stroke.fret as u8)
                    })
                    .collect();
                if !notes.is_empty() {
                    hits.push(ExpectedBeat {
                        secs: occ.tick_to_secs(group.start),
                        notes,
                    });
                }
            }
        }
    }
    // Sort across voices *and* occurrences: an overfull GP bar can run into
    // the next one. Merge equal times, never distinct, closely spaced strokes.
    hits.sort_by(|a, b| a.secs.total_cmp(&b.secs));
    hits.dedup_by(|later, earlier| {
        if later.secs != earlier.secs {
            return false;
        }
        earlier.notes.append(&mut later.notes);
        true
    });
    hits
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DrumLane {
    Kick,
    Snare,
    Hat,
    Other,
}

impl DrumLane {
    pub fn from_gm(key: u8) -> Self {
        match key {
            35 | 36 => Self::Kick,
            37 | 38 | 40 => Self::Snare, // including side stick
            42 | 44 | 46 => Self::Hat,
            _ => Self::Other,
        }
    }
}

fn expected_lanes(beat: &ExpectedBeat) -> Vec<DrumLane> {
    let mut lanes: Vec<_> = beat
        .notes
        .iter()
        .map(|&(_, gm)| DrumLane::from_gm(gm))
        .collect();
    lanes.sort_unstable();
    lanes.dedup();
    lanes
}

#[derive(Clone, Debug, PartialEq)]
pub struct HitResult {
    /// Target position on the expanded score, not the input timestamp.
    pub score_secs: f64,
    /// Distinct expected lanes, in kit order, also present on a miss.
    pub lanes: Vec<DrumLane>,
    /// Performed minus expected, in *real* milliseconds (+late, -early).
    /// `None` means no attack in the timing window.
    pub delta_ms: Option<f64>,
}

impl PracticeSession {
    /// Enables attack rather than pitch judging. Pass [`expected_hits`] here.
    pub fn new_drums(
        hits: Vec<ExpectedBeat>,
        sample_rate: f64,
        settings: PracticeSettings,
    ) -> Self {
        let mut session = Self::new(hits, sample_rate, settings);
        let mut state = DrumState::new(session.sample_rate);
        for (_, key) in session.beats.iter().flat_map(|b| &b.notes) {
            let lane = DrumLane::from_gm(*key);
            if !state.lanes.contains(&lane) {
                state.lanes.push(lane);
            }
        }
        state.group_keys.extend(
            session
                .beats
                .iter()
                .filter_map(|b| b.notes.first().map(|n| n.0)),
        );
        state.lanes.sort_unstable();
        session.drums = Some(Box::new(state));
        session
    }

    /// Lanes provided by this score, including before the first hit is judged.
    pub fn drum_lanes(&self) -> &[DrumLane] {
        self.drums.as_ref().map_or(&[], |d| d.lanes.as_slice())
    }

    /// Next kit group in the written part, for a cue before the player hits it.
    pub fn next_drum_lanes(&self, score_secs: f64) -> Option<Vec<DrumLane>> {
        self.drums.as_ref()?;
        let next = self.beats.partition_point(|b| b.secs < score_secs);
        self.beats.get(next).map(expected_lanes)
    }

    pub fn is_drums(&self) -> bool {
        self.drums.is_some()
    }

    /// Detected strokes that can no longer match any chart group. A miss
    /// is an unplayed *target*, an extra is an unmatched *input attack*.
    pub fn extra_drum_strokes(&self) -> u32 {
        self.drums.as_ref().map_or(0, |d| d.extras)
    }

    /// Score seconds per real second (default 1). Set before `feed`, using
    /// the same speed factor the UI used for the latency/tolerance settings.
    pub fn set_drum_speed(&mut self, speed: f64) {
        if let Some(drums) = self.drums.as_mut()
            && speed.is_finite()
            && speed > 0.0
        {
            drums.speed = speed;
        }
    }

    /// A physical key-down at the supplied *heard* score position. Call after
    /// feeding the current playing frame; do not subtract microphone latency.
    /// Auto-repeat is not an attack: discard repeat key events in the UI.
    pub fn tap_drum(&mut self, score_secs: f64) {
        if let Some(d) = self.drums.as_mut()
            && let Some(last) = d.last_score
            && score_secs.is_finite()
        {
            d.attack(d.now + (score_secs - last) * d.wall_per_score);
        }
    }

    /// Most recent 128 judged targets, oldest first, across loop passes. Empty
    /// for pitched sessions. Pause keeps feedback; `reset` clears it and stats.
    pub fn drum_results(&self) -> impl DoubleEndedIterator<Item = &HitResult> {
        self.drums.iter().flat_map(|d| d.results.iter())
    }
}

/// A rising edge in broadband energy catches kicks and pads. A second,
/// high-passed envelope also catches a quiet stick over a loud ringing kick;
/// it is *not* a lane classifier. Both feed the same hysteresis and 30 ms hold.
#[derive(Default)]
struct Envelope {
    fast: f32,
    slow: f32,
}

impl Envelope {
    fn level(&mut self, x: f32, fast: f32, slow: f32, floor: f32) -> f32 {
        let power = x * x;
        self.fast += fast * (power - self.fast);
        self.slow += slow * (power - self.slow);
        self.fast / floor.max(4.0 * self.slow)
    }
}

struct Detector {
    broad: Envelope,
    bright: Envelope,
    low_pass: f32,
    low_alpha: f32,
    fast_alpha: f32,
    slow_alpha: f32,
    high: bool,
    hold: usize,
    hold_samples: usize,
}

impl Detector {
    fn new(rate: f64) -> Self {
        let alpha = |seconds: f64| (1.0 - (-1.0 / (rate * seconds)).exp()) as f32;
        Self {
            broad: Envelope::default(),
            bright: Envelope::default(),
            low_pass: 0.0,
            low_alpha: alpha(1.0 / (std::f64::consts::TAU * 1000.0)),
            fast_alpha: alpha(0.0015),
            slow_alpha: alpha(0.035),
            high: false,
            hold: 0,
            hold_samples: (0.030 * rate).ceil() as usize,
        }
    }

    fn step(&mut self, sample: f32, floor_power: f32) -> bool {
        let bright = sample - self.low_pass;
        self.low_pass += self.low_alpha * bright;
        let broadband = self
            .broad
            .level(sample, self.fast_alpha, self.slow_alpha, floor_power);
        let strength =
            broadband.max(
                self.bright
                    .level(bright, self.fast_alpha, self.slow_alpha, floor_power),
            );
        self.hold = self.hold.saturating_sub(1);
        if strength < 0.65 {
            self.high = false;
        } else if strength >= 1.0 && !self.high {
            self.high = true;
            if self.hold == 0 {
                self.hold = self.hold_samples;
                return true;
            }
        }
        false
    }
}

fn floor_power(settings: PracticeSettings) -> f32 {
    (0.008 + 0.010 * settings.strictness.clamp(0.0, 1.0) as f32).powi(2)
}

const RECENT_RESULTS: usize = 128;
const EPS: f64 = 1e-9; // comparisons at frame/window boundaries, not a timing tolerance

#[derive(Clone, Copy)]
struct Target {
    index: usize,
    when: f64,
    tolerance: f64,
}

pub(super) struct DrumState {
    /// One representative mark per onset, also across voices and repeats.
    pub(super) group_keys: std::collections::HashSet<NoteKey>,
    lanes: Vec<DrumLane>,
    detector: Detector,
    speed: f64,
    last_score: Option<f64>,
    /// Monotonic real seconds across the loop seam, shared by target and attack
    /// timestamps. Thus a delayed mic hit cannot play both sides of the wrap.
    now: f64,
    last_step: f64,
    had_audio: bool,
    wall_per_score: f64,
    targets: VecDeque<Target>,
    attacks: VecDeque<f64>,
    /// Settled extras since Reset; pause/seek discard only undecided input.
    extras: u32,
    previous_target: Option<f64>,
    /// Pending targets belonging to the old pass, for the loop trainer.
    tail: usize,
    results: VecDeque<HitResult>,
}

impl DrumState {
    fn new(rate: f64) -> Self {
        Self {
            group_keys: Default::default(),
            lanes: Vec::new(),
            detector: Detector::new(rate),
            speed: 1.0,
            last_score: None,
            now: 0.0,
            last_step: 1.0 / 60.0,
            had_audio: false,
            wall_per_score: 1.0,
            targets: VecDeque::new(),
            attacks: VecDeque::new(),
            extras: 0,
            previous_target: None,
            tail: 0,
            results: VecDeque::new(),
        }
    }

    pub(super) fn settling(&self) -> bool {
        self.tail > 0
    }

    fn clear_transport(&mut self) {
        self.last_score = None;
        self.now = 0.0;
        self.last_step = 1.0 / 60.0;
        self.had_audio = false;
        self.targets.clear();
        self.attacks.clear();
        self.previous_target = None;
        self.tail = 0;
        self.detector.broad = Envelope::default();
        self.detector.bright = Envelope::default();
        self.detector.low_pass = 0.0;
        self.detector.hold = 0;
        self.detector.high = false;
    }

    pub(super) fn reset(&mut self) {
        self.clear_transport();
        self.results.clear();
        self.extras = 0;
    }

    fn attack(&mut self, when: f64) {
        // A latency-compensated mic hit can precede an already received tap.
        let i = self.attacks.partition_point(|&a| a <= when);
        self.attacks.insert(i, when);
    }

    pub(super) fn feed(
        &mut self,
        s: &mut PracticeSession,
        samples: &[f32],
        score_secs: f64,
        playing: bool,
    ) {
        if !playing || !score_secs.is_finite() {
            self.clear_transport();
            return;
        }
        let batch = samples.len() as f64 / s.sample_rate;
        let delta = self.last_score.map_or(0.0, |last| score_secs - last);
        if delta > SEEK_JUMP_SECS + 2.0 * batch * self.speed {
            self.clear_transport(); // seek: don't charge skipped bars as misses
        }
        let wrapped = delta < -0.05;
        if wrapped {
            self.tail = self.targets.len();
        }
        self.wall_per_score = 1.0 / self.speed;
        if wrapped || self.last_score.is_none() {
            // At a discontinuity there is no usable score interval. Use the
            // real batch duration (one frame's estimate for keyboard-only).
            let dt = if samples.is_empty() {
                self.last_step
            } else {
                batch
            };
            self.now += dt;
            let start = score_secs - dt * self.speed;
            s.drum_next = s.beats.partition_point(|b| b.secs < start - EPS);
        } else {
            // Between audio anchors the samples measure the real elapsed time,
            // even with a non-linear score/backing sync map. On empty frames
            // use the transport rate instead (also permits keyboard-only use).
            let dt = if self.had_audio && !samples.is_empty() {
                if delta > EPS {
                    self.wall_per_score = batch / delta;
                }
                batch
            } else {
                delta.max(0.0) * self.wall_per_score
            };
            self.now += dt;
            if dt > 0.0 {
                self.last_step = dt;
            }
        }
        self.last_score = Some(score_secs);
        self.had_audio = !samples.is_empty();
        let tolerance = s.settings.tolerance_secs.max(0.0) / self.speed;
        let latency = s.settings.latency_secs / self.speed;
        while let Some(beat) = s.beats.get(s.drum_next)
            && beat.secs <= score_secs + EPS
        {
            let when = self.now - (score_secs - beat.secs) * self.wall_per_score;
            self.targets.push_back(Target {
                index: s.drum_next,
                when,
                tolerance,
            });
            s.drum_next += 1;
        }
        let floor = floor_power(s.settings);
        for (i, &sample) in samples.iter().enumerate() {
            if self.detector.step(sample, floor) {
                self.attack(self.now - (samples.len() - i) as f64 / s.sample_rate - latency);
            }
        }
        if !wrapped || self.settling() {
            self.judge(s, latency);
        }
        // Bound the attack queue in long rests, even if the user keeps tapping.
        let keep = self
            .targets
            .front()
            .map_or(self.now - tolerance, |t| t.when - t.tolerance);
        while self.attacks.front().is_some_and(|a| *a < keep - EPS) {
            // Matches were removed by `judge`. The recognition horizon is
            // now past this remaining stroke (including during a rest).
            self.attacks.pop_front();
            if !s.beats.is_empty() {
                self.extras = self.extras.saturating_add(1);
            }
        }
    }

    fn judge(&mut self, s: &mut PracticeSession, latency: f64) {
        while let Some(&t) = self.targets.front() {
            if self.now <= t.when + t.tolerance + latency.max(0.0) + EPS {
                break;
            }
            // Each target owns its tolerance window up to the midpoint of a
            // neighbour. A duplicate/distant flam cannot fill a neighbouring
            // beat just because that beat happens to be judged first.
            let right = self
                .targets
                .get(1)
                .map_or(f64::INFINITY, |n| (n.when + t.when) / 2.0);
            let left = self
                .previous_target
                .map_or(f64::NEG_INFINITY, |p| (p + t.when) / 2.0);
            let best = self
                .attacks
                .iter()
                .copied()
                .enumerate()
                .filter(|&(_, a)| {
                    a > left + EPS && a <= right + EPS && (a - t.when).abs() <= t.tolerance + EPS
                })
                .min_by(|(_, a), (_, b)| (a - t.when).abs().total_cmp(&(b - t.when).abs()));
            // A very late candidate could still be closer to an *unplayed*
            // target. Wait only in that ambiguous case, at most one tolerance.
            if right.is_infinite() && best.is_some_and(|(_, a)| a > (self.now + t.when) / 2.0 + EPS)
            {
                break;
            }
            let delta_ms = best.map(|(i, a)| {
                self.attacks.remove(i);
                (a - t.when) * 1000.0
            });
            self.targets.pop_front();
            self.previous_target = Some(t.when);
            let beat = s.beats[t.index].clone();
            let lanes = expected_lanes(&beat);
            if self.results.len() == RECENT_RESULTS {
                self.results.pop_front();
            }
            self.results.push_back(HitResult {
                score_secs: beat.secs,
                lanes,
                delta_ms,
            });
            // All lanes share this judgement. Attribute the history row to the
            // group's first score note, just like the trainer's group mark.
            if let Some(&(key, _)) = beat.notes.first() {
                s.run.record(crate::shared::practice_timing::NoteAttempt {
                    bar: key.bar,
                    voice: key.voice,
                    beat: key.beat,
                    note: key.note,
                    rhythm_only: true,
                    offset_ms: delta_ms.map(|ms| ms.round() as i16),
                    outside_tolerance_ms: None,
                });
            }
            s.record(&beat, &vec![delta_ms.is_some(); beat.notes.len()]);
            if self.tail > 0 {
                self.tail -= 1;
                if self.tail == 0 {
                    break;
                } // expose the old pass alone to bar_results()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{PracticeStats, expected_beats};
    use super::*;
    use crate::shared::tab::model::{MasterBar, Score, TabBeat, TabNote, TrackBar};

    const SR: usize = 48_000;

    fn stroke(fret: i16) -> TabNote {
        TabNote {
            fret,
            string: 1,
            velocity: 100,
            ..Default::default()
        }
    }

    fn group(start: i64, notes: Vec<TabNote>) -> TabBeat {
        TabBeat {
            start,
            duration: 480,
            value: 8,
            notes,
            ..Default::default()
        }
    }

    fn kit(voices: Vec<Vec<TabBeat>>, master: MasterBar) -> (ScoreTrack, Timeline) {
        let track = ScoreTrack {
            percussion: true,
            capo: 9,
            tuning: vec![83],
            bars: vec![TrackBar { voices }],
            ..Default::default()
        };
        let score = Score {
            initial_tempo: 120.0,
            bars: vec![master],
            tracks: vec![track.clone()],
            ..Default::default()
        };
        (track, Timeline::build(&score))
    }

    fn settings(speed: f64, tolerance: f64, latency: f64) -> PracticeSettings {
        PracticeSettings {
            tolerance_secs: speed * tolerance,
            latency_secs: speed * latency,
            ..Default::default()
        }
    }

    fn simple(times: &[f64], settings: PracticeSettings) -> PracticeSession {
        let hits = times
            .iter()
            .enumerate()
            .map(|(i, &secs)| ExpectedBeat {
                secs,
                notes: vec![(
                    NoteKey {
                        bar: 0,
                        voice: 0,
                        beat: i as u16,
                        note: 0,
                    },
                    38,
                )],
            })
            .collect();
        PracticeSession::new_drums(hits, SR as f64, settings)
    }

    #[test]
    fn gm_groups_keep_original_note_keys_and_expanded_tempo() {
        use DrumLane::*;
        let voice = vec![
            group(
                0,
                vec![
                    stroke(35),
                    TabNote {
                        ghost: true,
                        ..stroke(36)
                    },
                ],
            ),
            group(1, vec![stroke(40)]), // distinct from tick 0, even though < 2 ms later
            group(
                480,
                vec![
                    stroke(-1),
                    stroke(128),
                    TabNote {
                        tie: true,
                        ..stroke(38)
                    },
                ],
            ),
            group(720, vec![]),
            group(960, vec![stroke(44)]),
        ];
        let (mut track, timeline) = kit(
            vec![
                voice,
                vec![group(0, vec![stroke(38), stroke(46), stroke(53)])],
            ],
            MasterBar {
                numerator: 2,
                denominator: 4,
                repeat_open: true,
                repeat_jumps: 1,
                tempo_changes: vec![(0, 120.0), (480, 60.0)],
                ..Default::default()
            },
        );
        let hits = expected_hits(&track, &timeline);
        assert!(expected_beats(&track, &timeline).is_empty());
        assert_eq!(hits.len(), 6);
        assert_eq!(
            hits.iter().map(|h| h.secs).collect::<Vec<_>>(),
            [0.0, 0.5 / 960.0, 0.75, 1.75, 1.75 + 0.5 / 960.0, 2.5]
        );
        assert_eq!(hits[0].notes, hits[3].notes);
        assert_eq!(
            hits[0]
                .notes
                .iter()
                .map(|(k, gm)| (k.voice, k.note, *gm))
                .collect::<Vec<_>>(),
            [(0, 0, 35), (0, 1, 36), (1, 0, 38), (1, 1, 46), (1, 2, 53)]
        );
        let first = hits[0].notes.clone();
        let mut s = PracticeSession::new_drums(hits, SR as f64, settings(1.0, 0.03, 0.0));
        s.feed(&[], 0.0, true);
        s.tap_drum(0.0);
        s.feed(&[], 0.15, true);
        let r: Vec<_> = s.drum_results().collect();
        assert_eq!(r[0].lanes, [Kick, Snare, Hat, Other]);
        assert_eq!(r[0].delta_ms, Some(0.0));
        assert_eq!(r[1].lanes, [Snare]);
        assert_eq!(r[1].delta_ms, None);
        assert!(first.iter().all(|(key, _)| s.marks()[key]));
        assert_eq!((s.stats().notes_hit, s.stats().notes_judged), (5, 6));
        assert_eq!(
            s.bar_results()[&0],
            (1, 2),
            "loop/trainer accuracy uses one vote per attack"
        );
        s.clear_marks_in(0..=0);
        assert!(s.bar_results().is_empty());
        track.percussion = false;
        assert!(expected_hits(&track, &timeline).is_empty());
    }

    #[test]
    fn strokes_in_overfull_bars_follow_playback_order_across_a_repeat() {
        let (track, timeline) = kit(
            vec![vec![
                group(0, vec![stroke(36)]),
                group(960, vec![stroke(38)]),
                group(1200, vec![stroke(42)]),
            ]],
            MasterBar {
                numerator: 1,
                denominator: 4,
                repeat_jumps: 1,
                ..Default::default()
            },
        );
        let hits = expected_hits(&track, &timeline);
        assert_eq!(
            hits.iter().map(|h| h.secs).collect::<Vec<_>>(),
            [0.0, 0.5, 0.625, 1.0, 1.125]
        );
        assert_eq!(
            hits[1].notes.iter().map(|(_, gm)| *gm).collect::<Vec<_>>(),
            [38, 36]
        );
    }

    #[test]
    fn overlapping_windows_take_one_nearest_attack_not_a_neighbours_hit() {
        let mut s = simple(&[0.20, 0.23, 0.275], settings(1.0, 0.060, 0.0));
        s.feed(&[], 0.0, true);
        s.feed(&[], 0.231, true);
        s.tap_drum(0.231);
        s.tap_drum(0.233); // extra tap closest to the *same* target
        s.feed(&[], 0.4, true);
        let deltas: Vec<_> = s.drum_results().map(|r| r.delta_ms).collect();
        assert_eq!(deltas.len(), 3);
        assert_eq!((deltas[0], deltas[2]), (None, None));
        assert!((deltas[1].unwrap() - 1.0).abs() < 1e-8);
        assert_eq!((s.stats().beats_hit, s.stats().beats_judged), (1, 3));
        assert_eq!(s.extra_drum_strokes(), 1, "only the duplicate is extra");
    }

    #[test]
    fn practice_extra_strokes_distinguish_perfect_coverage_from_overplaying() {
        let targets = [0.25, 0.50, 0.75, 1.0];
        for double in [false, true] {
            let mut s = simple(&targets, settings(1.0, 0.030, 0.0));
            let mut strokes = vec![0.0; SR * 13 / 10];
            for &target in &targets {
                let start = (target * SR as f64) as usize;
                strokes[start] = 0.9;
                if double {
                    strokes[start + SR / 10] = 0.7;
                }
            }
            let mut seen = 0;
            for chunk in strokes.chunks(613) {
                seen += chunk.len();
                s.feed(chunk, seen as f64 / SR as f64, true);
            }
            assert_eq!((s.stats().beats_hit, s.stats().beats_judged), (4, 4));
            let measured = s.extra_drum_strokes();
            assert_eq!(measured, if double { 4 } else { 0 });
            eprintln!("four chart targets, doubled={double}: hits 4/4, extra strokes {measured}");
            s.feed(&[], 1.30, false);
            s.tap_drum(1.30); // ignored during pause
            assert_eq!(s.extra_drum_strokes(), if double { 4 } else { 0 });
            s.reset();
            assert_eq!(s.extra_drum_strokes(), 0);
        }
    }

    #[test]
    fn key_and_delayed_audio_keep_real_milliseconds_across_speed_change() {
        // A real 80 ms input delay crosses the speed change: applying the
        // new speed to the whole score-time offset gives the wrong answer.
        let score_at = |t: f64| 0.5 * t.min(0.6) + 1.75 * (t - 0.6).max(0.0);
        let mut s = simple(
            &[score_at(0.24), score_at(0.58), score_at(0.82)],
            settings(0.5, 0.04, 0.08),
        );
        let mut audio = vec![0.0; SR];
        audio[SR * 676 / 1000] = 0.8; // played at 0.596 s, 16 ms late
        for (i, chunk) in audio.chunks(SR / 100).enumerate() {
            let t = (i + 1) as f64 / 100.0;
            let speed = if i < 60 { 0.5 } else { 1.75 };
            s.set_drum_speed(speed);
            s.settings = settings(speed, 0.04, 0.08);
            s.feed(chunk, score_at(t), true);
            if i == 21 {
                s.tap_drum(score_at(t));
            } // played at 0.220 s, no mic delay
        }
        let d: Vec<_> = s.drum_results().map(|r| r.delta_ms).collect();
        assert_eq!(d.len(), 3);
        assert!((d[0].unwrap() + 20.0).abs() < 1e-6);
        assert!((d[1].unwrap() - 16.0).abs() < 1e-6);
        assert_eq!(d[2], None);
    }

    #[test]
    fn audio_anchors_measure_backing_clock_rate_independent_of_slider() {
        // In recording-clock mode settings are in real seconds (slider 1),
        // but the sync map can locally advance the *score* faster or slower.
        let mapped = |t: f64| 1.7 * t.min(0.4) + 0.8 * (t - 0.4).max(0.0);
        let mut s = simple(&[mapped(0.30), mapped(0.50)], settings(1.0, 0.035, 0.060));
        let mut audio = vec![0.0; SR * 7 / 10];
        audio[SR * 348 / 1000] = 0.8;
        for (i, chunk) in audio.chunks_exact(SR / 100).enumerate() {
            let t = (i + 1) as f64 / 100.0;
            s.feed(chunk, mapped(t), true);
            if i == 51 {
                s.tap_drum(mapped(0.516));
            }
        }
        let deltas: Vec<_> = s.drum_results().map(|r| r.delta_ms.unwrap()).collect();
        assert_eq!(deltas.len(), 2);
        assert!((deltas[0] + 12.0).abs() < 1e-6);
        assert!((deltas[1] - 16.0).abs() < 1e-6);
    }

    #[test]
    fn loop_tail_shares_attacks_but_not_marks_with_the_new_pass() {
        let speed = 1.25;
        let mut s = simple(&[0.0, 0.96, 1.02], settings(speed, 0.06, 0.1));
        s.set_drum_speed(speed);
        let mut audio = vec![0.0; SR * 11 / 10];
        audio[SR / 10] = 0.8; // first downbeat
        audio[SR * 876 / 1000] = 0.8; // last beat of pass 1, heard after the wrap
        let mut collected = false;
        for (i, chunk) in audio.chunks(SR / 100).enumerate() {
            let old_tail = s.settling();
            let score = ((i + 1) % 80) as f64 / 100.0 * speed;
            s.feed(chunk, score, true);
            if i == 79 {
                assert!(s.settling());
            }
            if old_tail && !s.settling() {
                assert_eq!(s.bar_results()[&0], (2, 2));
                s.clear_marks_in(0..=0);
                collected = true;
            }
        }
        assert!(collected);
        assert_eq!((s.stats().beats_hit, s.stats().beats_judged), (2, 3));
        assert_eq!(s.bar_results()[&0], (0, 1));
        let last: Vec<_> = s.drum_results().collect();
        assert_eq!(
            last.iter().map(|r| r.score_secs).collect::<Vec<_>>(),
            [0.0, 0.96, 0.0]
        );
        assert!((last[1].delta_ms.unwrap() - 8.0).abs() < 1e-6);
        assert_eq!(last[2].delta_ms, None);
    }

    #[test]
    fn pause_seek_and_reset_do_not_replay_stale_attacks_or_score_skipped_bars() {
        let mut s = simple(&[0.1, 1.5, 1.94, 2.0], settings(1.0, 0.04, 0.0));
        s.feed(&[], 0.0, true);
        s.feed(&[], 0.1, true);
        s.tap_drum(0.1);
        s.feed(&[], 0.1, false);
        s.tap_drum(2.0); // during pause: must not queue
        s.feed(&[], 0.3, true);
        s.feed(&[], 2.0, true); // forward seek
        s.feed(&[], 2.2, true);
        assert_eq!(
            s.drum_results()
                .map(|r| (r.score_secs, r.delta_ms))
                .collect::<Vec<_>>(),
            [(2.0, None)]
        );
        assert_eq!(s.bar_results()[&0], (0, 1));
        s.feed(&[], 2.2, false);
        assert_eq!(s.drum_results().count(), 1);
        s.reset();
        assert!(s.is_drums() && !s.settling());
        assert_eq!(s.stats(), PracticeStats::default());
        assert!(s.marks().is_empty() && s.drum_results().next().is_none());
    }

    #[test]
    fn sustained_ringing_is_one_attack_even_across_input_batches() {
        let mut s = simple(&[0.10, 0.17, 0.24, 0.31], settings(1.0, 0.025, 0.0));
        let audio: Vec<_> = (0..SR / 2)
            .map(|i| {
                let t = i as f64 / SR as f64 - 0.1;
                if t < 0.0 {
                    0.0
                } else {
                    (0.25 * (-2.0 * t).exp() * (std::f64::consts::TAU * 57.0 * t).sin()) as f32
                }
            })
            .collect();
        let mut fed = 0;
        for chunk in audio.chunks(97) {
            fed += chunk.len();
            s.feed(chunk, fed as f64 / SR as f64, true);
        }
        assert_eq!((s.stats().beats_hit, s.stats().beats_judged), (1, 4));
        assert_eq!(
            s.drum_results()
                .map(|r| r.delta_ms.is_some())
                .collect::<Vec<_>>(),
            [true, false, false, false]
        );
    }

    #[test]
    fn quiet_sticks_over_a_sustained_low_pad_still_have_separate_onsets() {
        let mut s = simple(&[0.1, 0.25, 0.36], settings(1.0, 0.02, 0.0));
        let mut audio = vec![0.0; SR / 2];
        for (i, x) in audio.iter_mut().enumerate().skip(SR / 10) {
            *x = 0.48 * (std::f32::consts::TAU * 55.0 * (i - SR / 10) as f32 / SR as f32).sin();
        }
        for start in [SR / 4, SR * 36 / 100] {
            for (i, x) in audio[start..start + SR / 100].iter_mut().enumerate() {
                let t = i as f32 / SR as f32;
                *x += 0.13 * (std::f32::consts::TAU * 4300.0 * t).sin() * (-130.0 * t).exp();
            }
        }
        let mut fed = 0;
        for chunk in audio.chunks(661) {
            fed += chunk.len();
            s.feed(chunk, fed as f64 / SR as f64, true);
        }
        assert_eq!((s.stats().beats_hit, s.stats().beats_judged), (3, 3));
        assert!(
            s.drum_results()
                .all(|r| r.delta_ms.is_some_and(|d| d.abs() < 4.0))
        );
    }

    // Fixed-seed, generated audio only. The detector never receives these
    // labels; the session sees the chart, not the injected jitter or omissions.
    struct Rng(u32);
    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
            self.0
        }
        fn noise(&mut self) -> f32 {
            (self.next() >> 8) as f32 / 8_388_608.0 - 1.0
        }
    }

    const TARGETS: usize = 48;
    const STEP: usize = SR / 5; // 120 BPM eighths at 1.25x: 200 real ms
    const LATENCY: usize = SR * 73 / 1000;

    struct Train {
        audio: Vec<f32>,
        /// Annotated sample of every physical attack as received, extras included.
        arrivals: Vec<usize>,
        /// Reference signed timing of each chart group; no entry for an omission.
        jitter_ms: Vec<Option<f64>>,
    }

    fn hit_train(jitter_seed: u32, noise_seed: u32) -> Train {
        use std::f32::consts::TAU;
        let mut jitter_rng = Rng(jitter_seed);
        let mut events = Vec::new();
        let mut jitter_ms = vec![None; TARGETS];
        for (i, jitter) in jitter_ms.iter_mut().enumerate() {
            let on = (i + 1) * STEP + LATENCY;
            if i % 8 != 3 {
                let offset = (jitter_rng.next() % 2401) as i32 - 1200; // +/-25 ms
                *jitter = Some(offset as f64 * 1000.0 / SR as f64);
                events.push(((on as i64 + offset as i64) as usize, i % 3));
            }
            if i % 12 == 3 {
                events.push((on + SR * 9 / 100, (i + 1) % 3));
            } // 90 ms off-grid
        }
        events.sort_unstable();
        let mut rng = Rng(noise_seed);
        let mut audio: Vec<_> = (0..(TARGETS + 2) * STEP + LATENCY)
            .map(|i| 0.007 * rng.noise() + 0.002 * (TAU * 60.0 * i as f32 / SR as f32).sin())
            .collect();
        for &(start, kind) in &events {
            let gain = 0.25 + 0.13 * rng.noise();
            let mut previous = 0.0;
            for (j, sample) in audio[start..start + SR / 12].iter_mut().enumerate() {
                let t = j as f32 / SR as f32;
                let noise = rng.noise();
                let wave = match kind {
                    0 => (TAU * 62.0 * t).sin() * (-37.0 * t).exp(), // ringing kick/pad
                    1 => (0.7 * noise + 0.3 * (TAU * 170.0 * t).sin()) * (-54.0 * t).exp(),
                    _ => (noise - previous) * (-114.0 * t).exp(), // short bright hat
                };
                *sample += gain * wave;
                previous = noise;
            }
        }
        Train {
            audio,
            arrivals: events.into_iter().map(|e| e.0).collect(),
            jitter_ms,
        }
    }

    fn f1(tp: usize, predicted: usize, reference: usize) -> f64 {
        2.0 * tp as f64 / (predicted + reference) as f64
    }

    /// One-to-one onset evaluation (events in this fixture are > 60 ms apart).
    fn onset_errors(detected: &[usize], reference: &[usize]) -> Vec<f64> {
        let (mut d, mut r) = (0, 0);
        let mut errors = Vec::new();
        while d < detected.len() && r < reference.len() {
            let samples = detected[d] as i64 - reference[r] as i64;
            if samples.unsigned_abs() <= (SR / 100) as u64 {
                // independent 10 ms collar
                errors.push(samples.unsigned_abs() as f64 * 1000.0 / SR as f64);
                d += 1;
                r += 1;
            } else if samples < 0 {
                d += 1;
            } else {
                r += 1;
            }
        }
        errors
    }

    #[test]
    fn generated_noisy_jittered_train_onset_f1_and_timing_error() {
        benchmark_train(0x86bd_37a1, 0xf019_ba89); // initial regression train
        benchmark_train(0x243f_6a88, 0x85a3_08d3); // held-out timings, gains and noise
    }

    fn benchmark_train(jitter_seed: u32, noise_seed: u32) {
        let speed = 1.25;
        let cfg = settings(speed, 0.045, LATENCY as f64 / SR as f64);
        let groups = (0..TARGETS)
            .map(|i| {
                let keys = match i % 4 {
                    0 => vec![36, 42],
                    2 => vec![38, 42],
                    _ => vec![42],
                };
                group((i + 1) as i64 * 480, keys.into_iter().map(stroke).collect())
            })
            .collect();
        let (track, timeline) = kit(
            vec![groups],
            MasterBar {
                numerator: 26,
                denominator: 4,
                ..Default::default()
            },
        );
        let Train {
            audio,
            arrivals,
            jitter_ms,
        } = hit_train(jitter_seed, noise_seed);
        // Physical onset F1 is against *all* actual impulses, not just the ones
        // inside chart windows. Off-grid extras are real onsets here.
        let mut detector = Detector::new(SR as f64);
        let floor = floor_power(cfg);
        let detected: Vec<_> = audio
            .iter()
            .enumerate()
            .filter_map(|(i, &x)| detector.step(x, floor).then_some(i))
            .collect();
        let errors = onset_errors(&detected, &arrivals);
        let onset_f1 = f1(errors.len(), detected.len(), arrivals.len());
        assert_eq!((errors.len(), detected.len(), arrivals.len()), (46, 46, 46));
        assert!(onset_f1 >= 0.99);
        let onset_mae = errors.iter().sum::<f64>() / errors.len() as f64;
        let onset_max = errors.iter().copied().fold(0.0, f64::max);
        assert!(
            onset_mae < 2.0 && onset_max < 4.0,
            "onset errors: mean {onset_mae}, max {onset_max} ms"
        );

        // Identical chart, noisy PCM, sample rate, speed, latency and batches
        // through the legacy pitch session and the drum session. Also replay
        // the *same* performances as latency-free taps with empty sample feeds.
        let hits = expected_hits(&track, &timeline);
        let mut mic = PracticeSession::new_drums(hits.clone(), SR as f64, cfg);
        let mut keys = PracticeSession::new_drums(hits, SR as f64, cfg);
        mic.set_drum_speed(speed);
        keys.set_drum_speed(speed);
        let mut legacy = PracticeSession::new(expected_beats(&track, &timeline), SR as f64, cfg);
        let chunks = [257, 1151, 64, 990, 1600, 527];
        let (mut pos, mut tap) = (0, 0);
        for size in chunks.into_iter().cycle() {
            let end = audio.len().min(pos + size);
            let secs = end as f64 / SR as f64 * speed;
            mic.feed(&audio[pos..end], secs, true);
            legacy.feed(&audio[pos..end], secs, true);
            keys.feed(&[], secs, true);
            while tap < arrivals.len() && arrivals[tap] - LATENCY < end {
                keys.tap_drum((arrivals[tap] - LATENCY) as f64 / SR as f64 * speed);
                tap += 1;
            }
            if end == audio.len() {
                break;
            }
            pos = end;
        }
        assert_eq!(legacy.beat_count(), 0);
        assert_eq!(legacy.stats(), PracticeStats::default());
        let legacy_hits = legacy.stats().beats_hit as usize;
        let legacy_f1 = f1(legacy_hits, legacy_hits, TARGETS);
        assert_eq!(legacy_f1, 0.0);
        let tp = mic.stats().beats_hit as usize;
        let chart_f1 = f1(tp, detected.len(), TARGETS);
        assert_eq!((tp, detected.len() - tp, TARGETS - tp), (42, 4, 6));
        assert_eq!(
            mic.extra_drum_strokes(),
            4,
            "the player sees all four unmatched attacks"
        );
        assert_eq!(keys.extra_drum_strokes(), mic.extra_drum_strokes());
        eprintln!(
            "drum feedback: {} hits, {} misses, {} extra strokes (mic and key)",
            tp,
            TARGETS - tp,
            mic.extra_drum_strokes()
        );
        assert!((chart_f1 - 84.0 / 94.0).abs() < 1e-12);
        assert_eq!(mic.stats().beats_judged as usize, TARGETS);
        assert_eq!(mic.stats(), keys.stats());
        assert_eq!(mic.drum_results().count(), TARGETS);
        assert_eq!(mic.stats().notes_judged, 72);
        let mut timing_sum = 0.0;
        let mut timing_max = 0.0_f64;
        for ((mic, key), truth) in mic.drum_results().zip(keys.drum_results()).zip(jitter_ms) {
            assert_eq!(mic.lanes, key.lanes);
            assert_eq!(mic.delta_ms.is_some(), truth.is_some());
            assert_eq!(key.delta_ms.is_some(), truth.is_some());
            if let Some(reference) = truth {
                let error = (mic.delta_ms.unwrap() - reference).abs();
                timing_sum += error;
                timing_max = timing_max.max(error);
                assert!((key.delta_ms.unwrap() - reference).abs() < 1e-6);
            }
        }
        let timing_mae = timing_sum / tp as f64;
        assert!(
            timing_mae < 2.0 && timing_max < 4.0,
            "feedback errors: mean {timing_mae}, max {timing_max} ms"
        );
        eprintln!(
            "drums: {TARGETS} chart groups, 6 omitted, 4 extra; detector {}/{} onsets, F1 {onset_f1:.4}, onset MAE/max {onset_mae:.3}/{onset_max:.3} ms; chart TP/FP/FN 42/4/6, F1 {chart_f1:.4} (legacy {legacy_f1:.4}); signed-delta MAE/max {timing_mae:.3}/{timing_max:.3} ms",
            errors.len(),
            arrivals.len()
        );
    }
}
