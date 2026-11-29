//! Playback timeline: expands repeats into a linear bar order, converts ticks
//! to seconds through the tempo map, and generates synthesizer note events.
//!
//! "Score time" below means seconds since the start of the first bar when the
//! score is played at its notated tempo. It's the shared clock between the
//! synth, the tab cursor and the backing-track sync map.

use super::model::{Bend, FileSyncPoint, Harmonic, Score, ScoreTrack, SlideIn, SlideOut, TabNote, TICKS_PER_QUARTER};

/// Upper bound on expanded bar occurrences, so a malformed repeat structure
/// can't make the expansion loop forever.
const MAX_OCCURRENCES: usize = 20_000;

/// One played instance of a bar (a bar inside a repeat appears several times).
#[derive(Clone, Debug, PartialEq)]
pub struct BarOccurrence {
    /// Index into `Score::bars`.
    pub bar: usize,
    pub start_secs: f64,
    pub end_secs: f64,
    /// Tempo segments inside this occurrence: `(tick in bar, secs, bpm)`,
    /// first entry always at tick 0.
    segments: Vec<(i64, f64, f64)>,
}

impl BarOccurrence {
    pub fn tick_to_secs(&self, tick: i64) -> f64 {
        let idx = self.segments.partition_point(|s| s.0 <= tick).saturating_sub(1);
        let (seg_tick, seg_secs, bpm) = self.segments[idx];
        seg_secs + ticks_to_secs(tick - seg_tick, bpm)
    }

    pub fn secs_to_tick(&self, secs: f64) -> f64 {
        let idx = self.segments.partition_point(|s| s.1 <= secs).saturating_sub(1);
        let (seg_tick, seg_secs, bpm) = self.segments[idx];
        seg_tick as f64 + (secs - seg_secs) * bpm / 60.0 * TICKS_PER_QUARTER as f64
    }
}

fn ticks_to_secs(ticks: i64, bpm: f64) -> f64 {
    ticks as f64 / TICKS_PER_QUARTER as f64 * 60.0 / bpm.max(1.0)
}

/// Expands repeats and alternate endings into the order bars are played in.
pub fn playback_order(score: &Score) -> Vec<usize> {
    let bars = &score.bars;
    let mut order = Vec::with_capacity(bars.len());
    let mut i = 0;
    let mut repeat_start = 0;
    // 1-based pass number through the current repeat section.
    let mut pass: u32 = 1;
    // Jumps already taken at each repeat-close bar during the current section.
    let mut jumps_taken = vec![0u32; bars.len()];
    // True when the current bar was reached by jumping back from a repeat
    // close, as opposed to arriving at it sequentially.
    let mut jumped_back = false;

    while i < bars.len() && order.len() < MAX_OCCURRENCES {
        let bar = &bars[i];
        if bar.repeat_open && !jumped_back {
            // Entering a repeat section from the front.
            repeat_start = i;
            pass = 1;
            jumps_taken.iter_mut().skip(i).for_each(|j| *j = 0);
        }
        jumped_back = false;

        let skip_for_ending =
            bar.alternatives != 0 && pass <= 8 && bar.alternatives & (1 << (pass - 1)) == 0;
        if skip_for_ending {
            i += 1;
            continue;
        }

        order.push(i);

        if bar.repeat_jumps > 0 && jumps_taken[i] < bar.repeat_jumps {
            jumps_taken[i] += 1;
            pass += 1;
            i = repeat_start;
            jumped_back = true;
            continue;
        }
        if bar.repeat_jumps > 0 {
            // Section done; reset so a following section starts fresh.
            pass = 1;
            repeat_start = i + 1;
        }
        i += 1;
    }
    order
}

/// A note-on (`velocity > 0`), a note-off (`velocity == 0`) or, when
/// `bend` is set, a pitch bend of the whole channel for the synth.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteEvent {
    pub secs: f64,
    pub track: u16,
    pub channel: u8,
    pub key: u8,
    pub velocity: u8,
    /// Pitch bend in semitones (within [`PITCH_BEND_RANGE`]); `key` and
    /// `velocity` are 0 then.
    pub bend: Option<f32>,
}

impl NoteEvent {
    pub fn is_note_on(&self) -> bool {
        self.bend.is_none() && self.velocity > 0
    }

    pub fn is_note_off(&self) -> bool {
        self.bend.is_none() && self.velocity == 0
    }

