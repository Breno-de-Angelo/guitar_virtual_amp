//! Standard notation for the Tabs page. [`prepare`] works out, once per
//! layout, how every note is written (staff position, accidental, stem
//! direction, beams); [`paint_bar`] draws a bar of it. Clefs, accidentals,
//! rests and flags are drawn as shapes (flags and rests in
//! `ui::music_glyphs`): egui's default fonts have no music glyphs.
//!
//! Guitar and bass are written an octave above their sounding pitch (treble
//! clef with an 8 below for guitar, bass clef for bass), like in Guitar Pro.
//! Percussion tracks use the usual drum-kit staff positions.

use std::collections::HashMap;
use std::ops::Range;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Shape, Stroke, pos2, vec2};
use eframe::epaint::{CubicBezierShape, QuadraticBezierShape};

use super::music_glyphs::{self, flag_count};
use super::tab_view::{BarLayout, NoteMarks, Palette};
use crate::frontend::lib::practice::NoteKey;
use crate::shared::tab::model::{Harmonic, MasterBar, Score, ScoreTrack, TabBeat, TrackBar, TICKS_PER_QUARTER};

/// Distance between two staff lines.
pub const SPACE: f32 = 9.0;
pub const STAFF_HEIGHT: f32 = 4.0 * SPACE;
/// Half the width of a notehead.
const HEAD_RX: f32 = 0.62 * SPACE;
const HEAD_W: f32 = 2.0 * HEAD_RX;
/// Width of one column of accidentals in front of a chord.
const ACC_W: f32 = 1.15 * SPACE;
const CLEF_W: f32 = 3.0 * SPACE;
const KEY_ACC_W: f32 = 0.95 * SPACE;
const TIME_W: f32 = 2.2 * SPACE;
/// Guitar and bass music is written an octave above how it sounds.
const WRITTEN_OCTAVE: i32 = 12;
/// Staff position of the middle line (0 = bottom line, 8 = top line).
const MIDDLE: i32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clef {
    /// Treble clef with an 8 below (guitar).
    Treble,
    Bass,
    Percussion,
}

impl Clef {
    /// Bass clef for tracks whose highest string is at most D3 (4-6 string
    /// basses); extended-range guitars keep the treble clef.
    pub fn for_track(track: &ScoreTrack) -> Clef {
        if track.percussion {
            return Clef::Percussion;
        }
        let highest = track.tuning.iter().copied().max().unwrap_or(64) as i32 + track.capo;
        if highest <= 50 { Clef::Bass } else { Clef::Treble }
    }

    /// Diatonic step (`octave * 7 + letter`, C = 0) of the bottom line.
    fn bottom_line_step(self) -> i32 {
        match self {
            Clef::Bass => 2 * 7 + 4,             // G2
            Clef::Treble | Clef::Percussion => 4 * 7 + 2, // E4
        }
    }

    /// Staff positions of the key signature's accidentals, in the order
    /// they're written.
    fn key_positions(self, sharps: bool) -> [i32; 7] {
        let treble = if sharps { [8, 5, 9, 6, 3, 7, 4] } else { [4, 7, 3, 6, 2, 5, 1] };
        let shift = if self == Clef::Bass { 2 } else { 0 };
        treble.map(|p| p - shift)
    }
}

/// Pitch class of each natural letter, C D E F G A B.
const NATURAL_PC: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
/// Letters (C = 0) in the order a key signature adds sharps / flats.
const SHARP_ORDER: [usize; 7] = [3, 0, 4, 1, 5, 2, 6];
const FLAT_ORDER: [usize; 7] = [6, 2, 5, 1, 4, 0, 3];

/// Alteration of each letter (C = 0) in a key of `fifths` sharps (> 0) or
/// flats (< 0).
fn key_alters(fifths: i8) -> [i8; 7] {
    let mut alters = [0; 7];
    let n = (fifths.unsigned_abs() as usize).min(7);
    if fifths > 0 {
        SHARP_ORDER[..n].iter().for_each(|&l| alters[l] = 1);
    } else {
        FLAT_ORDER[..n].iter().for_each(|&l| alters[l] = -1);
    }
    alters
}

