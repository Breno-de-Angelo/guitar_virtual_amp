//! Opt-in tab articulation coach. Only isolated, annotated notes take this
//! path: a changing pitch is not a failed fretted note, nor is simply picking
//! the right fret a successful bend. Everything here runs off the audio thread.

mod feedback;
#[cfg(test)]
mod measurement;
mod score;
#[cfg(test)]
mod tests;
pub(super) use feedback::Grade;
use feedback::Observation;
pub(crate) use feedback::RetryTarget;
pub(crate) use feedback::{BendMiss, BendStage, LastTechnique, VibratoCue, VibratoReading};

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::f64::consts::TAU;

use super::pitch::{freq_to_midi, midi_to_freq, voiced_pitch};
use super::practice::{ExpectedBeat, NoteKey, PracticeSession, PracticeSettings, expected_beats};
use crate::shared::i18n::tr;
use crate::shared::tab::model::{Bend, Harmonic, ScoreTrack, SlideIn};
use crate::shared::tab::timeline::Timeline;

const HOP: f64 = 0.010;
const BEND_CENTS: f64 = 25.0;
const FRET_CENTS: f64 = 45.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Link {
    Shift,
    LegatoSlide,
    Hammer,
    Pull,
}

enum Check {
    Bend(Bend),
    SlideIn(SlideIn),
    SlideOff(f64),
    Link(Link, f64),
    Vibrato,
    Harmonic(Harmonic),
    Dead,
    Ghost,
}

impl Check {
    fn label(&self) -> &'static str {
        match self {
            Self::Bend(b) if b.prebend() > 0 && b.released() => {
                tr("Pre-bend release", "Soltura de pré-bend")
            }
            Self::Bend(b) if b.prebend() > 0 => tr("Pre-bend", "Pré-bend"),
            Self::Bend(b) if b.released() => tr("Bend and release", "Bend com soltura"),
            Self::Bend(_) => tr("Bend", "Bend"),
            Self::Vibrato => tr("Vibrato", "Vibrato"),
            Self::SlideIn(_) => tr("Slide in", "Slide de entrada"),
            Self::SlideOff(_) => tr("Slide out", "Slide de saída"),
            Self::Link(Link::Shift, _) => tr("Shift slide", "Slide com palhetada"),
            Self::Link(Link::LegatoSlide, _) => tr("Legato slide", "Slide ligado"),
            Self::Link(Link::Hammer, _) => tr("Hammer-on", "Ligado ascendente"),
            Self::Link(Link::Pull, _) => tr("Pull-off", "Ligado descendente"),
            Self::Harmonic(Harmonic::Natural) => tr("Natural harmonic", "Harmônico natural"),
            Self::Harmonic(Harmonic::Pinch) => tr("Pinch harmonic", "Harmônico de palheta"),
            Self::Harmonic(Harmonic::Tapped) => tr("Tapped harmonic", "Harmônico por tapping"),
            Self::Harmonic(_) => tr("Artificial harmonic", "Harmônico artificial"),
            Self::Dead => tr("Dead note", "Nota abafada"),
            Self::Ghost => tr("Ghost note", "Nota fantasma"),
        }
    }
}

pub(super) struct Goal {
    checks: Vec<Check>,
    /// Expected *sounding* pitch, including capo/partial, before expression.
    pitch: u8,
    /// Open string for a natural harmonic, fretted string for an artificial one.
    fundamental: Option<i32>,
    on: f64,
    off: f64,
    /// End of the evidence in score seconds (includes the arrival of a link).
    until: f64,
    reference: Option<(f64, f64)>,
}

#[derive(Default)]
pub(crate) struct TechniquePractice {
    enabled: bool,
    // A repeated bar can lead to a different ending or use a new tempo. Key
    // by occurrence time, not just the NoteKey that the painter uses.
    goals: HashMap<u64, Goal>,
    /// Real seconds needed by the longest gesture at the slowest trainer speed.
    pub(super) history_secs: f64,
    right: u32,
    judged: u32,
    last: Option<(u64, Observation)>,
    /// Unresolved misses, ordered by when they were judged (not song time).
    /// Separate occurrences of the same written note can have different links.
    misses: BTreeMap<u32, (u64, NoteKey, usize)>,
    missed_at: HashMap<u64, u32>,
    /// Only the latest checked occurrence of a written fret gets a badge.
    pub(crate) marked: HashSet<NoteKey>,
    /// Destination onset -> origin onset of a link played without a new pick
    /// (legato slide, hammer-on, pull-off): the destination has no attack to find.
    legato_into: HashMap<u64, u64>,
    /// Latest grade of each linked origin, by onset.
    link_results: HashMap<u64, bool>,
}

