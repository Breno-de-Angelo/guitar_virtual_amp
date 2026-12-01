//! Practice mode for the tab player: listens to the guitar and checks each
//! note of the selected track against what was actually played.
//!
//! ## How a note is judged
//!
//! The default dry analysis tap never includes the song or click. Short
//! overlapping spectra find rises in the expected pitch's harmonics (or a
//! broadband attack for a muted chug). A fretted note also has to match the
//! pitch after that attack, against neighboring semitones and, for single
//! notes, confusable fourths/fifths. An already ringing string isn't a pick.
//! Chords keep the existing three-out-of-four rule; string and octave errors
//! that share a spectrum cannot always be distinguished.
//!
//! Expected attacks are dated on the continuous input sample clock, with the
//! interface and user latency added once. Loop wraps are queued *after* the
//! pass's notes, so delayed audio can finish their judgements in order. All
//! of this runs on the UI thread, never in the real-time callback.

use std::collections::{HashMap, VecDeque};

use crate::shared::practice_timing::{NoteAttempt, TimingSummary, TimingTake};
use super::practice_technique::{Grade, History, TechniquePractice};
use crate::shared::tab::model::ScoreTrack;
use crate::shared::tab::timeline::Timeline;

mod onsets;
mod pass_compare;
mod transport;
#[path = "practice_bass.rs"]
pub mod bass;
#[path = "practice_drums.rs"]
pub mod drums;
#[cfg(test)]
mod boundaries;
#[cfg(test)]
mod holdout;
use onsets::Onsets;
use transport::{Clock, DueBeat};
pub(crate) use transport::LoopClock;

/// Analysis window: 64 ms at 48 kHz. Long enough to separate semitones on
/// the low strings through their upper harmonics, short enough for 16ths.
const WINDOW: usize = 3072;
/// Highest harmonic considered, and the frequency ceiling for harmonics.
const MAX_HARMONICS: usize = 10;
const MAX_HARMONIC_HZ: f64 = 4000.0;
/// Outside the MIDI range: a deliberately pitchless attack, never passed
/// to a pitch filter. Keeps the public `(NoteKey, u8)` expectation format.
const RHYTHM_ONLY: u8 = u8::MAX;
/// Guitar audio kept for analysis.
const HISTORY_SECS: f64 = 4.0;
/// Below this RMS (full scale = 1.0) the window counts as silence.
const SILENCE_RMS: f64 = 0.003;
/// A position change larger than this between two frames is a seek.
const SEEK_JUMP_SECS: f64 = 0.5;
/// Beats this close together (different voices) are judged as one.
const MERGE_SECS: f64 = 0.002;
/// Pitches (in semitones from the expected one) that share harmonics with
/// it and that the expected pitch must out-score: one fret off, and a
/// fourth/fifth away (e.g. a note a fourth up has its 3rd harmonic on the
/// expected note's 4th). Octaves are left out on purpose (accepted).
const CONFUSABLE_INTERVALS: [i16; 6] = [-7, -5, -1, 1, 5, 7];

/// Identifies one note on the tab: bar, voice, beat index in the voice and
/// note index in the beat (the indices used by `TrackBar::voices`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NoteKey {
    pub bar: usize,
    pub voice: u8,
    pub beat: u16,
    pub note: u8,
}

/// Notes that should sound together at `secs` (score time).
#[derive(Clone, Debug, PartialEq)]
pub struct ExpectedBeat {
    pub secs: f64,
    /// `(where it is on the tab, sounding MIDI pitch)`; `u8::MAX` means
    /// rhythm only (a dead, ghost or palm-muted attack).
    pub notes: Vec<(NoteKey, u8)>,
}

/// Lists the attacks of `track` in playing order (repeats expanded). No
/// re-pick is expected for a tie. Pure muted/dead/ghost beats are rhythmic;
/// a muted string in an otherwise pitched chord isn't a separately audible
/// thud. Percussion and harmonics are outside the pitch check.
pub fn expected_beats(track: &ScoreTrack, timeline: &Timeline) -> Vec<ExpectedBeat> {
    if track.percussion {
        return Vec::new();
    }
    let mut beats: Vec<ExpectedBeat> = Vec::new();
    for occ in &timeline.occurrences {
        let Some(bar) = track.bars.get(occ.bar) else {
            continue;
        };
        for (voice_index, voice) in bar.voices.iter().enumerate() {
            for (beat_index, beat) in voice.iter().enumerate() {
                let mut notes: Vec<(NoteKey, u8)> = beat
                    .notes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| !n.tie && n.harmonic.is_none())
                    .filter_map(|(note_index, n)| {
                        let key = NoteKey {
                            bar: occ.bar,
                            voice: voice_index as u8,
                            beat: beat_index as u16,
                            note: note_index as u8,
                        };
                        if beat.palm_mute || n.palm_mute || n.dead || n.ghost {
                            return Some((key, RHYTHM_ONLY));
                        }
                        let string = (n.string as usize).clamp(1, track.string_count());
                        let open = i32::from(*track.tuning.get(string - 1)?);
                        let pitch = open + track.capo + n.semitones();
                        (0..=127).contains(&pitch).then_some((key, pitch as u8))
                    })
                    .collect();
                if notes.iter().any(|&(_, p)| p != RHYTHM_ONLY) {
                    notes.retain(|&(_, p)| p != RHYTHM_ONLY);
                }
                if !notes.is_empty() {
                    beats.push(ExpectedBeat {
                        secs: occ.tick_to_secs(beat.start),
                        notes,
                    });
                }
            }
        }
    }
    beats.sort_by(|a, b| a.secs.total_cmp(&b.secs));
    let mut merged: Vec<ExpectedBeat> = Vec::with_capacity(beats.len());
    for beat in beats {
        match merged.last_mut() {
            Some(last) if beat.secs - last.secs < MERGE_SECS => last.notes.extend(beat.notes),
            _ => merged.push(beat),
        }
    }
    merged
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PracticeSettings {
    /// Audio round-trip latency: how much later the guitar reaches the app
    /// than the moment the song was heard, in real (not score) seconds.
    pub latency_secs: f64,
    /// How early or late a note may be picked and still count.
    pub tolerance_secs: f64,
    /// 0 = lenient, 1 = strict.
    pub strictness: f64,
}