    /// Order at equal times: note-offs, then bends (a pre-bend is set before
    /// its note starts), then note-ons.
    fn rank(&self) -> u8 {
        match (self.bend, self.velocity) {
            (Some(_), _) => 1,
            (None, 0) => 0,
            _ => 2,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Timeline {
    pub occurrences: Vec<BarOccurrence>,
    /// Sorted by time; at equal times note-offs come before bends and
    /// bends before note-ons, so a re-struck key isn't cut off by its own
    /// previous release and a note starts at its bend.
    pub events: Vec<NoteEvent>,
    /// MIDI channel assigned to each track (index = track index).
    pub track_channels: Vec<u8>,
    /// Channel of each track's notes that bend, slide or have vibrato
    /// (the main channel when there were none to spare).
    pub effect_channels: Vec<u8>,
    pub duration_secs: f64,
}

/// Pitch-bend range the synth's channels are set to, in semitones: wide
/// enough for two-step bends and slides of an octave.
pub const PITCH_BEND_RANGE: f32 = 12.0;

/// Pitch moves are sent this often (seconds).
const BEND_STEP: f64 = 0.01;
/// Vibrato: depth (semitones each way) and rate.
const VIBRATO_DEPTH: f32 = 0.25;
const VIBRATO_HZ: f64 = 5.5;
/// A slide into a note starts this far away (semitones) and takes at most
/// this long; a slide off a note falls (or rises) this far.
const SLIDE_IN_FROM: f32 = 3.0;
const SLIDE_IN_SECS: f64 = 0.08;
const SLIDE_OFF_BY: f32 = 5.0;
/// Longest glide of a slide into the next note.
const SLIDE_SECS: f64 = 0.12;
/// Velocity of notes the picking hand doesn't strike: after a hammer-on,
/// pull-off or legato slide, and tapped notes.
const LEGATO_VELOCITY: f32 = 0.75;
const TAP_VELOCITY: f32 = 0.85;

/// Semitones above the fret a harmonic sounds (natural harmonics already
/// are at their pitch, see [`TabNote::semitones`]): artificial and tapped
/// ones an octave up, pinch ones usually an octave and a fifth.
fn harmonic_shift(note: &TabNote) -> i32 {
    match note.harmonic {
        Some(Harmonic::Artificial | Harmonic::Tapped) => 12,
        Some(Harmonic::Pinch) => 19,
        _ => 0,
    }
}

/// The note moves its pitch: it plays on its track's effect channel, where
/// pitch bends don't move the track's other notes.
fn moves_pitch(note: &TabNote) -> bool {
    note.bend.is_some() || note.vibrato || note.slide.is_some() || note.slide_in.is_some()
}

/// A note as played, for the pitch-bend pass that follows.
struct Played {
    string: usize,
    on: f64,
    /// End of the struck beat (bend positions are spread over it).
    beat_off: f64,
    key: i32,
    channel: u8,
    /// Index of its note-off in the events (ties move it later).
    off_index: usize,
    bend: Option<Bend>,
    vibrato: bool,
    slide: Option<SlideOut>,
    slide_in: Option<SlideIn>,
}

impl Played {
    fn moves(&self) -> bool {
        self.bend.is_some() || self.vibrato || self.slide.is_some() || self.slide_in.is_some()
    }
}

/// Pitch (semitones from the note's key) of `p` at `t`: its bend curve,
/// slides in and out, and vibrato. `to_next` is the interval to the note
/// a slide goes into.
fn pitch_offset(p: &Played, end: f64, to_next: Option<f32>, t: f64) -> f32 {
    let mut x = 0.0f32;
    if let Some(bend) = &p.bend {
        let pos = ((t - p.on) / (p.beat_off - p.on).max(1e-3) * Bend::END as f64).clamp(0.0, Bend::END as f64) as f32;
        let pts = &bend.points;
        let i = pts.partition_point(|q| (q.0 as f32) <= pos);
        let quarter_tones = match (i.checked_sub(1).and_then(|k| pts.get(k)), pts.get(i)) {
            (Some(a), Some(b)) if b.0 > a.0 => {
                let f = (pos - a.0 as f32) / (b.0 - a.0) as f32;
                a.1 as f32 + f * (b.1 as f32 - a.1 as f32)
            }
            (Some(a), _) => a.1 as f32,
            (None, Some(b)) => b.1 as f32,
            (None, None) => 0.0,
        };
        x += quarter_tones / 2.0;
    }
    let len = (end - p.on).max(1e-3);
    if let Some(from) = p.slide_in {
        let secs = SLIDE_IN_SECS.min(len * 0.3);
        let left = (1.0 - (t - p.on) / secs).clamp(0.0, 1.0) as f32;
        x += left * if from == SlideIn::FromBelow { -SLIDE_IN_FROM } else { SLIDE_IN_FROM };
    }
    // Arrives one step before the end, so the last bend sent is the target.
    let glide = |by: f32, secs: f64| by * (1.0 - (end - BEND_STEP - t) / secs).clamp(0.0, 1.0) as f32;
    match (p.slide, to_next) {
        (Some(SlideOut::Shift | SlideOut::Legato), Some(by)) => x += glide(by, SLIDE_SECS.min(len * 0.4)),
        (Some(SlideOut::Down), _) => x += glide(-SLIDE_OFF_BY, 0.25f64.min(len * 0.5)),
        (Some(SlideOut::Up), _) => x += glide(SLIDE_OFF_BY, 0.25f64.min(len * 0.5)),
        _ => {}
    }
    if p.vibrato {
        x += VIBRATO_DEPTH * (std::f64::consts::TAU * VIBRATO_HZ * (t - p.on)).sin() as f32;
    }
    x.clamp(-PITCH_BEND_RANGE, PITCH_BEND_RANGE)
}

/// Assigns MIDI channels: percussion on 9, everything else round-robin over
/// the 15 melodic channels. Then each track whose notes move their pitch
/// (bends, slides, vibrato) gets an effect channel of its own from the
/// ones left, while they last (else it bends on its main channel).
fn assign_channels(score: &Score) -> (Vec<u8>, Vec<u8>) {
    let mut next = 0u8;
    let main: Vec<u8> = score
        .tracks
        .iter()
        .map(|t| {
            if t.percussion {
                9
            } else {
                let ch = next;
                next = (next + 1) % 16;
                if next == 9 {
                    next = 10;
                }
                ch
            }
        })
        .collect();
    let mut free = (0..16u8).filter(|c| *c != 9 && !main.contains(c));
    let effect = score
        .tracks
        .iter()
        .zip(&main)
        .map(|(t, &ch)| {
            let moves = !t.percussion
                && t.bars.iter().flat_map(|b| b.voices.iter().flatten()).flat_map(|b| &b.notes).any(moves_pitch);
            if moves { free.next().unwrap_or(ch) } else { ch }
        })
        .collect();
    (main, effect)
}

impl Timeline {
    pub fn build(score: &Score) -> Self {
        let order = playback_order(score);
        let mut occurrences = Vec::with_capacity(order.len());
        let mut bpm = score.initial_tempo.max(1.0);
        let mut secs = 0.0;
        for &bar_index in &order {
            let bar = &score.bars[bar_index];
            let length = bar.length_ticks();
            let mut segments = Vec::with_capacity(1 + bar.tempo_changes.len());
            let mut seg_tick = 0;
            let mut seg_secs = secs;
            for &(tick, new_bpm) in &bar.tempo_changes {
                let tick = tick.clamp(0, length);
                if tick > seg_tick {
                    segments.push((seg_tick, seg_secs, bpm));
                    seg_secs += ticks_to_secs(tick - seg_tick, bpm);
                    seg_tick = tick;
                }
                bpm = new_bpm.max(1.0);
            }
            segments.push((seg_tick, seg_secs, bpm));
            let end = seg_secs + ticks_to_secs(length - seg_tick, bpm);
            occurrences.push(BarOccurrence { bar: bar_index, start_secs: secs, end_secs: end, segments });
            secs = end;
        }

        let (track_channels, effect_channels) = assign_channels(score);
        let mut timeline = Timeline {
            occurrences,
            events: Vec::new(),
            track_channels,
            effect_channels,
            duration_secs: secs,
        };
        timeline.events = timeline.generate_events(score);
        timeline
    }

    fn generate_events(&self, score: &Score) -> Vec<NoteEvent> {
        let mut events: Vec<NoteEvent> = Vec::new();
        for (track_index, track) in score.tracks.iter().enumerate() {
            let played = self.track_notes(track_index, track, &mut events);
            self.track_bends(track_index, &played, &mut events);
        }
        events.sort_by(|a, b| a.secs.total_cmp(&b.secs).then_with(|| a.rank().cmp(&b.rank())));
        events
    }

    /// Note-ons and offs of one track; returns its notes as played.
    fn track_notes(&self, track_index: usize, track: &ScoreTrack, events: &mut Vec<NoteEvent>) -> Vec<Played> {
        let channel = self.track_channels[track_index];
        let effect_channel = self.effect_channels.get(track_index).copied().unwrap_or(channel);
        let mut played: Vec<Played> = Vec::new();
        // Pending note-off per string: (event index into `events`) so a
        // tied note can extend it and a let-ring note can be cut by the
        // next note on the same string.
        // Stored with the note's start time, because voices are visited
        // one after another and must not cut a note that starts later.
        let mut pending: Vec<Option<(usize, f64)>> = vec![None; track.string_count() + 1];
        // The last note struck on each string and whether it goes on into
        // the next one without a pick (hammer-on, pull-off, legato slide).
        let mut last: Vec<Option<(f64, bool)>> = vec![None; track.string_count() + 1];
        for occ in &self.occurrences {
            let Some(bar) = track.bars.get(occ.bar) else { continue };
            for voice in &bar.voices {
                for beat in voice {
                    let on = occ.tick_to_secs(beat.start);
                    let off = occ.tick_to_secs(beat.start + beat.duration);
                    for note in &beat.notes {
                        let string = (note.string as usize).min(track.string_count());
                        if note.tie {
                            if let Some((idx, _)) = pending[string]
                                && events[idx].secs < off
                            {
                                events[idx].secs = off;
                            }
                            // A link out of the tied piece still counts.
                            if let Some((_, links)) = &mut last[string] {
                                *links |= note.hammer || note.slide == Some(SlideOut::Legato);
                            }
                            continue;
                        }
                        // A new pick on this string ends whatever was ringing.
                        if let Some((idx, started)) = pending[string]
                            && started < on
                            && events[idx].secs > on
                        {
                            events[idx].secs = on;
                        }
                        let key = if track.percussion {
                            note.fret as i32
                        } else {
                            let open = track.tuning.get(string - 1).copied().unwrap_or(40) as i32;
                            open + track.capo + note.semitones() + harmonic_shift(note)
                        };
                        if !(0..=127).contains(&key) {
                            continue;
                        }
                        let mut velocity = note.velocity as f32;
                        let mut end = off;
                        if note.dead {
                            velocity *= 2.0 / 3.0;
                            end = on + (off - on).min(0.06);
                        } else if note.palm_mute || note.staccato {
                            velocity *= 0.9;
                            end = on + (off - on) * 0.5;
                        }
                        // Ghost notes are soft, muted or not.
                        if note.ghost && !note.dead {
                            velocity *= 2.0 / 3.0;
                        }
                        let unpicked = last[string].is_some_and(|(started, links)| links && started < on);
                        if unpicked && !track.percussion {
                            velocity *= LEGATO_VELOCITY;
                        } else if note.tap {
                            velocity *= TAP_VELOCITY;
                        }
                        if note.let_ring {
                            // Ring until the next note on this string (capped).
                            end = off.max(on + 4.0);
                        }
                        let moves = !track.percussion && moves_pitch(note);
                        let base = NoteEvent {
                            secs: on,
                            track: track_index as u16,
                            channel: if moves { effect_channel } else { channel },
                            key: key as u8,
                            velocity: (velocity.round() as i32).clamp(1, 127) as u8,
                            bend: None,
                        };
                        events.push(base);
                        events.push(NoteEvent { secs: end, velocity: 0, ..base });
                        if !track.percussion {
                            pending[string] = Some((events.len() - 1, on));
                            last[string] = Some((on, note.hammer || note.slide == Some(SlideOut::Legato)));
                            played.push(Played {
                                string,
                                on,
                                beat_off: off,
                                key,
                                channel: base.channel,
                                off_index: events.len() - 1,
                                bend: note.bend.clone(),
                                vibrato: note.vibrato,
                                slide: note.slide,
                                slide_in: note.slide_in,
                            });
                        }
                    }
                }
            }
        }
        played
    }

    /// Pitch bends of the track's notes that move their pitch, every
    /// [`BEND_STEP`], until the note ends or the next note starts on the
    /// same channel (each note on an effect channel starts from its own
    /// pitch, so a bend never carries over).
    fn track_bends(&self, track_index: usize, played: &[Played], events: &mut Vec<NoteEvent>) {
        if !played.iter().any(Played::moves) {
            return;
        }
        let channels: Vec<u8> = played.iter().filter(|p| p.moves()).map(|p| p.channel).collect();
        // Note starts per channel and per string, in time order.
        let mut by_channel: std::collections::HashMap<u8, Vec<f64>> = Default::default();
        let mut by_string: std::collections::HashMap<usize, Vec<(f64, i32)>> = Default::default();
        for p in played {
            by_channel.entry(p.channel).or_default().push(p.on);
            by_string.entry(p.string).or_default().push((p.on, p.key));
        }
        by_channel.values_mut().for_each(|v| v.sort_by(f64::total_cmp));
        by_string.values_mut().for_each(|v| v.sort_by(|a, b| a.0.total_cmp(&b.0)));
        for p in played {
            // Static notes sharing a channel with moving ones start level.
            if !channels.contains(&p.channel) {
                continue;
            }
            let moves = p.moves();
            let end = events[p.off_index].secs;
            // The next note on the string, for a slide into it.
            let on_string = &by_string[&p.string];
            let to_next = on_string
                .get(on_string.partition_point(|q| q.0 <= p.on))
                .filter(|q| q.0 - end < 0.15)
                .map(|q| ((q.1 - p.key) as f32).clamp(-PITCH_BEND_RANGE, PITCH_BEND_RANGE));
            // Stop where the next note on this channel takes the bend over.
            let on_channel = &by_channel[&p.channel];
            let until = on_channel.get(on_channel.partition_point(|t| *t <= p.on)).copied().unwrap_or(end).min(end);
            let event = |secs: f64, bend: f32| NoteEvent {
                secs,
                track: track_index as u16,
                channel: p.channel,
                key: 0,
                velocity: 0,
                bend: Some(bend),
            };
            let mut sent = pitch_offset(p, end, to_next, p.on);
            events.push(event(p.on, sent));
            if !moves {
                continue;
            }
            let mut t = p.on + BEND_STEP;
            while t < until {
                let x = pitch_offset(p, end, to_next, t);
                if (x - sent).abs() > 0.01 {
                    events.push(event(t, x));
                    sent = x;
                }
                t += BEND_STEP;
            }
        }
    }

    /// `(channel, program, volume)` for each MIDI channel in use, effect
    /// channels included. When tracks share a channel (more than 15 melodic
    /// tracks), the first one wins.
    pub fn channel_setup(&self, score: &Score) -> Vec<(u8, u8, u8)> {
        let mut setup: Vec<(u8, u8, u8)> = Vec::new();
        for (i, track) in score.tracks.iter().enumerate() {
            let main = self.track_channels[i];
            let effect = self.effect_channels.get(i).copied().unwrap_or(main);
            for channel in [main, effect] {
                if !setup.iter().any(|(ch, _, _)| *ch == channel) {
                    setup.push((channel, track.program, track.volume));
                }
            }
        }
        setup
    }

    /// The channels track `track` plays on (main, then effect).
    pub fn channels_of(&self, track: usize) -> impl Iterator<Item = u8> + '_ {
        let main = self.track_channels.get(track).copied();
        let effect = self.effect_channels.get(track).copied().filter(|e| Some(*e) != main);
        main.into_iter().chain(effect)
    }

    /// Index of the occurrence playing at `secs` (clamped to the song range).
    pub fn occurrence_at(&self, secs: f64) -> Option<usize> {
        if self.occurrences.is_empty() {
            return None;
        }
        let idx = self.occurrences.partition_point(|o| o.start_secs <= secs);
        Some(idx.saturating_sub(1).min(self.occurrences.len() - 1))
    }

    /// The occurrence of `bar` that starts closest to `secs` (so clicking a
    /// bar inside a repeat jumps to the nearest pass, not always the first).
    pub fn closest_occurrence(&self, bar: usize, secs: f64) -> Option<usize> {
        self.occurrences
            .iter()
            .enumerate()
            .filter(|(_, o)| o.bar == bar)
            .min_by(|(_, a), (_, b)| {
                (a.start_secs - secs).abs().total_cmp(&(b.start_secs - secs).abs())
            })
            .map(|(i, _)| i)
    }

    /// Score time at which occurrence number `n` (0-based) of `bar` starts.
    pub fn nth_occurrence_start(&self, bar: usize, n: usize) -> Option<f64> {
        self.occurrences
            .iter()
            .filter(|o| o.bar == bar)
            .nth(n)
            .map(|o| o.start_secs)
    }
}

/// Maps between score time and backing-track ("audio") time.
#[derive(Clone, Debug, PartialEq)]
pub enum SyncMap {
    /// `audio = offset + score / tempo_ratio`. `tempo_ratio` > 1 means the
    /// recording is faster than the notated tempo.
    Linear { offset_secs: f64, tempo_ratio: f64 },
    /// Piecewise-linear anchors `(score secs, audio secs)`, sorted by score
    /// time (from Guitar Pro 8 sync points).
    Points(Vec<(f64, f64)>),
}

impl Default for SyncMap {
    fn default() -> Self {
        SyncMap::Linear { offset_secs: 0.0, tempo_ratio: 1.0 }
    }
}

fn interpolate(points: &[(f64, f64)], x: f64, forward: bool) -> f64 {
    let key = |p: &(f64, f64)| if forward { p.0 } else { p.1 };
    let val = |p: &(f64, f64)| if forward { p.1 } else { p.0 };
    match points.len() {
        0 => x,
        1 => val(&points[0]) + (x - key(&points[0])),
        _ => {
            let idx = points.partition_point(|p| key(p) <= x).clamp(1, points.len() - 1);
            let (a, b) = (&points[idx - 1], &points[idx]);
            let span = key(b) - key(a);
            if span.abs() < 1e-9 {
                return val(a);
            }
            val(a) + (x - key(a)) * (val(b) - val(a)) / span
        }
    }
}

impl SyncMap {
    pub fn score_to_audio(&self, score_secs: f64) -> f64 {
        match self {
            SyncMap::Linear { offset_secs, tempo_ratio } => {
                offset_secs + score_secs / tempo_ratio.max(0.01)
            }
            SyncMap::Points(points) => interpolate(points, score_secs, true),
        }
    }

    pub fn audio_to_score(&self, audio_secs: f64) -> f64 {
        match self {
            SyncMap::Linear { offset_secs, tempo_ratio } => {
                (audio_secs - offset_secs) * tempo_ratio.max(0.01)
            }
            SyncMap::Points(points) => interpolate(points, audio_secs, false),
        }
    }

    /// Builds a map from Guitar Pro 8 sync points, or `None` if none of them
    /// can be resolved against this timeline.
    pub fn from_file_points(points: &[FileSyncPoint], timeline: &Timeline) -> Option<Self> {
        let mut anchors: Vec<(f64, f64)> = points
            .iter()
            .filter_map(|p| {
                let score = timeline.nth_occurrence_start(p.bar, p.occurrence)?;
                Some((score, p.audio_secs))
            })
            .collect();
        anchors.sort_by(|a, b| a.0.total_cmp(&b.0));
        anchors.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-9);
        (!anchors.is_empty()).then_some(SyncMap::Points(anchors))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::tab::model::{MasterBar, TabBeat, TrackBar};

    fn bar() -> MasterBar {
        MasterBar { numerator: 4, denominator: 4, ..Default::default() }
    }

    fn score_with_bars(bars: Vec<MasterBar>) -> Score {
        Score { initial_tempo: 120.0, bars, ..Default::default() }
    }

    #[test]
    fn plain_bars_play_in_order() {
        let score = score_with_bars(vec![bar(), bar(), bar()]);
        assert_eq!(playback_order(&score), vec![0, 1, 2]);
    }

    #[test]
    fn simple_repeat_plays_section_twice() {
        let score = score_with_bars(vec![
            bar(),
            MasterBar { repeat_open: true, ..bar() },
            MasterBar { repeat_jumps: 1, ..bar() },
            bar(),
        ]);
        assert_eq!(playback_order(&score), vec![0, 1, 2, 1, 2, 3]);
    }

    #[test]
    fn repeat_without_open_goes_back_to_start() {
        let score = score_with_bars(vec![bar(), MasterBar { repeat_jumps: 2, ..bar() }, bar()]);
        assert_eq!(playback_order(&score), vec![0, 1, 0, 1, 0, 1, 2]);
    }

    #[test]
    fn alternate_endings_are_chosen_per_pass() {
        let score = score_with_bars(vec![
            MasterBar { repeat_open: true, ..bar() },
            MasterBar { alternatives: 0b01, repeat_jumps: 1, ..bar() },
            MasterBar { alternatives: 0b10, ..bar() },
            bar(),
        ]);
        assert_eq!(playback_order(&score), vec![0, 1, 0, 2, 3]);
    }

    #[test]
    fn two_consecutive_repeat_sections() {
        let score = score_with_bars(vec![
            MasterBar { repeat_open: true, ..bar() },
            MasterBar { repeat_jumps: 1, ..bar() },
            MasterBar { repeat_open: true, ..bar() },
            MasterBar { repeat_jumps: 1, ..bar() },
        ]);
        assert_eq!(playback_order(&score), vec![0, 1, 0, 1, 2, 3, 2, 3]);
    }

    #[test]
    fn timing_follows_tempo_changes() {
        let score = score_with_bars(vec![
            bar(),
            MasterBar { tempo_changes: vec![(0, 60.0)], ..bar() },
            MasterBar { tempo_changes: vec![(1920, 120.0)], ..bar() },
        ]);
        let tl = Timeline::build(&score);
        // 4/4 at 120 bpm = 2s; at 60 bpm = 4s; half at 60 + half at 120 = 3s.
        let starts: Vec<f64> = tl.occurrences.iter().map(|o| o.start_secs).collect();
        assert_eq!(starts, vec![0.0, 2.0, 6.0]);
        assert!((tl.duration_secs - 9.0).abs() < 1e-9);
        let last = &tl.occurrences[2];
        assert!((last.tick_to_secs(1920) - 8.0).abs() < 1e-9);
        assert!((last.secs_to_tick(8.5) - 2880.0).abs() < 1e-6);
    }

    fn guitar_track(bars: Vec<TrackBar>) -> ScoreTrack {
        ScoreTrack {
            name: "Guitar".into(),
            tuning: vec![64, 59, 55, 50, 45, 40],
            program: 25,
            volume: 100,
            bars,
            ..Default::default()
        }
    }

    fn quarter(start: i64, notes: Vec<TabNote>) -> TabBeat {
        TabBeat { start, duration: 960, value: 4, notes, ..Default::default() }
    }

    fn note(string: u8, fret: i16) -> TabNote {
        TabNote { string, fret, velocity: 95, ..Default::default() }
    }

    #[test]
    fn events_use_tuning_capo_and_ties() {
        let beats = vec![
            quarter(0, vec![note(6, 3)]),
            quarter(960, vec![TabNote { tie: true, ..note(6, 3) }]),
            quarter(1920, vec![note(1, 0)]),
        ];
        let mut track = guitar_track(vec![TrackBar { voices: vec![beats] }]);
        track.capo = 2;
        let score = Score { tracks: vec![track], ..score_with_bars(vec![bar()]) };
        let tl = Timeline::build(&score);
        let ons: Vec<(f64, u8)> =
            tl.events.iter().filter(|e| e.velocity > 0).map(|e| (e.secs, e.key)).collect();
        // Low E (40) + capo 2 + fret 3 = 45; high E (64) + capo 2 = 66.
        assert_eq!(ons, vec![(0.0, 45), (1.0, 66)]);
        let first_off = tl.events.iter().find(|e| e.velocity == 0 && e.key == 45).unwrap();
        // Tie extends the first note through the second beat (2 x 0.5s).
        assert!((first_off.secs - 1.0).abs() < 1e-9);
    }

    fn timeline_of(beats: Vec<TabBeat>) -> Timeline {
        let track = guitar_track(vec![TrackBar { voices: vec![beats] }]);
        Timeline::build(&Score { tracks: vec![track], ..score_with_bars(vec![bar()]) })
    }

    fn bends(tl: &Timeline) -> Vec<(f64, f32)> {
        tl.events.iter().filter_map(|e| e.bend.map(|b| (e.secs, b))).collect()
    }

    #[test]
    fn bent_notes_bend_on_their_own_channel() {
        // A full bend on the B string, then a plain note.
        let tl = timeline_of(vec![
            quarter(0, vec![TabNote { bend: Some(Bend::up(4, false)), ..note(2, 8) }]),
            quarter(960, vec![note(1, 5)]),
        ]);
        let (main, effect) = (tl.track_channels[0], tl.effect_channels[0]);
        assert_ne!(main, effect);
        let ons: Vec<(u8, u8)> = tl.events.iter().filter(|e| e.is_note_on()).map(|e| (e.key, e.channel)).collect();
        assert_eq!(ons, vec![(67, effect), (69, main)]);
        let b = bends(&tl);
        // Starts level before the note sounds, reaches the whole step
        // halfway through the beat (0.25 s) and holds.
        assert_eq!(b[0], (0.0, 0.0));
        let first_on = tl.events.iter().position(|e| e.is_note_on()).unwrap();
        let first_bend = tl.events.iter().position(|e| e.bend.is_some()).unwrap();
        assert!(first_bend < first_on);
        let at = |t: f64| b.iter().rev().find(|(s, _)| *s <= t + 1e-9).unwrap().1;
        assert!((at(0.125) - 1.0).abs() < 0.1, "{b:?}");
        assert!((at(0.45) - 2.0).abs() < 1e-3, "{b:?}");
        assert!(b.iter().all(|e| e.0 < 0.5 + 1e-9));
        assert!(tl.channel_setup(&Score::default()).is_empty());
    }

    #[test]
    fn released_prebends_start_up_and_come_down() {
        let pre = Bend { points: vec![(0, 2), (6, 2), (12, 0)] };
        let tl = timeline_of(vec![quarter(0, vec![TabNote { bend: Some(pre), ..note(3, 7) }])]);
        let b = bends(&tl);
        assert_eq!(b[0], (0.0, 1.0));
        assert!(b.last().unwrap().1.abs() < 0.05, "{b:?}");
    }

    #[test]
    fn slides_glide_into_the_next_note_and_legato_ones_are_not_picked() {
        let tl = timeline_of(vec![
            quarter(0, vec![TabNote { slide: Some(SlideOut::Shift), ..note(3, 5) }]),
            quarter(960, vec![TabNote { slide: Some(SlideOut::Legato), ..note(3, 7) }]),
            quarter(1920, vec![TabNote { hammer: true, ..note(3, 9) }]),
            quarter(2880, vec![note(3, 11)]),
        ]);
        let b = bends(&tl);
        let before = |t: f64| b.iter().rev().find(|(s, _)| *s < t).unwrap().1;
        // Up two frets by the end of each slid note.
        assert!((before(0.5) - 2.0).abs() < 0.05, "{b:?}");
        assert!((before(1.0) - 2.0).abs() < 0.05, "{b:?}");
        let velocities: Vec<u8> = tl.events.iter().filter(|e| e.is_note_on()).map(|e| e.velocity).collect();
        // Picked, picked again after a shift slide, then slid and
        // hammered into without picking.
        assert_eq!(velocities, vec![95, 95, 71, 71]);
    }

    #[test]
    fn slides_in_off_and_vibrato_move_the_pitch() {
        let tl = timeline_of(vec![
            quarter(0, vec![TabNote { slide_in: Some(SlideIn::FromBelow), ..note(3, 7) }]),
            quarter(960, vec![TabNote { slide: Some(SlideOut::Down), ..note(3, 7) }]),
            TabBeat { start: 1920, duration: 1920, value: 2, notes: vec![TabNote { vibrato: true, ..note(3, 7) }], ..Default::default() },
        ]);
        let b = bends(&tl);
        assert_eq!(b[0], (0.0, -SLIDE_IN_FROM));
        let in_second = |lo: f64, hi: f64| b.iter().filter(move |(s, _)| *s >= lo && *s < hi).map(|e| e.1);
        assert!(in_second(0.1, 0.5).all(|x| x.abs() < 1e-3));
        assert!(in_second(0.5, 1.0).fold(0.0f32, f32::min) < -4.0, "{b:?}");
        let vib: Vec<f32> = in_second(1.0, 2.0).collect();
        let (lo, hi) = vib.iter().fold((0.0f32, 0.0f32), |(a, b), x| (a.min(*x), b.max(*x)));
        assert!(lo < -0.2 && hi > 0.2 && lo >= -VIBRATO_DEPTH - 1e-3 && hi <= VIBRATO_DEPTH + 1e-3);
    }

    #[test]
    fn harmonics_and_taps_sound_like_them() {
        let tl = timeline_of(vec![
            quarter(0, vec![TabNote { harmonic: Some(Harmonic::Natural), ..note(1, 7) }]),
            quarter(960, vec![TabNote { harmonic: Some(Harmonic::Artificial), ..note(2, 5) }]),
            quarter(1920, vec![TabNote { tap: true, ..note(1, 12) }]),
        ]);
        let ons: Vec<(u8, u8)> = tl.events.iter().filter(|e| e.is_note_on()).map(|e| (e.key, e.velocity)).collect();
        // E4 + 19, B3 + 5 + 12, a softer tapped E5.
        assert_eq!(ons, vec![(83, 95), (76, 95), (76, 81)]);
        // Nothing moves the pitch: one channel, no bends.
        assert_eq!(tl.track_channels, tl.effect_channels);
        assert!(bends(&tl).is_empty());
    }

    #[test]
    fn closest_occurrence_picks_nearest_pass() {
        let score = score_with_bars(vec![
            MasterBar { repeat_open: true, ..bar() },
            MasterBar { repeat_jumps: 1, ..bar() },
            bar(),
        ]);
        let tl = Timeline::build(&score);
        // Order: 0,1,0,1,2 -> bar 0 starts at 0s and 4s.
        assert_eq!(tl.closest_occurrence(0, 0.5), Some(0));
        assert_eq!(tl.closest_occurrence(0, 7.0), Some(2));
        assert_eq!(tl.closest_occurrence(5, 0.0), None);
    }

    #[test]
    fn linear_sync_round_trips() {
        let map = SyncMap::Linear { offset_secs: 1.5, tempo_ratio: 1.25 };
        let audio = map.score_to_audio(10.0);
        assert!((audio - 9.5).abs() < 1e-9);
        assert!((map.audio_to_score(audio) - 10.0).abs() < 1e-9);
    }

    #[test]
    fn point_sync_interpolates_and_extrapolates() {
        let map = SyncMap::Points(vec![(0.0, 2.0), (10.0, 12.0), (20.0, 24.0)]);
        assert!((map.score_to_audio(5.0) - 7.0).abs() < 1e-9);
        assert!((map.score_to_audio(15.0) - 18.0).abs() < 1e-9);
        assert!((map.audio_to_score(18.0) - 15.0).abs() < 1e-9);
        // Beyond the last point the last segment's slope continues.
        assert!((map.score_to_audio(25.0) - 30.0).abs() < 1e-9);
    }

    #[test]
    fn file_sync_points_resolve_bar_occurrences() {
        let score = score_with_bars(vec![
            MasterBar { repeat_open: true, ..bar() },
            MasterBar { repeat_jumps: 1, ..bar() },
        ]);
        let tl = Timeline::build(&score);
        let points = vec![
            FileSyncPoint { bar: 0, occurrence: 0, audio_secs: 1.0 },
            FileSyncPoint { bar: 0, occurrence: 1, audio_secs: 5.5 },
        ];
        let map = SyncMap::from_file_points(&points, &tl).unwrap();
        // Second pass of bar 0 starts at score 4.0s.
        assert_eq!(map, SyncMap::Points(vec![(0.0, 1.0), (4.0, 5.5)]));
    }
}