impl PracticeSession {
    pub fn for_track(
        track: &ScoreTrack,
        timeline: &Timeline,
        rate: f64,
        settings: PracticeSettings,
        check_techniques: bool,
    ) -> Self {
        let mut beats = expected_beats(track, timeline);
        let plan = if check_techniques {
            TechniquePractice::prepare(track, timeline, &mut beats)
        } else {
            TechniquePractice::default()
        };
        let mut session = Self::new(beats, rate, settings);
        session.techniques = plan;
        session
    }
}

impl TechniquePractice {
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }
    pub(crate) fn counts(&self) -> (u32, u32) {
        (self.right, self.judged)
    }
    pub(crate) fn last(&self) -> Option<LastTechnique> {
        let (on, reading) = self.last?;
        let check = self.goals.get(&on)?.checks.get(reading.focus)?;
        Some(LastTechnique {
            name: check.label(),
            hint: check.hint(),
            hit: reading.hit,
            bend: reading.bend,
            bend_miss: reading.bend_miss,
            vibrato: reading.vibrato,
        })
    }
    pub(super) fn at(&self, beat: &ExpectedBeat) -> Option<&Goal> {
        (beat.notes.len() == 1)
            .then(|| self.goals.get(&beat.secs.to_bits()))
            .flatten()
    }
    pub(super) fn due(&self, beat: &ExpectedBeat, tolerance: f64, pitch_window: f64) -> f64 {
        // SongPlayer leaves a one-second tail after the score ends. Wait for
        // a real release/arrival there rather than sampling the final note early.
        self.at(beat)
            .map_or(beat.secs + tolerance + pitch_window, |g| {
                g.until + g.tolerance(tolerance)
            })
    }
    /// For the destination of a no-pick link whose origin was graded: the link's
    /// result. Linked gestures need both notes, and the origin already verified the
    /// arrival pitch, so the destination follows it instead of requiring a pick.
    pub(super) fn legato_target(&self, beat: &ExpectedBeat) -> Option<bool> {
        let origin = self.legato_into.get(&beat.secs.to_bits())?;
        self.link_results.get(origin).copied()
    }

    pub(super) fn record(&mut self, beat: &ExpectedBeat, grade: &Grade) {
        if let Some(observation) = grade.technique
            && self.legato_into.values().any(|&o| o == beat.secs.to_bits())
        {
            self.link_results.insert(beat.secs.to_bits(), observation.hit);
        }
        if let Some(observation) = grade.technique {
            self.judged += 1;
            self.right += u32::from(observation.hit);
            let on = beat.secs.to_bits();
            self.last = Some((on, observation));
            if let Some(old) = self.missed_at.remove(&on) {
                self.misses.remove(&old);
            }
            if !observation.hit {
                self.misses
                    .insert(self.judged, (on, beat.notes[0].0, observation.focus));
                self.missed_at.insert(on, self.judged);
            }
            self.marked.insert(beat.notes[0].0);
        } else if !self.marked.is_empty() {
            for (key, _) in &beat.notes {
                self.marked.remove(key);
            }
        }
    }
    pub(super) fn reset(&mut self) {
        self.link_results.clear();
        self.marked.clear();
        self.misses.clear();
        self.missed_at.clear();
        self.last = None;
        self.right = 0;
        self.judged = 0;
    }
}

/// Sample indices and score time are different clocks (playback speed, sync
/// map, latency). The caller supplies the same anchor interpolation it uses
/// for ordinary notes, including the old anchors when finishing a loop pass.
pub(super) struct History<'a> {
    pub samples: &'a VecDeque<f32>,
    pub first: u64,
    pub min: u64,
    pub end: u64,
    pub rate: f64,
}

impl Goal {
    // A loop ending between a slide/hammer and its destination never plays
    // the target. Don't judge the *first note of the new pass* in its place.
    pub(super) fn cut_by(&self, end: f64) -> bool {
        self.until > end + 0.005
    }