impl Default for PracticeSettings {
    fn default() -> Self {
        Self {
            latency_secs: 0.0,
            tolerance_secs: 0.12,
            strictness: 0.5,
        }
    }
}

impl PracticeSettings {
    /// Share of the window's power a single note's harmonics must explain.
    fn min_fraction(&self, notes_in_beat: usize) -> f64 {
        let base = 0.05 + 0.30 * self.strictness.clamp(0.0, 1.0);
        base / notes_in_beat.max(1) as f64
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PracticeStats {
    pub notes_judged: u32,
    pub notes_hit: u32,
    pub beats_judged: u32,
    pub beats_hit: u32,
    /// Consecutive correct beats.
    pub streak: u32,
    pub best_streak: u32,
}

impl PracticeStats {
    pub fn note_accuracy(&self) -> Option<f64> {
        (self.notes_judged > 0).then(|| self.notes_hit as f64 / self.notes_judged as f64)
    }
}

fn midi_to_hz(pitch: u8) -> f64 {
    440.0 * 2f64.powf((pitch as f64 - 69.0) / 12.0)
}

/// `|X(f)|²` of `samples` at frequency `freq` (Goertzel).
fn goertzel_power(samples: &[f64], freq: f64, sample_rate: f64) -> f64 {
    let omega = std::f64::consts::TAU * freq / sample_rate;
    let coeff = 2.0 * omega.cos();
    let (mut s1, mut s2) = (0.0, 0.0);
    for &x in samples {
        let s = x + coeff * s1 - s2;
        s2 = s1;
        s1 = s;
    }
    (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0)
}

/// One Hann-windowed analysis frame.
struct Frame {
    windowed: Vec<f64>,
    window_sum: f64,
    /// Window-weighted mean power of the raw samples.
    power: f64,
    rms: f64,
}

impl Frame {
    fn new(samples: impl Iterator<Item = f32>, hann: &[f64]) -> Self {
        let mut windowed = Vec::with_capacity(hann.len());
        let mut weighted_power = 0.0;
        let mut plain_power = 0.0;
        for (x, &w) in samples.zip(hann) {
            let x = x as f64;
            windowed.push(x * w);
            weighted_power += w * x * x;
            plain_power += x * x;
        }
        let window_sum: f64 = hann.iter().sum();
        let n = windowed.len().max(1) as f64;
        Frame {
            windowed,
            window_sum,
            power: weighted_power / window_sum.max(f64::EPSILON),
            rms: (plain_power / n).sqrt(),
        }
    }

    /// Share of the frame's power explained by the harmonics of `pitch`.
    /// For a sinusoid of amplitude `a`, the Hann-windowed Goertzel magnitude
    /// is `a * sum(w) / 2`, so each harmonic contributes `a² / 2`.
    fn pitch_fraction(&self, pitch: u8, sample_rate: f64) -> f64 {
        if self.power <= 0.0 {
            return 0.0;
        }
        self.harmonics(pitch, sample_rate).iter().sum::<f64>() / self.power
    }

    fn harmonics(&self, pitch: u8, sample_rate: f64) -> [f64; MAX_HARMONICS] {
        let f0 = midi_to_hz(pitch);
        let ceiling = MAX_HARMONIC_HZ.min(sample_rate * 0.45);
        let mut powers = [0.0; MAX_HARMONICS];
        for (i, power) in powers.iter_mut().enumerate() {
            let f = f0 * (i + 1) as f64;
            if f > ceiling { break; }
            *power = 2.0 * goertzel_power(&self.windowed, f, sample_rate) / self.window_sum.powi(2);
        }
        powers
    }
}

/// Which of `pitches` the frame contains, with their power shares.
fn match_pitches(
    frame: &Frame,
    pitches: &[u8],
    settings: &PracticeSettings,
    sample_rate: f64,
) -> Vec<(bool, f64)> {
    if frame.rms < SILENCE_RMS {
        return vec![(false, 0.0); pitches.len()];
    }
    let mut cache: HashMap<u8, f64> = HashMap::new();
    let mut fraction = |p: u8| {
        *cache
            .entry(p)
            .or_insert_with(|| frame.pitch_fraction(p, sample_rate))
    };
    let min_fraction = settings.min_fraction(pitches.len());
    pitches
        .iter()
        .map(|&p| {
            let own = fraction(p);
            // In a chord, the chord's root (often not played, like the
            // implied root of a fourths voicing) explains the notes' shared
            // harmonics better than any single note does, so only "one fret
            // off" is checked there.
            let intervals: &[i16] = if pitches.len() == 1 {
                &CONFUSABLE_INTERVALS
            } else {
                &[-1, 1]
            };
            let beats_neighbors = intervals
                .iter()
                .filter_map(|&interval| {
                    u8::try_from(p as i16 + interval).ok().filter(|n| *n <= 127)
                })
                .filter(|n| !pitches.contains(n))
                .all(|n| own >= fraction(n));
            (own >= min_fraction && beats_neighbors, own)
        })
        .collect()
}

fn beat_is_correct(hits: usize, notes: usize) -> bool {
    if notes <= 2 {
        hits == notes
    } else {
        hits * 4 >= notes * 3
    }
}

/// A scored miss whose *late* diagnostic window isn't fully audible yet.
/// Only one beat is pending: later score events cannot overtake this one.
struct PendingAdvice {
    due: DueBeat,
    previous: Option<(f64, f64)>,
    /// `(note index in the beat, ordinal in the run's history)` for misses.
    misses: Vec<(usize, u64)>,
}

/// Live practice state for one track of one tab.
pub struct PracticeSession {
    sample_rate: f64,
    hann: Vec<f64>,
    beats: Vec<ExpectedBeat>,
    clock: Clock,
    /// Set by the tab player, which knows the real wrap range and counter.
    /// Other callers can still feed just a score clock via the original API.
    transport: Option<(f64, Option<LoopClock>)>,
    /// Mono analysis samples on a continuous wall-time clock, even in a loop.
    samples: VecDeque<f32>,
    first_index: u64,
    onsets: Onsets,
    /// Last consumed attack, per pitch (and separately for rhythm-only).
    used: [Option<u64>; 256],
    /// Last judged beat of any pitch. Timing advice must not borrow an
    /// attack from a neighboring beat, even if it has shared harmonics.
    previous_beat_center: Option<(f64, f64)>,
    last_expected: [Option<f64>; 256],
    marks: HashMap<NoteKey, bool>,
    advice: Option<PendingAdvice>,
    offsets: HashMap<NoteKey, i16>,
    stats: PracticeStats,
    comparison: pass_compare::PassCompare,
    pass_timing: TimingSummary,
    last_pass: Option<TimingSummary>,
    run: TimingTake,
    /// Expressive techniques (bends, slides, vibrato...) graded on single notes.
    pub(crate) techniques: TechniquePractice,
    /// Use pitch-dependent bass windows and reject played octave substitutes.
    pub bass: bool,
    /// Attack-only judging for a drum track, with its own clock and cursor.
    drums: Option<Box<drums::DrumState>>,
    /// The drum judge's next unscheduled hit.
    drum_next: usize,
    pub settings: PracticeSettings,
}
impl PracticeSession {
    pub fn new(beats: Vec<ExpectedBeat>, sample_rate: f64, settings: PracticeSettings) -> Self {
        let hann = (0..WINDOW)
            .map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / (WINDOW - 1) as f64).cos())
            .collect();
        Self {
            sample_rate: sample_rate.max(1.0),
            hann,
            beats,
            clock: Clock::default(),
            transport: None,
            samples: VecDeque::new(),
            first_index: 0,
            onsets: Onsets::new(sample_rate.max(1.0)),
            used: [None; 256],
            previous_beat_center: None,
            last_expected: [None; 256],
            marks: HashMap::new(),
            offsets: HashMap::new(),
            advice: None,
            stats: PracticeStats::default(),
            comparison: Default::default(),
            pass_timing: TimingSummary::default(),
            last_pass: None,
            run: TimingTake::default(),
            techniques: TechniquePractice::default(),
            bass: false,
            drums: None,
            drum_next: 0,
            settings,
        }
    }