/// How a MIDI pitch is written in a key: `(diatonic step, alteration)`,
/// with step = `octave * 7 + letter` (C4 = 28). Notes of the key's scale
/// take its spelling, other naturals stay natural, and the rest are sharps
/// in sharp keys (and C) or flats in flat keys.
pub fn spell(midi: i32, fifths: i8) -> (i32, i8) {
    let pc = midi.rem_euclid(12);
    let alters = key_alters(fifths);
    let in_key = (0..7).find(|&l| (NATURAL_PC[l] + alters[l] as i32).rem_euclid(12) == pc).map(|l| (l, alters[l]));
    let natural = || (0..7).find(|&l| NATURAL_PC[l] == pc).map(|l| (l, 0));
    let chromatic = || {
        let (target, alter) = if fifths >= 0 { ((pc + 11) % 12, 1) } else { ((pc + 1) % 12, -1) };
        let letter = (0..7).find(|&l| NATURAL_PC[l] == target).unwrap_or(0);
        (letter, alter)
    };
    let (letter, alter) = in_key.or_else(natural).unwrap_or_else(chromatic);
    let octave = (midi - alter as i32 - NATURAL_PC[letter]).div_euclid(12) - 1;
    (octave * 7 + letter as i32, alter)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadKind {
    Normal,
    /// Dead notes and cymbals.
    Cross,
    /// Harmonics.
    Diamond,
}

/// Staff position and notehead of a General MIDI drum key.
fn drum_position(key: i32) -> (i32, HeadKind) {
    use HeadKind::*;
    match key {
        35 | 36 => (1, Normal),           // bass drum
        37 | 39 => (5, Cross),            // side stick, clap
        38 | 40 => (5, Normal),           // snare
        41 | 43 => (3, Normal),           // floor toms
        45 | 47 => (6, Normal),           // mid toms
        48 | 50 => (7, Normal),           // high toms
        42 | 46 => (9, Cross),            // hi-hat
        44 => (-1, Cross),                // pedal hi-hat
        49 | 52 | 55 | 57 => (10, Cross), // crash, china, splash
        51 | 53 | 59 => (8, Cross),       // ride
        _ => (4, Normal),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Head {
    /// Index into the beat's `notes`.
    pub note: usize,
    pub string: u8,
    /// Staff position: 0 = bottom line, 8 = top line, odd = spaces.
    pub pos: i32,
    pub kind: HeadKind,
    /// Accidental in front of the head (-1 flat, 0 natural, 1 sharp) and
    /// its column (0 = nearest the head).
    pub accidental: Option<(i8, u8)>,
    /// On the other side of the stem (one note of a second).
    pub flipped: bool,
    pub tie: bool,
    pub ghost: bool,
    pub staccato: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BeatNotation {
    /// Lowest position first; empty for rests.
    pub heads: Vec<Head>,
    pub stem_up: bool,
    /// Index into [`VoiceNotation::beams`].
    pub beam: Option<usize>,
}

impl BeatNotation {
    /// Room for the "(" of ghost notes, between accidentals and heads.
    fn paren_room(&self) -> f32 {
        if self.heads.iter().any(|h| h.ghost) { SPACE * 0.6 } else { 0.0 }
    }

    /// Room needed left of the beat's position for accidentals and heads
    /// pushed left of a down stem.
    fn left_room(&self) -> f32 {
        let columns = self.heads.iter().filter_map(|h| h.accidental.map(|(_, c)| c as f32 + 1.0)).fold(0.0, f32::max);
        let pushed = !self.stem_up && self.heads.iter().any(|h| h.flipped);
        columns * ACC_W + if pushed { HEAD_W } else { 0.0 } + self.paren_room()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct VoiceNotation {
    pub beats: Vec<BeatNotation>,
    /// Beamed runs of beats (two or more).
    pub beams: Vec<Range<usize>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BarNotation {
    pub key_fifths: i8,
    /// The key of the bar before, when it changes here.
    pub key_change_from: Option<i8>,
    /// First bar, or the time signature changes here.
    pub show_time: bool,
    pub numerator: u32,
    pub denominator: u32,
    pub voices: Vec<VoiceNotation>,
    /// More than one voice has notes: voice 0 stems up, the others down.
    pub multi_voice: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Notation {
    pub clef: Clef,
    /// One per score bar.
    pub bars: Vec<BarNotation>,
    /// Lowest and highest staff position of any note.
    pub lowest: i32,
    pub highest: i32,
}

/// What a bar draws before its first note.
struct Lead {
    clef: bool,
    /// `(position, alteration)` of each accidental: cancelling naturals
    /// first, then the key.
    key: Vec<(i32, i8)>,
    time: bool,
}

impl Notation {
    fn lead_items(&self, bar: usize, row_start: bool) -> Lead {
        let b = &self.bars[bar];
        let mut key = Vec::new();
        if self.clef != Clef::Percussion {
            if !row_start && let Some(from) = b.key_change_from {
                // Naturals for the old key's accidentals the new one drops.
                let new = key_alters(b.key_fifths);
                let order = if from > 0 { SHARP_ORDER } else { FLAT_ORDER };
                let positions = self.clef.key_positions(from > 0);
                for i in 0..(from.unsigned_abs() as usize).min(7) {
                    if new[order[i]] == 0 {
                        key.push((positions[i], 0));
                    }
                }
            }
            if row_start || b.key_change_from.is_some() {
                let positions = self.clef.key_positions(b.key_fifths > 0);
                let alter = b.key_fifths.signum();
                key.extend(positions.iter().take((b.key_fifths.unsigned_abs() as usize).min(7)).map(|&p| (p, alter)));
            }
        }
        Lead { clef: row_start, key, time: b.show_time }
    }

    /// Width a bar needs before its first note for the clef (at the start
    /// of a row), key and time signature.
    pub fn lead(&self, bar: usize, row_start: bool) -> f32 {
        let items = self.lead_items(bar, row_start);
        let width = if items.clef { CLEF_W } else { 0.0 }
            + items.key.len() as f32 * KEY_ACC_W
            + if items.time { TIME_W } else { 0.0 };
        if width > 0.0 { width + SPACE } else { 0.0 }
    }

    /// Room a main-voice beat needs to its left.
    pub fn beat_left_room(&self, bar: usize, beat: usize) -> f32 {
        self.bars[bar].voices.first().and_then(|v| v.beats.get(beat)).map_or(0.0, BeatNotation::left_room)
    }

    /// Space above the top line for ledger lines and stems.
    pub fn room_above(&self) -> f32 {
        ((self.highest - 8).clamp(0, 14) as f32 + 3.0) * SPACE / 2.0
    }

    /// Space above the top line that up stems and their beams can reach
    /// (a stem is 3.5 spaces, and a beam may slope up by one more).
    pub fn stem_room_above(&self) -> f32 {
        ((self.highest - 1).clamp(0, 20) as f32) * SPACE / 2.0 + 1.5 * SPACE
    }

    /// Space below the bottom line for ledger lines, stems and tuplets.
    pub fn room_below(&self) -> f32 {
        ((-self.lowest).clamp(0, 14) as f32 + 4.0) * SPACE / 2.0
    }
}

/// Beam unit: dotted quarters in 6/8, 9/8 and 12/8, quarters otherwise.
pub(super) fn beam_unit(master: &MasterBar) -> i64 {
    if master.denominator == 8 && master.numerator.is_multiple_of(3) {
        TICKS_PER_QUARTER * 3 / 2
    } else {
        TICKS_PER_QUARTER
    }
}

/// Beamed runs (two or more beats) of eighths or shorter inside one beam
/// unit; rests break them.
pub(super) fn beam_groups(beats: &[TabBeat], unit: i64) -> Vec<Range<usize>> {
    let beamable = |b: &TabBeat| !b.is_rest() && flag_count(b.value) > 0;
    let mut beams = Vec::new();
    let mut i = 0;
    while i < beats.len() {
        let mut end = i + 1;
        if beamable(&beats[i]) {
            let group = beats[i].start / unit;
            while end < beats.len() && beamable(&beats[end]) && beats[end].start / unit == group {
                end += 1;
            }
            if end - i >= 2 {
                beams.push(i..end);
            }
        }
        i = end;
    }
    beams
}

/// A stem is up when the note farthest from the middle line is below it.
fn stem_up_for(lowest: i32, highest: i32) -> bool {
    MIDDLE - lowest > highest - MIDDLE
}

/// Works out heads, accidentals, stems and beams for every bar of `track`.
pub fn prepare(score: &Score, track: &ScoreTrack) -> Notation {
    let clef = Clef::for_track(track);
    let mut bars = Vec::with_capacity(score.bars.len());
    let (mut lowest, mut highest) = (i32::MAX, i32::MIN);
    let mut prev: Option<&MasterBar> = None;
    for (i, master) in score.bars.iter().enumerate() {
        let key = if clef == Clef::Percussion { 0 } else { master.key_fifths.clamp(-7, 7) };
        let prev_key = prev.map(|p| if clef == Clef::Percussion { 0 } else { p.key_fifths.clamp(-7, 7) });
        let source: &[Vec<TabBeat>] = track.bars.get(i).map(|b| b.voices.as_slice()).unwrap_or(&[]);
        let multi_voice = source.iter().filter(|v| v.iter().any(|b| !b.is_rest())).count() > 1;
        let voices: Vec<VoiceNotation> = source
            .iter()
            .enumerate()
            .map(|(v, beats)| {
                let forced = if clef == Clef::Percussion {
                    Some(true)
                } else {
                    multi_voice.then_some(v == 0)
                };
                prepare_voice(beats, track, clef, key, beam_unit(master), forced)
            })
            .collect();
        for head in voices.iter().flat_map(|v| &v.beats).flat_map(|b| &b.heads) {
            lowest = lowest.min(head.pos);
            highest = highest.max(head.pos);
        }
        bars.push(BarNotation {
            key_fifths: key,
            key_change_from: prev_key.filter(|&k| k != key),
            show_time: prev.is_none_or(|p| (p.numerator, p.denominator) != (master.numerator, master.denominator)),
            numerator: master.numerator,
            denominator: master.denominator,
            voices,
            multi_voice,
        });
        prev = Some(master);
    }
    if lowest > highest {
        (lowest, highest) = (0, 8);
    }
    Notation { clef, bars, lowest, highest }
}

fn prepare_voice(
    beats: &[TabBeat],
    track: &ScoreTrack,
    clef: Clef,
    key: i8,
    unit: i64,
    forced_up: Option<bool>,
) -> VoiceNotation {
    let alters = key_alters(key);
    // Alteration currently in force on each diatonic step (resets each bar).
    let mut in_force: HashMap<i32, i8> = HashMap::new();
    let mut out: Vec<BeatNotation> = beats
        .iter()
        .map(|beat| {
            let mut heads: Vec<Head> = beat
                .notes
                .iter()
                .enumerate()
                .map(|(index, note)| {
                    let (pos, kind, accidental) = if clef == Clef::Percussion {
                        let (pos, kind) = drum_position(note.fret as i32);
                        (pos, kind, None)
                    } else {
                        let string = (note.string as usize).clamp(1, track.string_count());
                        let open = track.tuning.get(string - 1).copied().unwrap_or(40) as i32;
                        let midi = open + track.capo + note.semitones() + WRITTEN_OCTAVE;
                        let (step, alter) = spell(midi, key);
                        let current = in_force.get(&step).copied().unwrap_or(alters[step.rem_euclid(7) as usize]);
                        in_force.insert(step, alter);
                        // A tied note keeps the accidental of the note it continues.
                        let accidental = (alter != current && !note.tie).then_some((alter, 0));
                        let kind = if note.dead {
                            HeadKind::Cross
                        } else if note.harmonic.is_some_and(|h| h != Harmonic::Pinch) {
                            // Pinch harmonics are written as the fretted
                            // note with "P.H." over it.
                            HeadKind::Diamond
                        } else {
                            HeadKind::Normal
                        };
                        (step - clef.bottom_line_step(), kind, accidental)
                    };
                    Head {
                        note: index,
                        string: note.string,
                        pos,
                        kind,
                        accidental,
                        flipped: false,
                        tie: note.tie,
                        ghost: note.ghost,
                        staccato: note.staccato,
                    }
                })
                .collect();
            heads.sort_by_key(|h| h.pos);
            BeatNotation { heads, stem_up: true, beam: None }
        })
        .collect();

    let beams = beam_groups(beats, unit);
    for (index, range) in beams.iter().enumerate() {
        out[range.clone()].iter_mut().for_each(|b| b.beam = Some(index));
    }

    // Stem directions, per beam group or per beat.
    let extremes = |heads: &[Head]| heads.first().map(|f| (f.pos, heads.last().map_or(f.pos, |l| l.pos)));
    for range in &beams {
        let (lo, hi) = out[range.clone()]
            .iter()
            .filter_map(|b| extremes(&b.heads))
            .fold((i32::MAX, i32::MIN), |(lo, hi), (l, h)| (lo.min(l), hi.max(h)));
        let up = forced_up.unwrap_or_else(|| stem_up_for(lo, hi));
        out[range.clone()].iter_mut().for_each(|b| b.stem_up = up);
    }
    for beat in out.iter_mut().filter(|b| b.beam.is_none()) {
        if let Some((lo, hi)) = extremes(&beat.heads) {
            beat.stem_up = forced_up.unwrap_or_else(|| stem_up_for(lo, hi));
        }
    }
    for beat in &mut out {
        arrange_heads(&mut beat.heads, beat.stem_up);
    }
    VoiceNotation { beats: out, beams }
}

/// Puts one note of each second on the other side of the stem and spreads
/// accidentals over columns so they don't overlap.
fn arrange_heads(heads: &mut [Head], stem_up: bool) {
    let mut last: Option<(i32, bool)> = None;
    let mut flip = |h: &mut Head| {
        h.flipped = matches!(last, Some((p, false)) if (h.pos - p).abs() == 1);
        last = Some((h.pos, h.flipped));
    };
    if stem_up {
        heads.iter_mut().for_each(&mut flip);
    } else {
        heads.iter_mut().rev().for_each(&mut flip);
    }
    let mut placed: Vec<(i32, u8)> = Vec::new();
    for head in heads.iter_mut().rev() {
        if let Some((alter, _)) = head.accidental {
            let column = (0..u8::MAX)
                .find(|c| !placed.iter().any(|(p, pc)| pc == c && (p - head.pos).abs() < 6))
                .unwrap_or(0);
            head.accidental = Some((alter, column));
            placed.push((head.pos, column));
        }
    }
}

/// Last notehead drawn per `(voice, string)` in the current row, for ties.
pub type TieState = HashMap<(usize, u8), Pos2>;

/// One bar of notation, ready to paint.
pub(super) struct BarPaint<'a> {
    pub painter: &'a egui::Painter,
    pub palette: &'a Palette,
    pub notation: &'a Notation,
    pub layout: &'a BarLayout,
    pub master: &'a MasterBar,
    pub track_bar: Option<&'a TrackBar>,
    /// Left edge of the bar and top line of the staff.
    pub x: f32,
    pub top: f32,
    pub row_start: bool,
    pub marks: Option<&'a NoteMarks>,
}

impl BarPaint<'_> {
    /// Screen y of a staff position.
    fn y(&self, pos: f32) -> f32 {
        self.top + STAFF_HEIGHT - pos * SPACE / 2.0
    }
}

pub(super) fn paint_bar(p: &BarPaint, ties: &mut TieState) {
    let painter = p.painter;
    let palette = p.palette;
    let bar = &p.notation.bars[p.layout.bar];
    let (x, top, bottom) = (p.x, p.top, p.top + STAFF_HEIGHT);
    let line = Stroke::new(1.0_f32, palette.line);
    painter.line_segment([pos2(x, top), pos2(x, bottom)], line);
    if p.master.repeat_open {
        painter.line_segment([pos2(x + 3.0, top), pos2(x + 3.0, bottom)], Stroke::new(3.0_f32, palette.text));
        painter.circle_filled(pos2(x + 8.0, p.y(5.0)), 1.8, palette.text);
        painter.circle_filled(pos2(x + 8.0, p.y(3.0)), 1.8, palette.text);
    }
    if p.master.repeat_jumps > 0 {
        let rx = x + p.layout.width - 3.0;
        painter.line_segment([pos2(rx, top), pos2(rx, bottom)], Stroke::new(3.0_f32, palette.text));
        painter.circle_filled(pos2(rx - 5.0, p.y(5.0)), 1.8, palette.text);
        painter.circle_filled(pos2(rx - 5.0, p.y(3.0)), 1.8, palette.text);
    }

    // Clef, key and time signature.
    let lead = p.notation.lead_items(p.layout.bar, p.row_start);
    let mut lx = x + SPACE * 0.6;
    if lead.clef {
        paint_clef(p, p.notation.clef, lx);
        lx += CLEF_W;
    }
    for (pos, alter) in &lead.key {
        paint_accidental(painter, *alter, pos2(lx + KEY_ACC_W / 2.0, p.y(*pos as f32)), palette.text);
        lx += KEY_ACC_W;
    }
    if lead.time {
        let font = FontId::proportional(SPACE * 2.2);
        let cx = lx + TIME_W / 2.0;
        for (text, pos) in [(bar.numerator.to_string(), 6.0), (bar.denominator.to_string(), 2.0)] {
            for dx in [-0.4, 0.4] {
                painter.text(pos2(cx + dx, p.y(pos)), Align2::CENTER_CENTER, &text, font.clone(), palette.text);
            }
        }
    }

    let Some(track_bar) = p.track_bar else { return };
    for (v, (beats, voice)) in track_bar.voices.iter().zip(&bar.voices).enumerate() {
        let base = if v == 0 { palette.text } else { palette.dim };
        let xs: Vec<f32> = beats.iter().map(|b| x + p.layout.tick_x(b.start as f64)).collect();
        // Screen y where each beat's stem ends (for tuplet numbers).
        let mut stem_ends: Vec<Option<f32>> = vec![None; beats.len()];
        for (b, (beat, nb)) in beats.iter().zip(&voice.beats).enumerate() {
            let bx = xs[b];
            if nb.heads.is_empty() {
                if v == 0 {
                    let shift = if bar.multi_voice { 2.0 } else { 0.0 };
                    paint_rest(p, beat, bx, shift, base);
                }
                continue;
            }
            paint_heads(p, v, b, beat, nb, bx, base, ties);
            if nb.beam.is_none() && beat.value >= 2 {
                stem_ends[b] = Some(paint_stem(p, beat, nb, bx, base));
            }
        }
        for range in &voice.beams {
            paint_beam_group(p, beats, voice, range.clone(), &xs, base, &mut stem_ends);
        }
        paint_tuplets(p, beats, voice, &xs, &stem_ends, base);
    }
}

fn head_center(bx: f32, stem_up: bool, flipped: bool) -> f32 {
    match (flipped, stem_up) {
        (false, _) => bx,
        (true, true) => bx + HEAD_W - 1.0,
        (true, false) => bx - HEAD_W + 1.0,
    }
}

fn stem_x(bx: f32, stem_up: bool) -> f32 {
    if stem_up { bx + HEAD_RX - 0.6 } else { bx - HEAD_RX + 0.6 }
}

#[allow(clippy::too_many_arguments)]
fn paint_heads(
    p: &BarPaint,
    voice: usize,
    beat_index: usize,
    beat: &TabBeat,
    nb: &BeatNotation,
    bx: f32,
    base: Color32,
    ties: &mut TieState,
) {
    let painter = p.painter;
    let hollow = beat.value <= 2;
    let pushed_left = !nb.stem_up && nb.heads.iter().any(|h| h.flipped);
    let left_edge = bx - HEAD_RX - if pushed_left { HEAD_W } else { 0.0 } - nb.paren_room();
    let right_edge = nb
        .heads
        .iter()
        .map(|h| head_center(bx, nb.stem_up, h.flipped) + HEAD_RX)
        .fold(bx + HEAD_RX, f32::max);
    let ledger = Stroke::new(1.0_f32, p.palette.line);
    for head in &nb.heads {
        let key = NoteKey { bar: p.layout.bar, voice: voice as u8, beat: beat_index as u16, note: head.note as u8 };
        let color = match p.marks.and_then(|m| m.get(&key)) {
            Some(true) => p.palette.hit,
            Some(false) => p.palette.miss,
            None => base,
        };
        let hx = head_center(bx, nb.stem_up, head.flipped);
        let hy = p.y(head.pos as f32);
        let reach = HEAD_RX + SPACE * 0.4;
        let mut ledger_pos = if head.pos < 0 { -2 } else { 10 };
        while (head.pos < 0 && ledger_pos >= head.pos) || (head.pos > 8 && ledger_pos <= head.pos) {
            let ly = p.y(ledger_pos as f32);
            painter.line_segment([pos2(hx - reach, ly), pos2(hx + reach, ly)], ledger);
            ledger_pos += if head.pos < 0 { -2 } else { 2 };
        }
        paint_notehead(painter, head.kind, pos2(hx, hy), hollow, beat.value <= 1, color);
        if let Some((alter, column)) = head.accidental {
            let ax = left_edge - SPACE * 0.25 - ACC_W * (column as f32 + 0.5);
            paint_accidental(painter, alter, pos2(ax, hy), color);
        }
        if beat.dotted {
            let dy = if head.pos.rem_euclid(2) == 0 { p.y(head.pos as f32 + 1.0) } else { hy };
            painter.circle_filled(pos2(right_edge + SPACE * 0.45, dy), 1.4, color);
        }
        if head.ghost {
            let font = FontId::proportional(SPACE * 1.5);
            painter.text(pos2(hx - HEAD_RX - 1.0, hy), Align2::RIGHT_CENTER, "(", font.clone(), color);
            painter.text(pos2(hx + HEAD_RX + 1.0, hy), Align2::LEFT_CENTER, ")", font, color);
        }
        if head.staccato {
            let sy = if nb.stem_up { hy + SPACE } else { hy - SPACE };
            painter.circle_filled(pos2(hx, sy), 1.3, color);
        }
        let center = pos2(hx, hy);
        if head.tie {
            // Ties curve away from the stem.
            let side = if nb.stem_up { 1.0 } else { -1.0 };
            let from = ties.get(&(voice, head.string)).copied()
                // Tied from the row before: a short arc from after the clef.
                .unwrap_or(pos2((hx - 2.8 * SPACE).max(p.x + p.layout.lead - HEAD_RX), hy));
            let a = pos2(from.x + HEAD_RX, from.y + side * SPACE * 0.45);
            let b = pos2(hx - HEAD_RX, hy + side * SPACE * 0.45);
            let control = pos2((a.x + b.x) / 2.0, (a.y + b.y) / 2.0 + side * SPACE * 0.8);
            painter.add(QuadraticBezierShape::from_points_stroke(
                [a, control, b],
                false,
                Color32::TRANSPARENT,
                Stroke::new(1.2_f32, color),
            ));
        }
        ties.insert((voice, head.string), center);
    }
}

/// Stem (and flags) of a beat outside a beam. Returns where the stem ends.
fn paint_stem(p: &BarPaint, beat: &TabBeat, nb: &BeatNotation, bx: f32, color: Color32) -> f32 {
    let (lo, hi) = (nb.heads[0].pos, nb.heads[nb.heads.len() - 1].pos);
    let flags = flag_count(beat.value);
    let extra = flags.saturating_sub(2) as i32 * 2;
    let (start, end) = if nb.stem_up {
        (p.y(lo as f32), p.y((hi + 7 + extra).max(MIDDLE) as f32))
    } else {
        (p.y(hi as f32), p.y((lo - 7 - extra).min(MIDDLE) as f32))
    };
    let sx = stem_x(bx, nb.stem_up);
    let stroke = Stroke::new(1.1_f32, color);
    p.painter.line_segment([pos2(sx, start), pos2(sx, end)], stroke);
    music_glyphs::paint_flags(p.painter, pos2(sx + 0.55, end), flags, nb.stem_up, SPACE, color);
    end
}

#[allow(clippy::too_many_arguments)]
fn paint_beam_group(
    p: &BarPaint,
    beats: &[TabBeat],
    voice: &VoiceNotation,
    range: Range<usize>,
    xs: &[f32],
    color: Color32,
    stem_ends: &mut [Option<f32>],
) {
    let up = voice.beats[range.start].stem_up;
    let items: Vec<(usize, f32, f32, f32)> = range
        .clone()
        .filter_map(|i| {
            let heads = &voice.beats[i].heads;
            let (lo, hi) = (heads.first()?.pos, heads.last()?.pos);
            let sx = stem_x(xs[i], up);
            let (start, natural) = if up {
                (p.y(lo as f32), p.y((hi + 7).max(MIDDLE) as f32))
            } else {
                (p.y(hi as f32), p.y((lo - 7).min(MIDDLE) as f32))
            };
            Some((i, sx, start, natural))
        })
        .collect();
    let (Some(first), Some(last)) = (items.first(), items.last()) else { return };
    let dx = (last.1 - first.1).max(1.0);
    let rise = (last.3 - first.3).clamp(-SPACE, SPACE);
    let slope_y = |sx: f32| first.3 + rise * (sx - first.1) / dx;
    // Move the beam so no stem is shorter than its natural length.
    let gaps = items.iter().map(|it| it.3 - slope_y(it.1));
    let shift = if up { gaps.fold(0.0, f32::min) } else { gaps.fold(0.0, f32::max) };
    let beam_y = |sx: f32| slope_y(sx) + shift;

    let stroke = Stroke::new(1.1_f32, color);
    for &(i, sx, start, _) in &items {
        let end = beam_y(sx);
        p.painter.line_segment([pos2(sx, start), pos2(sx, end)], stroke);
        stem_ends[i] = Some(end);
    }
    let thickness = SPACE * 0.45;
    let toward_notes = if up { 1.0 } else { -1.0 };
    let quad = |x0: f32, x1: f32, level: usize| {
        let off = toward_notes * level as f32 * SPACE * 0.75;
        let (y0, y1) = (beam_y(x0) + off, beam_y(x1) + off);
        Shape::convex_polygon(
            vec![
                pos2(x0, y0),
                pos2(x1, y1),
                pos2(x1, y1 + toward_notes * thickness),
                pos2(x0, y0 + toward_notes * thickness),
            ],
            color,
            Stroke::NONE,
        )
    };
    p.painter.add(quad(first.1 - 0.5, last.1 + 0.5, 0));
    let levels: Vec<usize> = items.iter().map(|it| flag_count(beats[it.0].value)).collect();
    let deepest = levels.iter().copied().max().unwrap_or(1);
    for level in 1..deepest {
        for (k, item) in items.iter().enumerate() {
            if levels[k] <= level {
                continue;
            }
            let next = items.get(k + 1).filter(|_| levels[k + 1] > level);
            let prev_has = k > 0 && levels[k - 1] > level;
            if let Some(next) = next {
                p.painter.add(quad(item.1 - 0.5, next.1 + 0.5, level));
            } else if !prev_has {
                // A lone shorter note gets a stub, pointing into the group.
                let stub = SPACE * 1.1;
                let (x0, x1) = if k + 1 == items.len() { (item.1 - stub, item.1) } else { (item.1, item.1 + stub) };
                p.painter.add(quad(x0, x1, level));
            }
        }
    }
}

fn paint_tuplets(
    p: &BarPaint,
    beats: &[TabBeat],
    voice: &VoiceNotation,
    xs: &[f32],
    stem_ends: &[Option<f32>],
    color: Color32,
) {
    let font = FontId::proportional(SPACE * 1.2);
    let mut i = 0;
    while i < beats.len() {
        let Some(n) = beats[i].tuplet.filter(|n| *n > 1) else {
            i += 1;
            continue;
        };
        let end = (i..beats.len())
            .take(n as usize)
            .take_while(|&k| beats[k].tuplet == Some(n))
            .last()
            .unwrap_or(i);
        let up = voice.beats[i..=end].iter().find(|b| !b.heads.is_empty()).is_none_or(|b| b.stem_up);
        let ends = stem_ends[i..=end].iter().flatten().copied();
        let (y, align) = if up {
            (ends.fold(p.y(9.0), f32::min) - 2.0, Align2::CENTER_BOTTOM)
        } else {
            (ends.fold(p.y(-1.0), f32::max) + 2.0, Align2::CENTER_TOP)
        };
        let cx = (xs[i] + xs[end]) / 2.0 + if up { HEAD_RX } else { -HEAD_RX };
        p.painter.text(pos2(cx, y), align, n.to_string(), font.clone(), color);
        i = end + 1;
    }
}

/// Points of an ellipse of radii `rx`, `ry` tilted by `angle` radians.
fn ellipse_points(center: Pos2, rx: f32, ry: f32, angle: f32) -> Vec<Pos2> {
    let (sin, cos) = angle.sin_cos();
    (0..20)
        .map(|i| {
            let t = i as f32 / 20.0 * std::f32::consts::TAU;
            let (x, y) = (rx * t.cos(), ry * t.sin());
            center + vec2(x * cos - y * sin, x * sin + y * cos)
        })
        .collect()
}

fn paint_notehead(painter: &egui::Painter, kind: HeadKind, c: Pos2, hollow: bool, whole: bool, color: Color32) {
    match kind {
        HeadKind::Normal if whole => {
            painter.add(Shape::closed_line(ellipse_points(c, HEAD_RX * 1.15, SPACE * 0.42, 0.0), Stroke::new(1.8_f32, color)));
        }
        HeadKind::Normal if hollow => {
            painter.add(Shape::closed_line(ellipse_points(c, HEAD_RX * 0.95, SPACE * 0.36, -0.35), Stroke::new(1.5_f32, color)));
        }
        HeadKind::Normal => {
            painter.add(Shape::convex_polygon(ellipse_points(c, HEAD_RX, SPACE * 0.42, -0.35), color, Stroke::NONE));
        }
        HeadKind::Cross => {
            let (rx, ry) = (HEAD_RX * 0.8, SPACE * 0.45);
            let stroke = Stroke::new(1.4_f32, color);
            painter.line_segment([c + vec2(-rx, -ry), c + vec2(rx, ry)], stroke);
            painter.line_segment([c + vec2(-rx, ry), c + vec2(rx, -ry)], stroke);
        }
        HeadKind::Diamond => {
            let (rx, ry) = (HEAD_RX * 0.9, SPACE * 0.5);
            let points = vec![c + vec2(-rx, 0.0), c + vec2(0.0, -ry), c + vec2(rx, 0.0), c + vec2(0.0, ry)];
            if hollow {
                painter.add(Shape::closed_line(points, Stroke::new(1.3_f32, color)));
            } else {
                painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
            }
        }
    }
}

/// Sharp (1), flat (-1) or natural (0) centred on `c`.
fn paint_accidental(painter: &egui::Painter, alter: i8, c: Pos2, color: Color32) {
    let s = SPACE;
    let thin = Stroke::new(1.0_f32, color);
    let thick = Stroke::new(2.0_f32, color);
    match alter {
        1 => {
            painter.line_segment([c + vec2(-0.2 * s, -1.2 * s), c + vec2(-0.2 * s, 1.35 * s)], thin);
            painter.line_segment([c + vec2(0.2 * s, -1.35 * s), c + vec2(0.2 * s, 1.2 * s)], thin);
            painter.line_segment([c + vec2(-0.5 * s, -0.25 * s), c + vec2(0.5 * s, -0.55 * s)], thick);
            painter.line_segment([c + vec2(-0.5 * s, 0.55 * s), c + vec2(0.5 * s, 0.25 * s)], thick);
        }
        -1 => {
            let x = c.x - 0.3 * s;
            painter.line_segment([pos2(x, c.y - 1.7 * s), pos2(x, c.y + 0.5 * s)], Stroke::new(1.1_f32, color));
            painter.add(CubicBezierShape::from_points_stroke(
                [
                    pos2(x, c.y - 0.05 * s),
                    pos2(x + 0.75 * s, c.y - 0.6 * s),
                    pos2(x + 0.85 * s, c.y + 0.05 * s),
                    pos2(x, c.y + 0.5 * s),
                ],
                false,
                Color32::TRANSPARENT,
                Stroke::new(1.6_f32, color),
            ));
        }
        _ => {
            painter.line_segment([c + vec2(-0.28 * s, -1.2 * s), c + vec2(-0.28 * s, 0.55 * s)], thin);
            painter.line_segment([c + vec2(0.28 * s, -0.55 * s), c + vec2(0.28 * s, 1.2 * s)], thin);
            painter.line_segment([c + vec2(-0.28 * s, -0.25 * s), c + vec2(0.28 * s, -0.45 * s)], thick);
            painter.line_segment([c + vec2(-0.28 * s, 0.45 * s), c + vec2(0.28 * s, 0.25 * s)], thick);
        }
    }
}

/// A smooth stroke through `points` (Catmull-Rom), each segment as thick
/// as the average of its ends' widths.
fn paint_curve(painter: &egui::Painter, points: &[(Pos2, f32)], color: Color32) {
    let n = points.len();
    for i in 0..n.saturating_sub(1) {
        let p0 = points[i.saturating_sub(1)].0;
        let (p1, w1) = points[i];
        let (p2, w2) = points[i + 1];
        let p3 = points[(i + 2).min(n - 1)].0;
        painter.add(CubicBezierShape::from_points_stroke(
            [p1, p1 + (p2 - p0) / 6.0, p2 - (p3 - p1) / 6.0, p2],
            false,
            Color32::TRANSPARENT,
            Stroke::new((w1 + w2) / 2.0, color),
        ));
    }
}

fn paint_clef(p: &BarPaint, clef: Clef, x: f32) {
    let painter = p.painter;
    let color = p.palette.text;
    let s = SPACE;
    match clef {
        Clef::Treble => {
            // Drawn as one stroke: the hook below the staff, up the spine
            // to the top loop, then around the G line into the curl.
            let (cx, gy) = (x + 1.2 * s, p.y(2.0));
            let pt = |u: f32, v: f32, w: f32| (pos2(cx + u * s, gy - v * s), w);
            let points = [
                pt(-0.45, -2.3, 2.6),
                pt(-0.2, -2.6, 2.0),
                pt(0.2, -2.35, 1.6),
                pt(0.3, -1.6, 1.6),
                pt(0.15, 0.2, 1.4),
                pt(0.0, 1.8, 1.4),
                pt(0.15, 3.1, 1.4),
                pt(0.5, 4.2, 1.2),
                pt(0.35, 4.55, 1.0),
                pt(-0.1, 4.0, 1.4),
                pt(-0.55, 3.0, 2.0),
                pt(-0.9, 1.9, 2.6),
                pt(-1.0, 0.6, 2.8),
                pt(-0.65, -0.6, 2.6),
                pt(0.15, -1.05, 2.0),
                pt(0.85, -0.6, 2.2),
                pt(0.85, 0.35, 2.4),
                pt(0.2, 0.85, 1.8),
                pt(-0.35, 0.45, 1.4),
                pt(-0.25, -0.1, 1.2),
            ];
            paint_curve(painter, &points, color);
            painter.circle_filled(points[0].0, s * 0.3, color);
            painter.text(pos2(cx - 0.2 * s, p.y(-4.8)), Align2::CENTER_CENTER, "8", FontId::proportional(s * 1.0), color);
        }
        Clef::Bass => {
            let (ox, fy) = (x + 0.2 * s, p.y(6.0));
            let pt = |u: f32, v: f32, w: f32| (pos2(ox + u * s, fy - v * s), w);
            let points = [
                pt(0.35, 0.0, 2.0),
                pt(0.5, 0.6, 2.0),
                pt(1.2, 0.95, 2.4),
                pt(1.95, 0.5, 2.8),
                pt(1.95, -0.55, 3.0),
                pt(1.3, -1.5, 2.4),
                pt(0.1, -2.5, 1.2),
            ];
            paint_curve(painter, &points, color);
            painter.circle_filled(points[0].0, s * 0.38, color);
            painter.circle_filled(pos2(ox + 2.6 * s, p.y(7.0)), s * 0.2, color);
            painter.circle_filled(pos2(ox + 2.6 * s, p.y(5.0)), s * 0.2, color);
        }
        Clef::Percussion => {
            for bx in [x + 0.6 * s, x + 1.4 * s] {
                painter.rect_filled(
                    egui::Rect::from_min_max(pos2(bx, p.y(6.0)), pos2(bx + 0.4 * s, p.y(2.0))),
                    0.0,
                    color,
                );
            }
        }
    }
}

fn paint_rest(p: &BarPaint, beat: &TabBeat, x: f32, shift: f32, color: Color32) {
    let y = |pos: f32| p.y(pos + shift);
    music_glyphs::paint_rest(p.painter, beat.value, pos2(x, y(4.0)), SPACE, color);
    if beat.dotted {
        p.painter.circle_filled(pos2(x + 1.0 * SPACE, y(5.0)), 1.4, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::tab::model::{TabNote, TrackBar};

    fn guitar() -> ScoreTrack {
        ScoreTrack { tuning: vec![64, 59, 55, 50, 45, 40], ..Default::default() }
    }

    fn beat(start: i64, value: u16, notes: Vec<TabNote>) -> TabBeat {
        let duration = TICKS_PER_QUARTER * 4 / value as i64;
        TabBeat { start, duration, value, notes, ..Default::default() }
    }

    fn note(string: u8, fret: i16) -> TabNote {
        TabNote { string, fret, velocity: 100, ..Default::default() }
    }

    fn score(track: &ScoreTrack, bars: Vec<(i8, Vec<TabBeat>)>) -> Score {
        let mut track = track.clone();
        track.bars = bars.iter().map(|(_, beats)| TrackBar { voices: vec![beats.clone()] }).collect();
        Score {
            bars: bars
                .iter()
                .map(|(key, _)| MasterBar { numerator: 4, denominator: 4, key_fifths: *key, ..Default::default() })
                .collect(),
            tracks: vec![track],
            ..Default::default()
        }
    }

    fn prep(track: &ScoreTrack, bars: Vec<(i8, Vec<TabBeat>)>) -> Notation {
        let s = score(track, bars);
        prepare(&s, &s.tracks[0])
    }
    fn heads(n: &Notation, bar: usize) -> Vec<Vec<(i32, Option<i8>)>> {
        n.bars[bar].voices[0]
            .beats
            .iter()
            .map(|b| b.heads.iter().map(|h| (h.pos, h.accidental.map(|a| a.0))).collect())
            .collect()
    }

    #[test]
    fn spelling_follows_the_key() {
        // C#4 / Db4 (61): sharp in C and G, flat in F.
        assert_eq!(spell(61, 0), (28, 1));
        assert_eq!(spell(61, -1), (29, -1));
        // Bb in F major is the key's own B flat.
        assert_eq!(spell(70, -1), (34, -1));
        // F natural in G major stays a natural F.
        assert_eq!(spell(65, 1), (31, 0));
        // Cb5 in Gb major and B#3 in C# major cross the octave number.
        assert_eq!(spell(71, -6), (5 * 7, -1));
        assert_eq!(spell(60, 7), (3 * 7 + 6, 1));
    }

    #[test]
    fn guitar_and_bass_sit_where_players_expect() {
        let track = guitar();
        // Open low E: below the third ledger line. Open high E: top space.
        let n = prep(&track, vec![(0, vec![beat(0, 1, vec![note(6, 0), note(1, 0)])])]);
        assert_eq!(n.clef, Clef::Treble);
        assert_eq!(heads(&n, 0)[0], vec![(-7, None), (7, None)]);
        let bass = ScoreTrack { tuning: vec![43, 38, 33, 28], ..Default::default() };
        let n = prep(&bass, vec![(0, vec![beat(0, 1, vec![note(4, 0)])])]);
        assert_eq!(n.clef, Clef::Bass);
        // Bass open E: first ledger line below the bass staff.
        assert_eq!(heads(&n, 0)[0], vec![(-2, None)]);
    }

    #[test]
    fn accidentals_last_until_the_bar_line() {
        let track = guitar();
        // String 4 fret 4 sounds F#3, written F#4; fret 3 is F.
        let fsharp = || note(4, 4);
        let f = || note(4, 3);
        let bar = vec![
            beat(0, 4, vec![fsharp()]),
            beat(960, 4, vec![fsharp()]),
            beat(1920, 4, vec![f()]),
            beat(2880, 4, vec![fsharp()]),
        ];
        let n = prep(&track, vec![(0, bar.clone()), (0, vec![beat(0, 1, vec![fsharp()])])]);
        let accidentals: Vec<Option<i8>> = heads(&n, 0).iter().map(|b| b[0].1).collect();
        assert_eq!(accidentals, vec![Some(1), None, Some(0), Some(1)]);
        assert_eq!(heads(&n, 1)[0][0].1, Some(1), "a new bar starts over");
        // In G major the same bar needs only the natural and the sharp after it.
        let n = prep(&track, vec![(1, bar)]);
        let accidentals: Vec<Option<i8>> = heads(&n, 0).iter().map(|b| b[0].1).collect();
        assert_eq!(accidentals, vec![None, None, Some(0), Some(1)]);
    }

    #[test]
    fn eighths_beam_per_beat_and_rests_break_beams() {
        let track = guitar();
        let e = |i: i64| beat(i * 480, 8, vec![note(3, 2)]);
        let mut bar: Vec<TabBeat> = (0..8).map(e).collect();
        bar[5].notes.clear();
        let n = prep(&track, vec![(0, bar)]);
        assert_eq!(n.bars[0].voices[0].beams, vec![0..2, 2..4, 6..8]);
        assert_eq!(n.bars[0].voices[0].beats[4].beam, None);
    }

    #[test]
    fn stems_point_away_from_the_far_note_and_seconds_split() {
        let track = guitar();
        // High A (string 1 fret 5, written A5 = position 10) stems down,
        // low E stems up.
        let n = prep(&track, vec![(0, vec![beat(0, 2, vec![note(1, 5)]), beat(1920, 2, vec![note(6, 0)])])]);
        let beats = &n.bars[0].voices[0].beats;
        assert!(!beats[0].stem_up);
        assert!(beats[1].stem_up);
        // G and A a second apart (string 3 open, string 4 fret 7).
        let n = prep(&track, vec![(0, vec![beat(0, 4, vec![note(3, 0), note(4, 7)])])]);
        let heads = &n.bars[0].voices[0].beats[0].heads;
        assert_eq!(heads.iter().map(|h| h.pos).collect::<Vec<_>>(), vec![2, 3]);
        assert_eq!(heads.iter().map(|h| h.flipped).collect::<Vec<_>>(), vec![false, true]);
    }

    #[test]
    fn leads_make_room_for_clef_key_and_time_changes() {
        let track = guitar();
        let q = || vec![beat(0, 1, vec![note(1, 0)])];
        let mut s = score(&track, vec![(2, q()), (2, q()), (-1, q())]);
        s.bars[1].numerator = 3;
        s.bars[2].numerator = 3;
        let n = prepare(&s, &s.tracks[0]);
        assert!(n.bars[0].show_time && n.bars[1].show_time && !n.bars[2].show_time);
        assert_eq!(n.bars[2].key_change_from, Some(2));
        // Row start: clef, two sharps, time signature.
        assert_eq!(n.lead(0, true), CLEF_W + 2.0 * KEY_ACC_W + TIME_W + SPACE);
        // Mid-row 3/4: only the time signature.
        assert_eq!(n.lead(1, false), TIME_W + SPACE);
        // D major to F major: two naturals, then the flat.
        let items = n.lead_items(2, false);
        assert_eq!(items.key.iter().map(|k| k.1).collect::<Vec<_>>(), vec![0, 0, -1]);
        assert_eq!(n.lead(2, false), 3.0 * KEY_ACC_W + SPACE);
    }

    #[test]
    fn drums_use_kit_positions() {
        let kit = ScoreTrack { tuning: vec![0; 6], percussion: true, ..Default::default() };
        let hit = |key: i16| TabNote { string: 1, fret: key, ..Default::default() };
        let n = prep(&kit, vec![(3, vec![beat(0, 4, vec![hit(36), hit(38), hit(42)])])]);
        assert_eq!(n.clef, Clef::Percussion);
        let heads = &n.bars[0].voices[0].beats[0].heads;
        assert_eq!(heads.iter().map(|h| (h.pos, h.kind)).collect::<Vec<_>>(), vec![
            (1, HeadKind::Normal),
            (5, HeadKind::Normal),
            (9, HeadKind::Cross)
        ]);
        assert!(n.lead_items(0, true).key.is_empty(), "no key signature on a drum staff");
    }
}