    fn tolerance(&self, tolerance: f64) -> f64 {
        tolerance.max(0.0).min((self.off - self.on) * 0.4)
    }

    pub(super) fn judge(
        &self,
        h: History<'_>,
        tolerance: f64,
        index: impl Fn(f64) -> Option<f64>,
    ) -> Option<Grade> {
        let at = index(self.on)?;
        let until = index(self.until)?;
        let rate = h.rate;
        let length = (index(self.off.min(self.until))? - at) / rate;
        let ext = (until - at) / rate;
        // Don't grade silence for audio that wasn't received (seek/pause,
        // history aged out) or a note shorter than a useful analysis window.
        if at < h.min as f64 - 0.015 * rate || length < 0.05 || ext <= 0.0 {
            return None;
        }
        let tolerance = ((index(self.on + self.tolerance(tolerance))? - at) / rate).max(0.0);
        let start = (at - (tolerance + 0.04) * rate).floor().max(h.min as f64) as u64;
        let end = (until + (tolerance + 0.02) * rate).ceil().min(h.end as f64) as u64;
        if end <= start || end as f64 + 0.06 * rate < until {
            return None;
        }
        let samples: Vec<f32> = h
            .samples
            .range((start - h.first) as usize..(end - h.first) as usize)
            .copied()
            .collect();
        // Long slow bends need their whole contour, but not a 100 Hz YIN
        // pass over seconds of held pitch. Keep fast sampling for vibrato,
        // string noise and legato attacks.
        let hop = if matches!(self.checks.as_slice(), [Check::Bend(_)]) {
            (ext / 160.0).clamp(HOP, 0.04)
        } else {
            HOP
        };
        let trace = Trace::new(
            &samples,
            rate,
            (start as f64 - at) / rate,
            self.pitch,
            self.fundamental,
            hop,
        );
        let on = trace.onset(tolerance);
        let note = trace.region(on, on + length);
        if note.len() < 4 {
            return None;
        }
        let mut reading = Observation::default();
        for (i, check) in self.checks.iter().enumerate() {
            let passed = match check {
                Check::Bend(bend) => {
                    reading.bend_miss = bend_landed(
                        note,
                        bend,
                        self.checks.iter().any(|c| matches!(c, Check::Vibrato)),
                    )
                    .err();
                    reading.bend_miss.is_none()
                }
                Check::SlideIn(from) => slide(
                    note,
                    if *from == SlideIn::FromBelow {
                        1.0
                    } else {
                        -1.0
                    },
                    None,
                    true,
                ),
                Check::SlideOff(sign) => slide(note, *sign, None, false),
                Check::Link(kind, cents) => linked(&trace, on, length, ext, *kind, *cents),
                Check::Vibrato => {
                    if length < 0.29 {
                        return None;
                    } // not enough time for two fast cycles
                    let center = self
                        .checks
                        .iter()
                        .find_map(|c| match c {
                            Check::Bend(b) => Some(f64::from(b.peak()) * 50.0),
                            _ => None,
                        })
                        .unwrap_or(0.0);
                    let measured = vibrato(note, center);
                    reading.vibrato = Some(measured);
                    measured.cue == VibratoCue::InRange
                }
                Check::Harmonic(_) => {
                    let steady = trace.region(on + 0.022, on + length.min(0.19));
                    let clean = steady
                        .iter()
                        .filter(|p| p.near(0.0) && p.purity >= 0.88 && p.base_share < 0.045)
                        .count();
                    clean >= 2 && clean * 2 >= steady.len()
                }
                Check::Dead => dead(note),
                Check::Ghost => {
                    let (from, to) = self.reference?;
                    let a = (index(from)? + 0.02 * rate).round();
                    let b = index(to)?.min(a + 0.09 * rate).round();
                    if a < h.min as f64 || b > h.end as f64 || b <= a {
                        return None;
                    }
                    let preceding = h
                        .samples
                        .range((a as u64 - h.first) as usize..(b as u64 - h.first) as usize);
                    let reference =
                        (preceding.map(|&x| f64::from(x).powi(2)).sum::<f64>() / (b - a)).sqrt();
                    if reference < 0.003 {
                        return None;
                    }
                    let body = trace.region(on + 0.015, on + length.min(0.12));
                    let energy = quantile(body.iter().map(|p| p.rms), 0.5).unwrap_or(0.0);
                    body.len() >= 2
                        && body.iter().filter(|p| p.near(0.0)).count() * 2 >= body.len()
                        && energy >= 0.0015
                        && energy < reference * 0.64
                }
            };
            if !passed {
                reading.focus = i;
                reading.hit = false;
                break;
            }
        }
        if let Check::Bend(b) = &self.checks[reading.focus] {
            reading.bend = feedback::bend_reading(note, on, b);
        }
        Some(Grade {
            notes: vec![reading.hit],
            technique: Some(reading),
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Point {
    t: f64,
    /// Absolute intonation relative to the tab note, NOT relative to the
    /// player's first pitch: a perfectly shaped bend a fret off should miss.
    cents: Option<f64>,
    rms: f64,
    /// High-frequency attack energy, relative to level (second difference).
    edge: f64,
    purity: f64,
    base_share: f64,
}
impl Point {
    fn near(&self, cents: f64) -> bool {
        self.cents.is_some_and(|v| (v - cents).abs() <= FRET_CENTS)
    }
}

struct Trace {
    points: Vec<Point>,
    step: f64,
}
impl Trace {
    fn new(
        samples: &[f32],
        rate: f64,
        first_t: f64,
        pitch: u8,
        base: Option<i32>,
        step: f64,
    ) -> Self {
        let stride = (rate / 12_000.0).round().max(1.0) as usize;
        let sr = rate / stride as f64;
        let low: Vec<f64> = samples
            .chunks_exact(stride)
            .map(|s| s.iter().map(|x| f64::from(*x)).sum::<f64>() / stride as f64)
            .collect();
        let hop = (step * sr).round().max(1.0) as usize;
        let hz = midi_to_freq(f64::from(pitch), 440.0);
        let half = (0.5 * (3.5 / hz).clamp(0.026, 0.06) * sr).ceil() as usize;
        let base = base.map(|p| midi_to_freq(f64::from(p), 440.0));
        let mut points = Vec::with_capacity(low.len() / hop);
        for (i, block) in samples.chunks_exact(hop * stride).enumerate() {
            let mid = i * hop + hop / 2;
            let power = block.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>();
            let edge = block
                .windows(3)
                .map(|w| f64::from(w[0] - 2.0 * w[1] + w[2]).powi(2))
                .sum::<f64>();
            let mut point = Point {
                t: first_t + mid as f64 / sr,
                rms: (power / block.len() as f64).sqrt(),
                edge: (edge / power.max(1e-12)).sqrt(),
                ..Point::default()
            };
            if mid >= half
                && let Some(window) = low.get(mid - half..mid + half)
                && let Some(f) = voiced_pitch(window, sr)
            {
                point.cents = Some((freq_to_midi(f, 440.0) - f64::from(pitch)) * 100.0);
                if let Some(base) = base {
                    point.purity = spectral_share(window, f, sr);
                    point.base_share = spectral_share(window, base, sr);
                }
            }
            points.push(point);
        }
        Self {
            points,
            step: hop as f64 / sr,
        }
    }

    fn region(&self, a: f64, b: f64) -> &[Point] {
        &self.points[self.points.partition_point(|p| p.t < a)
            ..self.points.partition_point(|p| p.t < b.max(a))]
    }

    /// Align to a real amplitude attack within the user's tolerance. With
    /// no clear onset (legato, another string ringing), trust the tab clock
    /// rather than searching for whichever pitch makes the answer green.
    fn onset(&self, tolerance: f64) -> f64 {
        let region = self.region(-tolerance - self.step, tolerance + 2.0 * self.step);
        let peak = region.iter().map(|p| p.rms).fold(0.0_f64, f64::max);
        let gate = (0.12 * peak).max(0.002);
        region
            .windows(2)
            .filter(|p| p[0].rms < gate && p[1].rms >= gate)
            .min_by(|a, b| a[1].t.abs().total_cmp(&b[1].t.abs()))
            .map_or(0.0, |w| {
                (w[1].t - self.step * 0.5).clamp(-tolerance, tolerance)
            })
    }
}

/// Hann-windowed sinusoidal power / total power. A fretted 12 is at the
/// SAME pitch as <12>; the concentration in that partial is the extra cue.
fn spectral_share(samples: &[f64], hz: f64, rate: f64) -> f64 {
    let coeff = 2.0 * (TAU * hz / rate).cos();
    let (mut y1, mut y2, mut energy, mut weight) = (0.0, 0.0, 0.0, 0.0);
    for (i, &s) in samples.iter().enumerate() {
        let w = 0.5 - 0.5 * (TAU * i as f64 / (samples.len() - 1) as f64).cos();
        let y = w * s + coeff * y1 - y2;
        (y1, y2) = (y, y1);
        energy += w * s * s;
        weight += w;
    }
    2.0 * (y1 * y1 + y2 * y2 - coeff * y1 * y2).max(0.0) / (energy * weight).max(1e-12)
}

fn quantile(values: impl Iterator<Item = f64>, q: f64) -> Option<f64> {
    let mut x: Vec<_> = values.collect();
    if x.is_empty() {
        return None;
    }
    let k = ((x.len() - 1) as f64 * q).round() as usize;
    Some(*x.select_nth_unstable_by(k, f64::total_cmp).1)
}
fn edge_pitch(note: &[Point], tail: bool) -> Option<f64> {
    let values = note.iter().filter_map(|p| p.cents);
    if tail {
        quantile(values.rev().take(3), 0.5)
    } else {
        quantile(values.take(3), 0.5)
    }
}

fn bend_landed(note: &[Point], bend: &Bend, with_vibrato: bool) -> Result<(), BendMiss> {
    let start = edge_pitch(note, false).ok_or(BendMiss::NoClearPitch)?;
    let end = bend.points.last().ok_or(BendMiss::NoClearPitch)?;
    let (first, last) = note
        .first()
        .zip(note.last())
        .ok_or(BendMiss::NoClearPitch)?;
    let len = (last.t - first.t).max(HOP);
    let voiced = note.iter().filter(|p| p.cents.is_some()).count();
    if voiced < 4 || voiced * 2 < note.len() {
        return Err(BendMiss::NoClearPitch);
    }
    // Keep the original attack allowance for a window straddling a moving string.
    let origin = 50.0 * f64::from(bend.prebend());
    if (start - origin).abs() > 40.0 {
        let stage = if bend.prebend() > 0 {
            BendStage::PreBend
        } else {
            BendStage::Attack
        };
        return Err(BendMiss::pitch(stage, start, origin));
    }
    // Visit every high/low turn in notated order. A transient crossing of
    // the target en route to a much sharper pitch is not a landed bend.
    let moves = bend.moves();
    for (i, m) in moves.iter().enumerate() {
        let frac = |pos: u8| f64::from(pos) / f64::from(Bend::END);
        let min = (frac(m.start) + frac(m.end)) * 0.5 - 0.10;
        let next = moves
            .get(i + 1)
            .map_or(1.0, |n| (frac(n.start) + frac(n.end)) * 0.5);
        let region = note
            .iter()
            .filter(|p| (min..=next + 0.04).contains(&((p.t - first.t) / len)))
            .filter_map(|p| p.cents);
        let q = if with_vibrato {
            0.5
        } else if m.to > m.from {
            0.94
        } else {
            0.06
        };
        let measured = quantile(region, q).ok_or(BendMiss::NoClearPitch)?;
        let target = f64::from(m.to) * 50.0;
        if (measured - target).abs() > BEND_CENTS {
            let stage = if m.to > m.from {
                BendStage::Rise
            } else {
                BendStage::Release
            };
            return Err(BendMiss::pitch(stage, measured, target));
        }
    }
    // A correct peak doesn't imply a correct final position. Report the
    // played pitch here, not the (possibly perfect) peak of the whole bend.
    let end_cents = 50.0 * f64::from(end.1);
    let final_pitch = if with_vibrato {
        quantile(
            note[note.len() * 2 / 3..].iter().filter_map(|p| p.cents),
            0.5,
        )
    } else {
        edge_pitch(note, true)
    }
    .ok_or(BendMiss::NoClearPitch)?;
    if (final_pitch - end_cents).abs() > BEND_CENTS {
        let stage = if bend.released() {
            BendStage::Release
        } else {
            BendStage::Hold
        };
        return Err(BendMiss::pitch(stage, final_pitch, end_cents));
    }
    Ok(())
}

/// Require a directed, voiced path through the interval, not two unrelated
/// frets. For a slide into/out of nowhere GP supplies direction, not frets.
fn slide(note: &[Point], sign: f64, interval: Option<f64>, incoming: bool) -> bool {
    let (Some(a), Some(b)) = (edge_pitch(note, false), edge_pitch(note, true)) else {
        return false;
    };
    let (start, target) = match interval {
        Some(by) if a.abs() <= FRET_CENTS && (b - by).abs() <= FRET_CENTS => (0.0, by),
        None if incoming && b.abs() <= FRET_CENTS => (a, 0.0),
        None if !incoming && a.abs() <= FRET_CENTS => (0.0, b),
        _ => return false,
    };
    let by = (target - start) * sign;
    if by < 75.0 {
        return false;
    }
    let mut middle = 0;
    let mut previous = None;
    for p in note {
        let Some(pos) = p.cents.map(|v| (v - start) * sign / by) else {
            continue;
        };
        if (0.12..0.88).contains(&pos) {
            if previous.is_some_and(|(t, v)| p.t - t > 0.032 || pos + 0.22 < v) {
                middle = 0;
            }
            middle += 1;
            previous = Some((p.t, pos));
        }
    }
    middle >= 2
}

fn linked(trace: &Trace, on: f64, length: f64, ext: f64, kind: Link, by: f64) -> bool {
    let join = on + length;
    let all = trace.region(on, on + ext);
    let attack = trace.region(join - 0.055, (join + 0.065).min(on + ext));
    let dest = trace.region(join + 0.015, on + ext);
    let stable = |s: &[Point], target| {
        !s.is_empty() && s.iter().filter(|p| p.near(target)).count() * 2 >= s.len()
    };
    if !stable(
        trace.region(on + 0.016, on + (length * 0.45).min(0.11)),
        0.0,
    ) || !stable(dest, by)
    {
        return false;
    }
    if matches!(kind, Link::Shift | Link::LegatoSlide) && !slide(all, by.signum(), Some(by), false)
    {
        return false;
    }
    // The fretting hand changes pitch without a new right-hand attack. Test
    // for a gap, a new high-frequency pick transient or a level jump. Compare
    // to the adjacent steady timbre so higher target frets aren't penalized.
    let before = trace.region((join - 0.15).max(on + 0.025), join - 0.035);
    let after = trace.region(join + 0.035, on + ext);
    let Some(level) = quantile(before.iter().map(|p| p.rms), 0.5) else {
        return false;
    };
    let edge = quantile(before.iter().chain(after).map(|p| p.edge), 0.65).unwrap_or(0.0);
    let picked_again = attack.iter().any(|p| {
        p.rms < (level * 0.12).max(0.0015)
            || p.rms > 1.85 * level
            || p.edge > (edge * 3.2).max(0.055)
    });
    if kind == Link::Shift {
        return picked_again;
    }
    if picked_again {
        return false;
    }
    if matches!(kind, Link::Hammer | Link::Pull) {
        // A slow glide into the right destination is still not a hammer/pull.
        let moving = all
            .iter()
            .filter(|p| p.cents.is_some_and(|c| (0.16..0.84).contains(&(c / by))))
            .count();
        if moving as f64 * HOP > 0.035 {
            return false;
        }
    }
    true
}

fn dead(note: &[Point]) -> bool {
    let peak = note.iter().map(|p| p.rms).fold(0.0_f64, f64::max);
    let gate = (peak * 0.16).max(0.002);
    let mut loud = note.iter().filter(|p| p.rms > gate);
    let Some(first) = loud.next() else {
        return false;
    };
    let end = loud.last().unwrap_or(first);
    peak >= 0.005
        && end.t - first.t <= 0.085
        && note.last().is_some_and(|p| p.rms < gate)
        && note
            .iter()
            .filter(|p| p.rms > gate && p.cents.is_some())
            .count()
            < 2
}

fn vibrato(note: &[Point], center: f64) -> VibratoReading {
    // Fit the dominant modulation, including out-of-band rates in the
    // contest: an 11 Hz trill shouldn't pass just because it has some 8 Hz
    // power. Sliding subwindows allow a held note to acquire vibrato late.
    // A bend can occupy half the note before the vibrato starts. Prefer a
    // long, well-resolved run, then look for two cycles on a shorter plateau.
    let mut best_miss = (
        0.0,
        VibratoReading {
            cue: VibratoCue::Unclear,
            motion: None,
        },
    );
    let mut previous_size = 0;
    for max_frames in [64, 44, 32] {
        let size = note.len().min(max_frames);
        if size >= 28
            && size != previous_size
            && let Some(hit) = vibrato_windows(note, center, size, &mut best_miss)
        {
            return hit;
        }
        previous_size = size;
    }
    best_miss.1
}

fn vibrato_windows(
    note: &[Point],
    center: f64,
    size: usize,
    best_miss: &mut (f64, VibratoReading),
) -> Option<VibratoReading> {
    let mut start = 0;
    loop {
        let slice = &note[start..start + size];
        let data: Vec<_> = slice
            .iter()
            .filter_map(|p| Some((p.t - slice[0].t, p.cents?)))
            .collect();
        if data.len() * 5 >= size * 4 {
            let n = data.len() as f64;
            let mean = data.iter().map(|p| p.1).sum::<f64>() / n;
            let energy = data.iter().map(|p| (p.1 - mean).powi(2)).sum::<f64>();
            let centered = (mean - center).abs() <= 75.0;
            // Resolve shallower motion (or motion on the wrong fret) for
            // coaching without relaxing the existing grading threshold.
            if energy / n >= 16.0 {
                let (mut best, mut rate, mut depth) = (0.0, 0.0, 0.0);
                for step in 0..=40 {
                    let hz = 2.0 + f64::from(step) * 0.25;
                    let (mut ss, mut cc, mut sc, mut sx, mut cx, mut sum_s, mut sum_c) =
                        (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
                    for &(t, x) in &data {
                        let (s, c) = (TAU * hz * t).sin_cos();
                        ss += s * s;
                        cc += c * c;
                        sc += s * c;
                        sx += s * (x - mean);
                        cx += c * (x - mean);
                        sum_s += s;
                        sum_c += c;
                    }
                    ss -= sum_s * sum_s / n;
                    cc -= sum_c * sum_c / n;
                    sc -= sum_s * sum_c / n;
                    let det = ss * cc - sc * sc;
                    if det <= 1e-6 {
                        continue;
                    }
                    let a = (sx * cc - cx * sc) / det;
                    let b = (cx * ss - sx * sc) / det;
                    let explained = (a * sx + b * cx) / energy;
                    if explained > best {
                        (best, rate, depth) = (explained, hz, a.hypot(b));
                    }
                }
                // Short-window pitch estimates average the contour slightly;
                // allow one cent for that measurement loss at the boundary.
                let cycles = rate * (slice[size - 1].t - slice[0].t);
                let motion = Some((rate, depth));
                if centered
                    && energy / n >= 120.0
                    && best >= 0.62
                    && (4.0..=8.0).contains(&rate)
                    && depth >= 19.0
                    && cycles >= 1.8
                {
                    return Some(VibratoReading {
                        cue: VibratoCue::InRange,
                        motion,
                    });
                }
                // Diagnose failures only from a clear, repeated oscillation.
                // Ignore boundary fits: a slow pitch drift isn't a 2 Hz vibrato.
                let quality = best * (data.len() as f64 / 64.0).sqrt();
                if best >= 0.80
                    && cycles >= 1.5
                    && rate > 2.0
                    && rate < 12.0
                    && quality > best_miss.0
                {
                    let cue = if !centered {
                        VibratoCue::Center
                    } else if rate < 4.0 {
                        VibratoCue::Faster
                    } else if rate > 8.0 {
                        VibratoCue::Slower
                    } else if depth < 19.0 || energy / n < 120.0 {
                        VibratoCue::Wider
                    } else {
                        VibratoCue::Unclear
                    };
                    if cue != VibratoCue::Unclear {
                        *best_miss = (quality, VibratoReading { cue, motion });
                    }
                }
            }
        }
        if start + size == note.len() {
            return None;
        }
        start = (start + size / 2).min(note.len() - size);
    }
}