    /// Sample clock used by the scorer (rebuild it if the output rate changes).
    pub fn sample_rate(&self) -> f64 { self.sample_rate }

    pub fn beat_count(&self) -> usize {
        self.beats.len()
    }

    /// Latest result for each judged note (`true` = played correctly).
    pub fn marks(&self) -> &HashMap<NoteKey, bool> {
        &self.marks
    }

    /// Signed wall-clock milliseconds for an attributable attack, including
    /// one just outside tolerance. `marks()[key]` separately says if it scored.
    pub fn timing_marks(&self) -> &HashMap<NoteKey, i16> { &self.offsets }

    pub fn current_timing(&self) -> &TimingSummary { &self.pass_timing }

    pub fn last_pass_timing(&self) -> Option<&TimingSummary> { self.last_pass.as_ref() }

    pub fn take_run_timing(&mut self) -> TimingTake {
        // The saved take is now immutable; don't apply an outstanding
        // observation to an ordinal in the next run.
        self.advice = None;
        std::mem::take(&mut self.run)
    }

    pub fn stats(&self) -> PracticeStats {
        self.stats
    }

    /// `bar -> (targets hit, targets judged)` from the latest marks. Drum
    /// chords are one target, though every score note has its own mark.
    pub fn bar_results(&self) -> std::collections::BTreeMap<usize, (u32, u32)> {
        let mut results = std::collections::BTreeMap::new();
        for (key, &hit) in &self.marks {
            if self.drums.as_ref().is_some_and(|d| !d.group_keys.contains(key)) { continue; }
            let entry = results.entry(key.bar).or_insert((0, 0));
            entry.0 += u32::from(hit);
            entry.1 += 1;
        }
        results
    }

    /// Forgets the marks of the bars in `bars` (before another loop pass),
    /// keeping the statistics.
    pub fn clear_marks_in(&mut self, bars: std::ops::RangeInclusive<usize>) {
        self.techniques.marked.retain(|key| !bars.contains(&key.bar));
        self.marks.retain(|key, _| !bars.contains(&key.bar));
        self.offsets.retain(|key, _| !bars.contains(&key.bar));
    }

    /// Clears results and statistics (keeps settings).
    pub fn reset(&mut self) {
        self.techniques.reset();
        if let Some(d) = &mut self.drums { d.reset(); }
        self.marks.clear();
        self.stats = PracticeStats::default();
        self.offsets.clear();
        self.pass_timing = TimingSummary::default();
        self.last_pass = None;
        self.comparison = Default::default();
        self.run = TimingTake::default();
        self.clear_history();
    }

    fn clear_history(&mut self) {
        // Keep the completed comparison visible on pause; no observations
        // from the interrupted pass may be paired with a resumed take.
        self.comparison.forget_observations();
        self.samples.clear();
        self.first_index = 0;
        self.onsets.reset();
        self.clock = Clock::default();
        self.used.fill(None);
        self.last_expected.fill(None);
        self.previous_beat_center = None;
        self.advice = None;
    }

    fn frame_at(&self, offset: usize) -> Frame {
        Frame::new(
            self.samples.range(offset..offset + WINDOW).copied(),
            &self.hann,
        )
    }

    /// A broadband transient over a sustained chord isn't a re-pick of
    /// every ringing string. Check for fresh energy in this pitch's own
    /// partials across the attack, discounting shared harmonics when the
    /// chord has other strings to explain them.
    fn pitched_attack(&self, at: u64, pitches: &[u8]) -> Vec<bool> {
        let offset = (at - self.first_index) as usize;
        let after = self.frame_at(offset);
        let pad = WINDOW.saturating_sub(offset);
        let samples = self.samples.range(offset.saturating_sub(WINDOW)..offset).copied();
        let before = Frame::new(std::iter::repeat_n(0.0, pad).chain(samples), &self.hann);
        match_pitches(&after, pitches, &self.settings, self.sample_rate)
            .into_iter().zip(pitches).map(|((matched, _), &p)| {
                if !matched || before.rms < SILENCE_RMS { return matched; }
                let old = before.harmonics(p, self.sample_rate);
                let new = after.harmonics(p, self.sample_rate);
                let mut isolated = (0.0, 0.0);
                let mut all = (0.0, 0.0);
                for (h, (a, b)) in old.into_iter().zip(new).enumerate() {
                    let hz = midi_to_hz(p) * (h + 1) as f64;
                    let rise = (b.sqrt() - 1.1 * a.sqrt()).max(0.0).powi(2);
                    all.0 += rise;
                    all.1 += b;
                    let shared = pitches.iter().filter(|&&q| q != p).any(|&q| {
                        let other = midi_to_hz(q);
                        (hz - (hz / other).round().max(1.0) * other).abs() < self.sample_rate / WINDOW as f64
                    });
                    if !shared { isolated.0 += rise; isolated.1 += b; }
                }
                let (rise, sounding) = if isolated.1 > 0.01 * all.1 { isolated } else { all };
                rise > 0.006 * sounding
            }).collect()
    }

    fn available_attack(&self, at: u64, p: u8, pitches: &[u8], cache: &mut HashMap<u64, Vec<bool>>) -> bool {
        let rhythm = p == RHYTHM_ONLY;
        let used = if rhythm {
            self.used.iter().flatten().max().copied()
        } else {
            self.used[p as usize].max(self.used[RHYTHM_ONLY as usize])
        };
        if used.is_some_and(|old| at as f64 <= old as f64 + self.sample_rate * 0.025) { return false; }
        if rhythm { return true; }
        let matches = cache.entry(at).or_insert_with(|| self.pitched_attack(at, pitches));
        pitches.iter().zip(matches).any(|(&q, found)| q == p && *found)
    }

    fn offset_ms(&self, at: u64, center: f64) -> i16 {
        ((at as f64 - center) * 1000.0 / self.sample_rate).round() as i16
    }

    /// Reserve both neighbors' scoring windows before attributing an extra
    /// early/late attack. No matches here can change a note's earned score.
    fn finish_advice(&mut self, end: f64) -> bool {
        let Some(work) = self.advice.as_ref() else { return true };
        let due = work.due;
        let reach = due.observation_radius(self.sample_rate);
        let mut lo = (due.center - reach).max(self.first_index as f64);
        let mut hi = due.center + reach;
        if let Some((c, tol)) = work.previous { lo = lo.max((c + due.center) * 0.5).max(c + tol); }
        if let Some((c, tol)) = self.clock.next_window(&self.beats) { hi = hi.min((c + due.center) * 0.5).min(c - tol); }
        // Dense notes often have no safe outer band. Don't wait in that case.
        if hi >= lo && hi > due.center + due.tolerance && hi + WINDOW as f64 > end { return false; }
        let Some(work) = self.advice.take() else { return true };
        if hi < lo { return true; }
        let beat = &self.beats[due.index];
        let pitched: Vec<_> = beat.notes.iter().map(|n| n.1).filter(|&p| p < 128).collect();
        let mut verified = HashMap::new();
        let goal = (due.tolerance * 1000.0 / self.sample_rate).round() as u16;
        // Delay consuming picks until all the strings of this chord have
        // been considered, just as for credited hits.
        let mut observations = Vec::new();
        for (i, ordinal) in work.misses {
            let (key, p) = beat.notes[i];
            let mut outer = self.onsets.candidates(p, lo, hi.min(due.center - due.tolerance));
            outer.extend(self.onsets.candidates(p, lo.max(due.center + due.tolerance), hi));
            outer.sort_by(|a, b| (*a as f64 - due.center).abs().total_cmp(&(*b as f64 - due.center).abs()));
            if let Some(at) = outer.into_iter().find(|&at| (at as f64 - due.center).abs() > due.tolerance
                    && self.available_attack(at, p, &pitched, &mut verified)) {
                observations.push((i, key, p, at, ordinal));
            }
        }
        for (i, key, p, at, ordinal) in observations {
            let ms = self.offset_ms(at, due.center);
            self.comparison.observe(due.index, i, ms);
            self.used[p as usize] = Some(at);
            self.offsets.insert(key, ms);
            self.pass_timing.explain_miss(ms);
            self.run.explain_miss(ordinal, ms, goal);
        }
        true
    }

    /// Marks and statistics for an attack-only (drum) result.
    fn record(&mut self, beat: &ExpectedBeat, results: &[bool]) {
        let hits = results.iter().filter(|h| **h).count();
        for ((key, _), &hit) in beat.notes.iter().zip(results) {
            self.marks.insert(*key, hit);
        }
        let stats = &mut self.stats;
        stats.notes_judged += results.len() as u32;
        stats.notes_hit += hits as u32;
        stats.beats_judged += 1;
        if beat_is_correct(hits, results.len()) {
            stats.beats_hit += 1;
            stats.streak += 1;
            stats.best_streak = stats.best_streak.max(stats.streak);
        } else {
            stats.streak = 0;
        }
    }

    /// The input sample index by which `due` can be judged: a technique note waits
    /// for its whole contour (release, arrival), an ordinary one for one window.
    fn ready_at(&self, due: DueBeat) -> f64 {
        let beat = &self.beats[due.index];
        let ordinary = due.center + due.tolerance + WINDOW as f64;
        if self.bass && let Some(ready) = bass::ready_at(self, due) {
            return ready;
        }
        if self.techniques.at(beat).is_none() {
            return ordinary;
        }
        let tolerance = self.settings.tolerance_secs;
        let score_due = self.techniques.due(beat, tolerance, WINDOW as f64 / self.sample_rate);
        due.index_of(beat.secs, score_due, self.clock.current_slope().unwrap_or(due.slope)).max(ordinary)
    }

    /// Expressive grade of a single technique note on the input clock, if it has one.
    fn technique_grade(&self, due: DueBeat) -> Option<(bool, Grade)> {
        let beat = &self.beats[due.index];
        let goal = self.techniques.at(beat)?;
        // A loop ending before the slide/bend arrives never plays the target.
        if due.loop_end.or_else(|| self.clock.pending_wrap_end()).is_some_and(|end| goal.cut_by(end)) {
            return Some((true, Grade::pitches(vec![false])));
        }
        let end = self.first_index + self.samples.len() as u64;
        let history = History { samples: &self.samples, first: self.first_index, min: self.first_index, end, rate: self.sample_rate };
        let slope = self.clock.current_slope().unwrap_or(due.slope);
        let grade = goal.judge(history, self.settings.tolerance_secs, |t| Some(due.index_of(beat.secs, t, slope)))?;
        Some((false, grade))
    }

    /// Score on the original deadline. If nothing matched in tolerance, keep
    /// the miss (and its run ordinal) for a short, advice-only second look.
    fn judge(&mut self, due: DueBeat) {
        // The technique judge decides right/wrong for a technique note (a hammer-on or
        // slide has no new pick to find); onsets still time it when there is an attack.
        let technique = self.technique_grade(due);
        if technique.as_ref().is_some_and(|(cut, _)| *cut) {
            return; // not played in this pass: neither a hit nor a miss
        }
        let technique = technique.map(|(_, grade)| grade);
        let beat = &self.beats[due.index];
        let pitched: Vec<_> = beat.notes.iter().map(|n| n.1).filter(|&p| p < 128).collect();
        let mut verified = HashMap::new();
        let mut picks = Vec::with_capacity(beat.notes.len());
        for &(_, p) in &beat.notes {
            let rhythm = p == RHYTHM_ONLY;
            if !rhythm && p >= 128 { picks.push(None); continue; }
            let last = if rhythm { self.last_expected.iter().flatten().copied().reduce(f64::max) }
                       else { [self.last_expected[p as usize], self.last_expected[RHYTHM_ONLY as usize]].into_iter().flatten().reduce(f64::max) };
            let mut lo = (due.center - due.tolerance).max(self.first_index as f64);
            if let Some(last) = last { lo = lo.max((last + due.center) * 0.5); }
            let mut hi = due.center + due.tolerance;
            if let Some(next) = self.clock.next_competitor(&self.beats, p, due.center + 2.0 * due.tolerance) {
                hi = hi.min((next + due.center) * 0.5);
            }
            let hit = self.onsets.candidates(p, lo, hi).into_iter()
                .find(|&at| self.available_attack(at, p, &pitched, &mut verified));
            picks.push(hit);
        }
        let mut misses = Vec::new();
        let bass = if self.bass && technique.is_none() { bass::judge(self, due) } else { None };
        let credited: Vec<bool> = match (&technique, self.techniques.legato_target(beat), bass) {
            (Some(grade), _, _) => grade.notes.clone(),
            (None, Some(link), _) => vec![link; beat.notes.len()],
            (None, None, Some(register)) => register,
            (None, None, None) => picks.iter().map(Option::is_some).collect(),
        };
        let hits = credited.iter().filter(|&&h| h).count();
        for (i, (&(key, p), picked)) in beat.notes.iter().zip(picks).enumerate() {
            self.last_expected[p as usize] = Some(due.center);
            let offset_ms = picked.map(|at| self.offset_ms(at, due.center));
            self.marks.insert(key, credited.get(i).copied().unwrap_or(false));
            if let Some((at, ms)) = picked.zip(offset_ms) {
                self.comparison.observe(due.index, i, ms);
                self.used[p as usize] = Some(at);
                self.offsets.insert(key, ms);
            } else {
                self.offsets.remove(&key);
                if p < 128 || p == RHYTHM_ONLY { misses.push((i, self.run.summary.judged)); }
            }
            let attempt = NoteAttempt { bar: key.bar, voice: key.voice, beat: key.beat, note: key.note,
                offset_ms, rhythm_only: p == RHYTHM_ONLY, ..Default::default() };
            self.pass_timing.record(&attempt);
            self.run.record(attempt);
        }
        if let Some(grade) = &technique {
            let beat = self.beats[due.index].clone();
            self.techniques.record(&beat, grade);
        } else if !self.techniques.marked.is_empty() {
            for (key, _) in &self.beats[due.index].notes {
                self.techniques.marked.remove(key);
            }
        }
        self.advice = (!misses.is_empty()).then_some(PendingAdvice { due, previous: self.previous_beat_center, misses });
        self.previous_beat_center = Some((due.center, due.tolerance));
        let notes = beat.notes.len();
        let stats = &mut self.stats;
        stats.notes_judged += notes as u32;
        stats.notes_hit += hits as u32;
        stats.beats_judged += 1;
        if beat_is_correct(hits, notes) {
            stats.beats_hit += 1;
            stats.streak += 1;
            stats.best_streak = stats.best_streak.max(stats.streak);
        } else {
            stats.streak = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::tab::model::{MasterBar, Score, TabBeat, TabNote, TrackBar};

    pub(super) const SR: f64 = 48_000.0;
    const STANDARD: [u8; 6] = [64, 59, 55, 50, 45, 40];

    /// A plucked-string-like tone: decaying harmonics with 1/h amplitudes.
    pub(super) fn tone(pitches: &[u8], secs: f64) -> Vec<f32> {
        let n = (secs * SR) as usize;
        (0..n)
            .map(|i| {
                let t = i as f64 / SR;
                let env = (-t * 2.0).exp();
                let mut sum = 0.0;
                for &p in pitches {
                    let f = midi_to_hz(p);
                    for h in 1..=6 {
                        sum += (std::f64::consts::TAU * f * h as f64 * t).sin() / h as f64;
                    }
                }
                (0.3 * env * sum / pitches.len() as f64) as f32
            })
            .collect()
    }

    fn frame_of(samples: &[f32]) -> Frame {
        let session = PracticeSession::new(Vec::new(), SR, PracticeSettings::default());
        Frame::new(samples[..WINDOW].iter().copied(), &session.hann)
    }

    fn matched(samples: &[f32], pitches: &[u8]) -> Vec<bool> {
        let frame = frame_of(samples);
        match_pitches(&frame, pitches, &PracticeSettings::default(), SR)
            .into_iter()
            .map(|m| m.0)
            .collect()
    }

    #[test]
    fn goertzel_measures_a_sine_amplitude() {
        let samples: Vec<f32> = (0..WINDOW)
            .map(|i| (0.5 * (std::f64::consts::TAU * 440.0 * i as f64 / SR).sin()) as f32)
            .collect();
        let frame = frame_of(&samples);
        // A pure 440 Hz sine is all A4: its fundamental explains ~all power.
        let fraction = frame.pitch_fraction(69, SR);
        assert!((0.9..1.1).contains(&fraction), "fraction {fraction}");
    }

    #[test]
    fn right_note_is_found_on_the_low_string() {
        // E2, the lowest standard-tuning note, is the hardest to resolve.
        assert_eq!(matched(&tone(&[40], 0.2), &[40]), vec![true]);
        assert_eq!(matched(&tone(&[45], 0.2), &[45]), vec![true]);
    }

    #[test]
    fn one_fret_off_is_rejected() {
        assert_eq!(matched(&tone(&[41], 0.2), &[40]), vec![false]);
        assert_eq!(matched(&tone(&[56], 0.2), &[57]), vec![false]);
    }

    #[test]
    fn unrelated_note_and_silence_are_rejected() {
        assert_eq!(matched(&tone(&[50], 0.2), &[45]), vec![false]);
        assert_eq!(matched(&vec![0.0; WINDOW], &[45]), vec![false]);
    }

    #[test]
    fn chord_notes_are_found_and_a_missing_one_is_flagged() {
        // E power chord: E2 B2 E3.
        assert_eq!(
            matched(&tone(&[40, 47, 52], 0.2), &[40, 47, 52]),
            vec![true, true, true]
        );
        // Stacked fourths (F3 Bb3 Eb4): their implied root Eb3 explains the
        // shared harmonics better than any played note, and mustn't matter.
        assert_eq!(
            matched(&tone(&[53, 58, 63], 0.2), &[53, 58, 63]),
            vec![true, true, true]
        );
        // A major (A2 E3 A3 C#4 E4) played without the C#.
        let played = tone(&[45, 52, 57, 64], 0.2);
        let result = matched(&played, &[45, 52, 57, 61, 64]);
        assert!(!result[3], "C#4 was not played: {result:?}");
    }

    #[test]
    fn bar_results_count_marks_per_bar_and_can_be_cleared() {
        let mut session = PracticeSession::new(Vec::new(), SR, PracticeSettings::default());
        let key = |bar, note| NoteKey { bar, voice: 0, beat: 0, note };
        session.marks.insert(key(0, 0), true);
        session.marks.insert(key(0, 1), false);
        session.marks.insert(key(3, 0), true);
        let results = session.bar_results();
        assert_eq!(results.get(&0), Some(&(1, 2)));
        assert_eq!(results.get(&3), Some(&(1, 1)));
        session.clear_marks_in(0..=2);
        assert_eq!(session.bar_results().len(), 1);
    }

    #[test]
    fn beat_rule_allows_one_missing_string_in_big_chords() {
        assert!(beat_is_correct(1, 1));
        assert!(!beat_is_correct(1, 2));
        assert!(beat_is_correct(3, 4));
        assert!(!beat_is_correct(2, 4));
        assert!(beat_is_correct(5, 6));
    }

    fn one_bar_score(beats: Vec<TabBeat>) -> (Score, ScoreTrack) {
        let track = ScoreTrack {
            tuning: STANDARD.to_vec(),
            bars: vec![TrackBar {
                voices: vec![beats],
            }],
            ..Default::default()
        };
        let score = Score {
            initial_tempo: 60.0,
            bars: vec![MasterBar {
                numerator: 4,
                denominator: 4,
                ..Default::default()
            }],
            tracks: vec![track.clone()],
            ..Default::default()
        };
        (score, track)
    }

    fn note(string: u8, fret: i16) -> TabNote {
        TabNote {
            string,
            fret,
            velocity: 100,
            ..Default::default()
        }
    }

    #[test]
    fn expected_beats_use_tuning_and_capo_and_skip_unpickable_notes() {
        let beats = vec![
            TabBeat {
                start: 0,
                duration: 960,
                value: 4,
                notes: vec![note(6, 0), note(5, 2)],
                ..Default::default()
            },
            TabBeat {
                start: 960,
                duration: 960,
                value: 4,
                notes: vec![TabNote {
                    tie: true,
                    ..note(6, 0)
                }],
                ..Default::default()
            },
            TabBeat {
                start: 1920,
                duration: 960,
                value: 4,
                notes: vec![
                    TabNote {
                        dead: true,
                        ..note(1, 0)
                    },
                    note(1, 3),
                ],
                ..Default::default()
            },
        ];
        let (score, mut track) = one_bar_score(beats);
        track.capo = 2;
        let timeline = Timeline::build(&score);
        let expected = expected_beats(&track, &timeline);
        assert_eq!(expected.len(), 2, "tied-only beat is skipped");
        assert_eq!(expected[0].secs, 0.0);
        assert_eq!(
            expected[0].notes.iter().map(|n| n.1).collect::<Vec<_>>(),
            vec![42, 49]
        );
        assert!((expected[1].secs - 2.0).abs() < 1e-9);
        assert_eq!(expected[1].notes.len(), 1);
        assert_eq!(
            expected[1].notes[0].0,
            NoteKey {
                bar: 0,
                voice: 0,
                beat: 2,
                note: 1
            }
        );
        assert_eq!(expected[1].notes[0].1, 64 + 2 + 3);

        let percussion = ScoreTrack {
            percussion: true,
            ..track
        };
        assert!(expected_beats(&percussion, &timeline).is_empty());
    }

    /// Feeds `audio` to the session in UI-frame-sized batches, with the score
    /// clock running at normal speed and starting at `start_secs`.
    pub(super) fn play(session: &mut PracticeSession, audio: &[f32], start_secs: f64) {
        let batch = 800; // one 60 fps frame at 48 kHz
        let mut fed = 0;
        for chunk in audio.chunks(batch) {
            fed += chunk.len();
            session.feed(chunk, start_secs + fed as f64 / SR, true);
        }
    }

    #[test]
    fn session_marks_right_and_wrong_notes_in_time() {
        // Quarter notes at 60 bpm: A2 at 0 s, C3 at 1 s.
        let beats = vec![
            TabBeat {
                start: 0,
                duration: 960,
                value: 4,
                notes: vec![note(5, 0)],
                ..Default::default()
            },
            TabBeat {
                start: 960,
                duration: 960,
                value: 4,
                notes: vec![note(5, 3)],
                ..Default::default()
            },
        ];
        let (score, track) = one_bar_score(beats);
        let timeline = Timeline::build(&score);
        let mut session = PracticeSession::new(
            expected_beats(&track, &timeline),
            SR,
            PracticeSettings::default(),
        );

        // Correct A2 (picked 30 ms late), then D3 instead of C3.
        let mut audio = vec![0.0f32; (0.03 * SR) as usize];
        audio.extend(tone(&[45], 0.97));
        audio.extend(tone(&[50], 1.0));
        play(&mut session, &audio, 0.0);

        let stats = session.stats();
        assert_eq!(stats.beats_judged, 2, "{stats:?}");
        assert_eq!(stats.notes_hit, 1);
        assert!(
            session.marks()[&NoteKey {
                bar: 0,
                voice: 0,
                beat: 0,
                note: 0
            }]
        );
        assert!(
            !session.marks()[&NoteKey {
                bar: 0,
                voice: 0,
                beat: 1,
                note: 0
            }]
        );
        assert_eq!(stats.streak, 0);
        assert_eq!(stats.best_streak, 1);
    }

    #[test]
    fn latency_compensation_shifts_the_analysis_window() {
        let beats = vec![TabBeat {
            start: 960,
            duration: 960,
            value: 4,
            notes: vec![note(5, 0)],
            ..Default::default()
        }];
        let (score, track) = one_bar_score(beats);
        let timeline = Timeline::build(&score);
        let settings = PracticeSettings {
            latency_secs: 0.3,
            tolerance_secs: 0.05,
            ..Default::default()
        };
        let mut session = PracticeSession::new(expected_beats(&track, &timeline), SR, settings);
        // The note reaches the app 300 ms after the beat (1.0 s).
        let mut audio = vec![0.0f32; (1.3 * SR) as usize];
        audio.extend(tone(&[45], 0.7));
        play(&mut session, &audio, 0.0);
        assert_eq!(session.stats().notes_hit, 1, "{:?}", session.stats());
    }

    #[test]
    fn a_loop_wrap_still_judges_the_end_of_the_pass() {
        let beats = (0..4)
            .map(|i| TabBeat { start: i * 960, duration: 960, value: 4, notes: vec![note(5, 0)], ..Default::default() })
            .collect();
        let (score, track) = one_bar_score(beats);
        let timeline = Timeline::build(&score);
        // High latency: the last beat (3 s) can only be judged after the
        // loop has already jumped back to 0.
        let settings = PracticeSettings { latency_secs: 1.2, ..Default::default() };
        let mut session = PracticeSession::new(expected_beats(&track, &timeline), SR, settings);
        // The note picked every second, reaching the app 1.2 s late.
        let mut audio = vec![0.0f32; (1.2 * SR) as usize];
        (0..5).for_each(|_| audio.extend(tone(&[45], 1.0)));
        let batch = 800;
        let mut fed = 0;
        let mut settled_after_wrap = false;
        for chunk in audio.chunks(batch) {
            fed += chunk.len();
            let secs = fed as f64 / SR;
            session.feed(chunk, secs % 4.0, true);
            if secs > 4.0 && secs < 4.1 {
                settled_after_wrap |= session.settling();
            }
        }
        assert!(settled_after_wrap, "the pass end was waited for");
        assert!(!session.settling());
        // Pass 1: all four beats; pass 2: the beat at 0 s.
        assert_eq!(session.stats().beats_judged, 5, "{:?}", session.stats());
        assert_eq!(session.stats().beats_hit, 5);
    }

    #[test]
    fn pausing_and_seeking_skip_beats_without_judging_them() {
        let beats = (0..4)
            .map(|i| TabBeat {
                start: i * 960,
                duration: 960,
                value: 4,
                notes: vec![note(5, 0)],
                ..Default::default()
            })
            .collect();
        let (score, track) = one_bar_score(beats);
        let timeline = Timeline::build(&score);
        let mut session = PracticeSession::new(
            expected_beats(&track, &timeline),
            SR,
            PracticeSettings::default(),
        );

        // Start playing at 2.5 s and pick at 3.0 s: beats at 0, 1 and 2 s
        // are never judged. A tone already ringing at 2.5 isn't this pick.
        let mut after_seek = vec![0.0; (SR * 0.5) as usize];
        after_seek.extend(tone(&[45], 1.0));
        play(&mut session, &after_seek, 2.5);
        assert_eq!(session.stats().beats_judged, 1);
        assert_eq!(session.stats().beats_hit, 1);

        // Paused, then a seek back to 0: history restarts there.
        session.feed(&[0.0; 800], 1.0, false);
        play(&mut session, &tone(&[45], 0.5), 0.0);
        assert_eq!(session.stats().beats_judged, 2);

        session.reset();
        assert_eq!(session.stats(), PracticeStats::default());
        assert!(session.marks().is_empty());
    }
}
