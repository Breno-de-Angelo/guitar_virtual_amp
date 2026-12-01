//! In-memory edits of the main tablature voice. Bind one history to one score;
//! start a fresh history when opening a different score or accepting a save.
//! Neither history nor the clipboard retains a score, audio, or master bar.

use std::collections::{BTreeMap, VecDeque, btree_map::Entry};

use super::model::{
    Bend, Harmonic, MasterBar, Score, ScoreTrack, SlideOut, TICKS_PER_QUARTER, TabBeat, TabNote,
};
use crate::shared::i18n::tr;
use crate::trf;

/// The GP5 reader clamps frets outside this range on reload. This is a file
/// limit, not an assumption about the number of frets on a player's guitar.
pub const MAX_FRET: i16 = 99;
const MAX_STRINGS: usize = 7;
const MAX_BEATS: usize = 256; // guitarpro's GP5 reader skips longer voices.
const HISTORY_LIMIT: usize = 128;
const INSERT_VELOCITY: u8 = 95; // GP's forte, exactly representable on disk.
const BASE_VALUES: [u16; 8] = [1, 2, 4, 8, 16, 32, 64, 128];

/// An existing main-voice beat. Indices are zero-based except for `string`
/// (1 = highest); the selected string does not have to contain a note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub track: usize,
    pub bar: usize,
    pub beat: usize,
    pub string: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    SetFret(i16),
    /// Set the written position in one undo step; does not preserve pitch.
    SetPosition {
        string: u8,
        fret: i16,
    },
    /// Re-finger at the same sounding pitch, retaining the note's techniques.
    MoveToString(u8),
    /// Change the sounding pitch by this many semitones on the selected string.
    Transpose(i16),
    Delete,
    Insert(i16),
    /// Set the beat's base value (1 = whole, 4 = quarter, etc.). Retains the
    /// existing dot and tuplet, and does not move other sounded beats.
    Duration(u16),
    Bend(Option<Bend>),
    Slide(Option<SlideOut>),
    Hammer(bool),
    PalmMute(bool),
    Harmonic(Option<Harmonic>),
    /// Copy both voices of one track's bar, never its tempo, repeats or meter.
    PasteBar,
}

type Voices = Vec<Vec<TabBeat>>;

struct CopiedBar {
    meter: (u32, u32),
    tuning: Vec<u8>,
    capo: i32,
    voices: Voices,
}

struct Step {
    before: Cell,
    after: Cell,
    // On the undo side this is the previous track bar; on redo, the next.
    other: Voices,
}

type Originals = BTreeMap<(usize, usize), Voices>;

#[derive(Default)]
pub struct EditHistory {
    steps: VecDeque<Step>,
    cursor: usize,
    clipboard: Option<CopiedBar>,
    // One original per *currently different* bar. This makes dirty exact even
    // for manual inverses, a redo branch, or an evicted first undo step.
    originals: Originals,
}

impl EditHistory {
    pub fn can_undo(&self) -> bool {
        self.cursor > 0
    }
    pub fn can_redo(&self) -> bool {
        self.cursor < self.steps.len()
    }
    pub fn has_clipboard(&self) -> bool {
        self.clipboard.is_some()
    }
    pub fn dirty(&self) -> bool {
        !self.originals.is_empty()
    }

    /// The clipboard is a snapshot; copying is not a score edit or an undo step.
    pub fn copy_bar(&mut self, score: &Score, at: Cell) -> Result<(), String> {
        let (bar, track, voices) = selection(score, at)?;
        for voice in voices.iter().skip(1) {
            validate_voice(track, voice, bar.length_ticks())?;
        }
        self.clipboard = Some(CopiedBar {
            meter: (bar.numerator, bar.denominator),
            tuning: track.tuning.clone(),
            capo: track.capo,
            voices: voices.clone(),
        });
        Ok(())
    }

    /// Apply atomically. An error or a no-op does not clear the redo branch.
    /// The returned cell always addresses the result, including after paste.
    pub fn apply(&mut self, score: &mut Score, at: Cell, edit: Edit) -> Result<Cell, String> {
        let (bar, track, voices) = selection(score, at)?;
        let mut after = at;
        let mut next;
        if let Edit::PasteBar = edit {
            let clip = self
                .clipboard
                .as_ref()
                .ok_or_else(|| tr("Copy a bar first", "Copie um compasso primeiro"))?;
            if clip.meter != (bar.numerator, bar.denominator) {
                return Err(tr(
                    "The bars have different time signatures",
                    "Os compassos têm fórmulas de compasso diferentes",
                )
                .into());
            }
            if clip.tuning != track.tuning || clip.capo != track.capo {
                return Err(tr(
                    "The tracks have different tunings or capo positions",
                    "As faixas têm afinações ou posições de capotraste diferentes",
                )
                .into());
            }
            next = clip.voices.clone();
            after.beat = at.beat.min(next[0].len() - 1); // copy_bar requires a real beat
            for voice in &mut next {
                for beat in voice.iter_mut() { refresh_flags(beat); }
                validate_voice(track, voice, bar.length_ticks())?;
            }
        } else {
            next = voices.clone();
            let main = &mut next[0];
            match edit {
                Edit::Duration(value) => resize(main, at.beat, value, bar.length_ticks())?,
                other => after.string = edit_note(track, &mut main[at.beat], at.string, other)?,
            }
            refresh_flags(&mut main[at.beat]);
            validate_voice(track, main, bar.length_ticks())?;
        }
        if &next == voices {
            return Ok(after);
        }
        check_ties(track, at.bar, voices, &next)?;

        // All fallible work is complete. Only now publish the draft and branch.
        swap_bar(
            &mut self.originals,
            at,
            &mut score.tracks[at.track].bars[at.bar].voices,
            &mut next,
        );
        self.steps.truncate(self.cursor);
        if self.steps.len() == HISTORY_LIMIT {
            self.steps.pop_front();
        }
        self.steps.push_back(Step {
            before: at,
            after,
            other: next,
        });
        self.cursor = self.steps.len();
        Ok(after)
    }

    pub fn undo(&mut self, score: &mut Score) -> Option<Cell> {
        let i = self.cursor.checked_sub(1)?;
        let step = self.steps.get_mut(i)?;
        swap_bar(
            &mut self.originals,
            step.before,
            bar_mut(score, step.before)?,
            &mut step.other,
        );
        self.cursor = i;
        Some(step.before)
    }

    pub fn redo(&mut self, score: &mut Score) -> Option<Cell> {
        let step = self.steps.get_mut(self.cursor)?;
        swap_bar(
            &mut self.originals,
            step.after,
            bar_mut(score, step.after)?,
            &mut step.other,
        );
        self.cursor += 1;
        Some(step.after)
    }
}

fn bar_mut(score: &mut Score, at: Cell) -> Option<&mut Voices> {
    Some(&mut score.tracks.get_mut(at.track)?.bars.get_mut(at.bar)?.voices)
}

fn swap_bar(
    originals: &mut Originals,
    at: Cell,
    current: &mut Voices,
    other: &mut Voices,
) {
    match originals.entry((at.track, at.bar)) {
        Entry::Vacant(e) => {
            e.insert(current.clone());
        }
        Entry::Occupied(e) if e.get() == other => {
            e.remove();
        }
        _ => (),
    }
    std::mem::swap(current, other);
}

fn selection(score: &Score, at: Cell) -> Result<(&MasterBar, &ScoreTrack, &Voices), String> {
    let track = score
        .tracks
        .get(at.track)
        .ok_or_else(|| tr("No such track", "Faixa inexistente"))?;
    if track.percussion {
        return Err(tr(
            "Percussion tracks cannot be edited as tablature",
            "Faixas de percussão não podem ser editadas como tablatura",
        )
        .into());
    }
    if !(1..=MAX_STRINGS).contains(&track.tuning.len())
        || track.tuning.iter().any(|&p| p > 127)
        || track.capo < 0
    {
        return Err(tr(
            "This track needs a GP5 tuning with 1–7 strings and a valid capo",
            "A faixa precisa de uma afinação GP5 de 1 a 7 cordas e um capotraste válido",
        )
        .into());
    }
    check_string(track, at.string)?;
    let bar = score
        .bars
        .get(at.bar)
        .ok_or_else(|| tr("No such bar", "Compasso inexistente"))?;
    // GP5 writes the denominator as a signed byte and the exporter caps the numerator at 32.
    if !(1..=32).contains(&bar.numerator)
        || !bar.denominator.is_power_of_two()
        || bar.denominator > 64
    {
        return Err(tr(
            "This time signature cannot be saved in GP5",
            "Esta fórmula de compasso não pode ser salva em GP5",
        )
        .into());
    }
    let voice = track
        .bars
        .get(at.bar)
        .and_then(|b| b.voices.first())
        .ok_or_else(|| {
            tr(
                "No main voice in this bar",
                "Não há voz principal neste compasso",
            )
        })?;
    if at.beat >= voice.len() {
        return Err(tr(
            "No such beat in the main voice",
            "Tempo inexistente na voz principal",
        )
        .into());
    }
    validate_voice(track, voice, bar.length_ticks())?;
    Ok((bar, track, &track.bars[at.bar].voices))
}

fn check_string(track: &ScoreTrack, string: u8) -> Result<(), String> {
    if string == 0 || usize::from(string) > track.tuning.len() {
        Err(trf!(
            "String {string} is outside this tuning",
            "A corda {string} não está nesta afinação"
        ))
    } else {
        Ok(())
    }
}

fn occupied(string: u8) -> String {
    trf!(
        "String {string} already has a note on this beat",
        "A corda {string} já tem uma nota neste tempo"
    )
}

/// Same base key as timeline playback (before continuous pitch bends). Widen
/// the capo before adding so even malformed, very large offsets are rejected.
fn open_pitch(track: &ScoreTrack, string: u8, harmonic: Option<Harmonic>) -> i64 {
    let shift = match harmonic {
        Some(Harmonic::Artificial | Harmonic::Tapped) => 12,
        Some(Harmonic::Pinch) => 19,
        _ => 0,
    };
    i64::from(track.tuning[usize::from(string) - 1]) + i64::from(track.capo) + shift
}

fn pitch(track: &ScoreTrack, note: &TabNote) -> i64 {
    open_pitch(track, note.string, note.harmonic) + i64::from(note.semitones())
}

/// The base note the synth will play, including capo and harmonics. An
/// unpitched/dead or unplayable cell doesn't get a misleading pitch label.
pub(crate) fn sounding_midi(track: &ScoreTrack, note: &TabNote) -> Option<u8> {
    if track.percussion || note.dead || note.string == 0 || usize::from(note.string) > track.tuning.len() { return None; }
    u8::try_from(pitch(track, note)).ok().filter(|p| *p <= 127)
}

fn check_pitch(pitch: i64) -> Result<(), String> {
    if (0..=127).contains(&pitch) {
        Ok(())
    } else {
        Err(trf!(
            "Pitch {pitch} is outside the MIDI range (0–127)",
            "A altura {pitch} está fora da faixa MIDI (0–127)"
        ))
    }
}

fn validate_voice(track: &ScoreTrack, beats: &[TabBeat], length: i64) -> Result<(), String> {
    if beats.len() > MAX_BEATS {
        return Err(trf!(
            "GP5 supports at most {MAX_BEATS} beats per voice in a bar",
            "O GP5 aceita no máximo {MAX_BEATS} tempos por voz em um compasso"
        ));
    }
    let mut cursor = 0;
    for beat in beats {
        // GP5 has no explicit beat starts: the importer adds the written values.
        if beat.start != cursor
            || ticks(beat.value, beat.dotted, beat.tuplet) != Some(beat.duration)
        {
            return Err(tr(
                "This bar has gaps or timing that GP5 cannot represent exactly",
                "Este compasso tem lacunas ou durações que o GP5 não representa exatamente",
            )
            .into());
        }
        cursor += beat.duration; // validated notation bounds the duration
        if cursor > length {
            return Err(tr(
                "The beats extend past the bar line",
                "Os tempos ultrapassam o fim do compasso",
            )
            .into());
        }
        let mut strings = 0u8;
        for n in &beat.notes {
            check_string(track, n.string)?;
            let bit = 1 << n.string;
            if strings & bit != 0 {
                return Err(occupied(n.string));
            }
            strings |= bit;
            if !(0..=MAX_FRET).contains(&n.fret) {
                return Err(trf!(
                    "The fret must be between 0 and {MAX_FRET}",
                    "A casa deve estar entre 0 e {MAX_FRET}"
                ));
            }
            check_pitch(pitch(track, n))?;
            if let Some(b) = &n.bend
                && (b.peak() == 0
                    || b.points.len() > usize::from(u8::MAX)
                    || b.points.iter().any(|&(x, y)| x > Bend::END || y > 48)
                    || b.points.windows(2).any(|p| p[0].0 > p[1].0))
            {
                return Err(tr("Invalid GP5 bend: use ordered positions 0–12 and a peak of 1–48 quarter tones", "Bend GP5 inválido: use posições ordenadas de 0 a 12 e um pico de 1 a 48 quartos de tom").into());
            }
        }
    }
    Ok(())
}

fn refresh_flags(beat: &mut TabBeat) {
    beat.palm_mute = beat.notes.iter().any(|n| n.palm_mute);
    beat.let_ring = beat.notes.iter().any(|n| n.let_ring);
}

/// Use a known partial for natural harmonics rather than treating the touch
/// fret as a semitone offset. Keep alternate touch points on no-op moves.
fn fret_for_pitch(track: &ScoreTrack, n: &TabNote, string: u8, wanted: i64) -> Result<i16, String> {
    check_pitch(wanted)?;
    let interval = wanted - open_pitch(track, string, n.harmonic);
    let fret = if n.harmonic == Some(Harmonic::Natural) {
        match interval {
            i if i == i64::from(n.semitones()) => Some(n.fret),
            12 => Some(12),
            19 => Some(7),
            24 => Some(5),
            28 => Some(4),
            31 => Some(3),
            _ => None,
        }
    } else {
        i16::try_from(interval)
            .ok()
            .filter(|f| (0..=MAX_FRET).contains(f))
    };
    fret.ok_or_else(|| {
        trf!(
            "Pitch {wanted} is not playable on string {string} with this technique",
            "A altura {wanted} não pode ser tocada na corda {string} com esta técnica"
        )
    })
}

fn set_position(n: &mut TabNote, string: u8, fret: i16) -> Result<(), String> {
    if n.tie && (string, fret) != (n.string, n.fret) {
        return Err(tr(
            "A tied continuation has no independent fret or string",
            "Uma continuação ligada não tem casa ou corda independente",
        )
        .into());
    }
    n.string = string;
    n.fret = fret;
    Ok(())
}

fn edit_note(track: &ScoreTrack, beat: &mut TabBeat, string: u8, edit: Edit) -> Result<u8, String> {
    let to = match edit {
        Edit::MoveToString(s) | Edit::SetPosition { string: s, .. } => s,
        _ => string,
    };
    check_string(track, to)?;
    let at = beat.notes.iter().position(|n| n.string == string);
    if (to != string || matches!(edit, Edit::Insert(_)))
        && beat.notes.iter().any(|n| n.string == to)
    {
        return Err(occupied(to));
    }
    if let Edit::Insert(fret) = edit {
        beat.notes.push(TabNote {
            string,
            fret,
            velocity: INSERT_VELOCITY,
            // In GP5 tapping belongs to the beat, not to a single string.
            tap: beat.notes.iter().any(|n| n.tap),
            ..Default::default()
        });
        beat.notes.sort_by_key(|n| n.string);
        return Ok(string);
    }
    let i = at.ok_or_else(|| {
        tr(
            "No note on this string; insert one first",
            "Não há nota nesta corda; insira uma primeiro",
        )
    })?;
    let n = &mut beat.notes[i];
    match edit {
        Edit::SetFret(fret) | Edit::SetPosition { fret, .. } => set_position(n, to, fret)?,
        Edit::MoveToString(_) | Edit::Transpose(_) => {
            let delta = if let Edit::Transpose(d) = edit {
                i64::from(d)
            } else {
                0
            };
            let fret = fret_for_pitch(track, n, to, pitch(track, n) + delta)?;
            set_position(n, to, fret)?;
        }
        Edit::Delete => {
            beat.notes.remove(i);
        }
        Edit::Bend(b) => n.bend = b,
        Edit::Slide(s) => n.slide = s,
        Edit::Hammer(on) => n.hammer = on,
        Edit::PalmMute(on) => n.palm_mute = on,
        Edit::Harmonic(h) => n.harmonic = h,
        Edit::Duration(_) | Edit::PasteBar | Edit::Insert(_) => unreachable!("not a note update"),
    }
    if string != to {
        beat.notes.sort_by_key(|n| n.string);
    }
    Ok(to)
}

fn notes_on(beats: &[TabBeat], string: u8) -> impl DoubleEndedIterator<Item = (i64, &TabNote)> {
    beats.iter().filter_map(move |b| {
        b.notes
            .iter()
            .find(|n| n.string == string)
            .map(|n| (b.start, n))
    })
}

/// Across a bar line GP ties from the latest note on the string in *any*
/// voice. At simultaneous onsets the tie's own voice takes precedence.
fn last_fret<'a>(
    voices: impl Iterator<Item = &'a [TabBeat]>,
    string: u8,
    voice: usize,
) -> Option<i16> {
    voices
        .enumerate()
        .filter_map(|(v, beats)| {
            let (start, n) = notes_on(beats, string).next_back()?;
            Some(((start, v == voice, v), n.fret))
        })
        .max_by_key(|&(key, _)| key)
        .map(|(_, fret)| fret)
}

/// GP5 does not write a tied note's fret. Don't orphan a tie or let a paste
/// change its inherited fret. Ordinary note edits only change voice zero;
/// paste can replace both voices, including their outgoing tie sources.
fn check_ties(
    track: &ScoreTrack,
    bar: usize,
    before: &Voices,
    after: &Voices,
) -> Result<(), String> {
    let broken = || {
        tr(
            "This edit would break a tied note on this string",
            "Esta edição quebraria uma ligação de prolongamento nesta corda",
        )
        .to_owned()
    };
    for string in 1..=track.tuning.len() as u8 {
        let incoming = |v| {
            track.bars[..bar]
                .iter()
                .rev()
                .find_map(|b| last_fret(b.voices.iter().map(Vec::as_slice), string, v))
        };
        for (v, voice) in after.iter().enumerate() {
            if before.get(v) == Some(voice) { continue; }
            let mut last = None;
            for (_, n) in notes_on(voice, string) {
                if n.tie && last.or_else(|| incoming(v)) != Some(n.fret) { return Err(broken()); }
                last = Some(n.fret);
            }
        }
        let outgoing = |vs: &Voices, v| last_fret(vs.iter().map(Vec::as_slice), string, v);
        if (0..2).all(|v| outgoing(before, v) == outgoing(after, v)) { continue; }
        // Only the first later measure using this string can inherit from
        // the edit, and only its first note per voice can be affected.
        for b in &track.bars[bar + 1..] {
            let mut used = false;
            for (v, beats) in b.voices.iter().enumerate() {
                if let Some((_, first)) = notes_on(beats, string).next() {
                    used = true;
                    if first.tie && outgoing(after, v).or_else(|| incoming(v)) != Some(first.fret) {
                        return Err(broken());
                    }
                }
            }
            if used {
                break;
            }
        }
    }
    Ok(())
}

/// Matches import::duration_ticks and export::duration_of for GP5 notation.
fn ticks(value: u16, dotted: bool, tuplet: Option<u8>) -> Option<i64> {
    if !BASE_VALUES.contains(&value) {
        return None;
    }
    let mut t = TICKS_PER_QUARTER * 4 / i64::from(value);
    if dotted {
        t = t * 3 / 2;
    }
    if let Some(n) = tuplet {
        let times = match n {
            3 => 2,
            5..=7 => 4,
            9..=13 => 8,
            _ => return None,
        };
        t = t * times / i64::from(n);
    }
    Some(t)
}

/// Grow into silence on the right (including unused space at the end), or
/// insert rests in the span vacated by a shorter beat. Keep adjacent rests
/// intact when possible; never cross a note or a rest bearing text.
fn resize(beats: &mut Vec<TabBeat>, at: usize, value: u16, length: i64) -> Result<(), String> {
    let b = &beats[at];
    let duration = ticks(value, b.dotted, b.tuplet).ok_or_else(|| {
        tr(
            "Choose a base duration from whole to 128th",
            "Escolha uma duração base de semibreve a 1/128",
        )
    })?;
    let end = b.start + duration;
    if end > length {
        return Err(tr(
            "The new duration crosses the bar line",
            "A nova duração ultrapassa o fim do compasso",
        )
        .into());
    }
    let mut resume = at + 1;
    let mut rest_end = b.start + b.duration;
    let mut grid = b.tuplet;
    while resume < beats.len() && beats[resume].start < end {
        let r = &beats[resume];
        if !r.is_rest() || !r.text.is_empty() {
            return Err(tr(
                "The new duration crosses another note or an annotated rest",
                "A nova duração invade outra nota ou uma pausa anotada",
            )
            .into());
        }
        rest_end = r.start + r.duration;
        grid = r.tuplet;
        resume += 1;
    }
    let rests = loop {
        let rests = spell_rests(end, (rest_end - end).max(0), [grid, b.tuplet]);
        let kept = beats.len() - (resume - at - 1);
        // A rounded tuplet difference can be unwritable by itself, or an
        // extra rest can overflow a 256-beat voice. Re-spell the smallest
        // additional stretch of adjacent silence that makes the edit fit.
        if !rests.as_ref().is_ok_and(|r| kept + r.len() <= MAX_BEATS)
            && let Some(r) = beats.get(resume).filter(|r| r.is_rest() && r.text.is_empty())
        {
            rest_end = r.start + r.duration;
            grid = r.tuplet.or(grid);
            resume += 1;
        } else {
            break rests?;
        }
    };
    beats[at].value = value;
    beats[at].duration = duration;
    beats.splice(at + 1..resume, rests);
    Ok(())
}

/// Fewest exactly notated rests for the gap, on the surrounding rhythm grids.
/// A longest-first greedy split can strand a few ticks in a tuplet. This
/// change-making table is bounded by the selected bar's meter, not the length
/// of the score. Never invent an approximate rest.
fn spell_rests(start: i64, length: i64, grids: [Option<u8>; 2]) -> Result<Vec<TabBeat>, String> {
    if length == 0 {
        return Ok(vec![]);
    }
    let mut shapes = vec![];
    for tuplet in [None, grids[0], grids[1]] {
        for value in BASE_VALUES {
            for dotted in [false, true] {
                if let Some(d) = ticks(value, dotted, tuplet)
                    && d <= length
                {
                    shapes.push((d as usize, value, dotted, tuplet));
                }
            }
        }
    }
    // Stable: prefer straight notation among equivalent note lengths.
    shapes.sort_by_key(|s| std::cmp::Reverse(s.0));
    shapes.dedup_by_key(|s| s.0);
    let rest = |at, (d, value, dotted, tuplet)| TabBeat {
        start: at,
        duration: d as i64,
        value,
        dotted,
        tuplet,
        ..Default::default()
    };
    let length = length as usize;
    if let Some(&s) = shapes.first()
        && s.0 == length
    {
        return Ok(vec![rest(start, s)]);
    }
    let mut best = vec![(usize::MAX, 0); length + 1]; // (number of rests, first shape index)
    best[0].0 = 0;
    for remaining in 1..=length {
        for (i, &(d, ..)) in shapes.iter().enumerate() {
            if d <= remaining && best[remaining - d].0.saturating_add(1) < best[remaining].0 {
                best[remaining] = (best[remaining - d].0 + 1, i);
            }
        }
    }
    if best[length].0 == usize::MAX {
        return Err(tr(
            "The remaining silence cannot be notated exactly on this rhythm grid",
            "A pausa restante não tem notação exata nesta divisão rítmica",
        )
        .into());
    }
    let mut out = Vec::with_capacity(best[length].0);
    let mut remaining = length;
    while remaining > 0 {
        let s = shapes[best[remaining].1];
        out.push(rest(start + (length - remaining) as i64, s));
        remaining -= s.0;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::tab::model::{FileSyncPoint, SlideIn, TrackBar};

    fn cell(beat: usize, string: u8) -> Cell {
        Cell {
            track: 0,
            bar: 0,
            beat,
            string,
        }
    }
    fn note(string: u8, fret: i16) -> TabNote {
        TabNote {
            string,
            fret,
            velocity: 95,
            ..Default::default()
        }
    }
    fn beat(value: u16, notes: Vec<TabNote>) -> TabBeat {
        TabBeat {
            duration: 3840 / i64::from(value),
            value,
            notes,
            ..Default::default()
        }
    }
    fn rhythm(
        value: u16,
        dotted: bool,
        tuplet: Option<u8>,
        duration: i64,
        notes: Vec<TabNote>,
    ) -> TabBeat {
        TabBeat {
            value,
            dotted,
            tuplet,
            duration,
            notes,
            ..Default::default()
        }
    }
    fn bar(mut beats: Vec<TabBeat>) -> TrackBar {
        let mut cursor = 0;
        for b in &mut beats {
            b.start = cursor;
            cursor += b.duration;
            b.palm_mute = b.notes.iter().any(|n| n.palm_mute);
            b.let_ring = b.notes.iter().any(|n| n.let_ring);
        }
        TrackBar {
            voices: vec![beats],
        }
    }
    fn score() -> Score {
        Score {
            title: "Etude".into(),
            artist: "Fixture".into(),
            initial_tempo: 120.0,
            bars: vec![
                MasterBar {
                    numerator: 4,
                    denominator: 4,
                    ..Default::default()
                };
                2
            ],
            tracks: vec![ScoreTrack {
                name: "Guitar".into(),
                tuning: vec![64, 59, 55, 50, 45, 40],
                capo: 2,
                volume: 100,
                bars: vec![
                    bar(vec![
                        beat(4, vec![note(1, 7)]),
                        beat(4, vec![]),
                        beat(4, vec![note(2, 8)]),
                        beat(4, vec![]),
                    ]),
                    bar(vec![beat(1, vec![note(6, 3)])]),
                ],
                ..Default::default()
            }],
            ..Default::default()
        }
    }
    fn beats(s: &Score, at: Cell) -> &[TabBeat] {
        &s.tracks[at.track].bars[at.bar].voices[0]
    }
    fn get(s: &Score, at: Cell) -> &TabNote {
        beats(s, at)[at.beat]
            .notes
            .iter()
            .find(|n| n.string == at.string)
            .unwrap()
    }
    // Compare ALL voices on ALL tracks, including note order, durations and text.
    fn music(s: &Score) -> Vec<Vec<Vec<Vec<TabBeat>>>> {
        s.tracks
            .iter()
            .map(|t| t.bars.iter().map(|b| b.voices.clone()).collect())
            .collect()
    }
    fn rejected(h: &mut EditHistory, s: &mut Score, at: Cell, e: Edit) {
        let before = music(s);
        let state = (h.cursor, h.steps.len(), h.dirty(), h.has_clipboard());
        let error = h.apply(s, at, e).unwrap_err();
        assert!(!error.is_empty());
        assert_eq!(music(s), before, "partial mutation on error: {error}");
        assert_eq!(
            (h.cursor, h.steps.len(), h.dirty(), h.has_clipboard()),
            state,
            "history changed: {error}"
        );
    }

    #[test]
    fn written_position_refingering_and_transposition_are_distinct() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        let original = TabNote {
            ghost: true,
            vibrato: true,
            slide_in: Some(SlideIn::FromBelow),
            let_ring: true,
            ..note(1, 7)
        };
        let b = &mut s.tracks[0].bars[0].voices[0][0];
        b.notes[0] = original.clone();
        b.let_ring = true;
        assert_eq!(h.apply(&mut s, a, Edit::SetFret(8)), Ok(a));
        assert_eq!(
            *get(&s, a),
            TabNote {
                fret: 8,
                ..original.clone()
            }
        );
        let b = h
            .apply(&mut s, a, Edit::SetPosition { string: 2, fret: 3 })
            .unwrap();
        assert_eq!(b, cell(0, 2));
        assert_eq!(
            *get(&s, b),
            TabNote {
                string: 2,
                fret: 3,
                ..original.clone()
            }
        );
        let c = h.apply(&mut s, b, Edit::MoveToString(3)).unwrap();
        assert_eq!(c, cell(0, 3));
        // B + capo 2 + fret 3 = G + capo 2 + fret 7 = MIDI 64.
        assert_eq!(get(&s, c).fret, 7);
        assert_eq!(h.apply(&mut s, c, Edit::Transpose(2)), Ok(c));
        assert_eq!(
            *get(&s, c),
            TabNote {
                string: 3,
                fret: 9,
                ..original
            }
        );
        assert_eq!(h.apply(&mut s, c, Edit::Transpose(-9)), Ok(c));
        assert_eq!(get(&s, c).fret, 0);
        rejected(&mut h, &mut s, c, Edit::MoveToString(1)); // would be below the open string
    }

    #[test]
    fn natural_harmonics_refinger_by_partial_and_transpose_in_sounding_semitones() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        h.apply(&mut s, a, Edit::Harmonic(Some(Harmonic::Natural)))
            .unwrap();
        let b = h.apply(&mut s, a, Edit::MoveToString(2)).unwrap();
        // E <7> (64+2+19) -> B <5> (59+2+24); not B fret 12.
        assert_eq!(
            (b.string, get(&s, b).fret, get(&s, b).harmonic),
            (2, 5, Some(Harmonic::Natural))
        );
        assert_eq!(h.apply(&mut s, b, Edit::Transpose(4)), Ok(b));
        assert_eq!(get(&s, b).fret, 4); // 59+2+28, up from 59+2+24
        rejected(&mut h, &mut s, b, Edit::Transpose(1)); // no such partial on this string
        h.apply(&mut s, b, Edit::SetFret(19)).unwrap();
        assert_eq!(h.apply(&mut s, b, Edit::MoveToString(2)), Ok(b));
        assert_eq!(
            get(&s, b).fret,
            19,
            "keep an alternate touch point on a no-op"
        );
        rejected(&mut h, &mut s, b, Edit::MoveToString(1));
    }

    #[test]
    fn insert_and_delete_edit_a_single_string_and_keep_the_beat() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let rest = cell(1, 3);
        s.tracks[0].bars[0].voices[0][1].text = "Count".into();
        let original = music(&s);
        assert_eq!(h.apply(&mut s, rest, Edit::Insert(0)), Ok(rest));
        assert_eq!(*get(&s, rest), note(3, 0));
        let low = cell(1, 6);
        h.apply(&mut s, low, Edit::Insert(2)).unwrap();
        rejected(&mut h, &mut s, low, Edit::Insert(7));
        rejected(&mut h, &mut s, rest, Edit::MoveToString(6));
        rejected(
            &mut h,
            &mut s,
            rest,
            Edit::SetPosition { string: 6, fret: 1 },
        );
        h.apply(&mut s, low, Edit::Delete).unwrap();
        assert_eq!(beats(&s, rest)[1].notes, vec![note(3, 0)]);
        h.apply(&mut s, rest, Edit::Delete).unwrap();
        assert_eq!(
            music(&s),
            original,
            "rest retains its start, notation and text"
        );
        assert!(!h.dirty() && h.can_undo());
        for edit in [
            Edit::Delete,
            Edit::SetFret(1),
            Edit::SetPosition { string: 4, fret: 0 },
            Edit::MoveToString(4),
            Edit::Transpose(-1),
            Edit::Bend(None),
            Edit::Slide(None),
            Edit::Hammer(true),
            Edit::PalmMute(true),
            Edit::Harmonic(None),
        ] {
            rejected(&mut h, &mut s, rest, edit);
        }
    }

    #[test]
    fn technique_edits_set_clear_and_recompute_chord_flags() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        let second = TabNote {
            palm_mute: true,
            let_ring: true,
            ..note(3, 2)
        };
        let b = &mut s.tracks[0].bars[0].voices[0][0];
        b.notes.push(second.clone());
        refresh_flags(b);
        let bend = Bend {
            points: vec![(0, 4), (3, 4), (6, 0), (12, 2)],
        };
        for edit in [
            Edit::Bend(Some(bend.clone())),
            Edit::Slide(Some(SlideOut::Legato)),
            Edit::Hammer(true),
            Edit::PalmMute(true),
            Edit::Harmonic(Some(Harmonic::Pinch)),
        ] {
            assert_eq!(h.apply(&mut s, a, edit), Ok(a));
        }
        assert_eq!(
            *get(&s, a),
            TabNote {
                bend: Some(bend),
                slide: Some(SlideOut::Legato),
                hammer: true,
                palm_mute: true,
                harmonic: Some(Harmonic::Pinch),
                ..note(1, 7)
            }
        );
        for edit in [
            Edit::Bend(None),
            Edit::Slide(None),
            Edit::Hammer(false),
            Edit::PalmMute(false),
            Edit::Harmonic(None),
        ] {
            h.apply(&mut s, a, edit).unwrap();
        }
        assert_eq!(beats(&s, a)[0].notes, vec![note(1, 7), second]);
        assert!(beats(&s, a)[0].palm_mute && beats(&s, a)[0].let_ring);
        assert!(!h.dirty());
        h.apply(&mut s, cell(0, 3), Edit::Delete).unwrap();
        assert!(!beats(&s, a)[0].palm_mute && !beats(&s, a)[0].let_ring);
    }

    #[test]
    fn rejects_invalid_frets_strings_sounding_keys_and_bends_without_mutation() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        for (at, e) in [
            (a, Edit::SetFret(-1)),
            (a, Edit::SetFret(100)),
            (a, Edit::SetFret(i16::MAX)),
            (a, Edit::SetPosition { string: 0, fret: 3 }),
            (
                a,
                Edit::SetPosition {
                    string: 3,
                    fret: -1,
                },
            ),
            (a, Edit::MoveToString(7)),
            (a, Edit::MoveToString(u8::MAX)),
            (a, Edit::Transpose(i16::MIN)),
            (a, Edit::Transpose(i16::MAX)),
            (a, Edit::Transpose(-8)),
            (cell(1, 2), Edit::Insert(-1)),
            (cell(1, 2), Edit::Insert(100)),
        ] {
            rejected(&mut h, &mut s, at, e);
        }
        for points in [
            vec![],
            vec![(0, 0)],
            vec![(13, 1)],
            vec![(12, 1), (0, 2)],
            vec![(1, 49)],
            vec![(0, 1); 256],
        ] {
            rejected(&mut h, &mut s, a, Edit::Bend(Some(Bend { points })));
        }
        s.tracks[0].tuning[0] = 20;
        h.apply(&mut s, a, Edit::SetFret(99)).unwrap();
        assert_eq!(get(&s, a).fret, 99); // 20 + 2 + 99 = 121
        h.apply(&mut s, a, Edit::SetFret(86)).unwrap(); // sounding 108: pinch (+19) just fits
        h.apply(&mut s, a, Edit::Harmonic(Some(Harmonic::Pinch)))
            .unwrap();
        rejected(&mut h, &mut s, a, Edit::Transpose(1));
        rejected(&mut h, &mut s, a, Edit::SetFret(87));
        h.apply(&mut s, a, Edit::Harmonic(None)).unwrap();
        h.apply(&mut s, a, Edit::SetFret(99)).unwrap();
        for harmonic in [
            Harmonic::Pinch,
            Harmonic::Artificial,
            Harmonic::Tapped,
            Harmonic::Natural,
        ] {
            rejected(&mut h, &mut s, a, Edit::Harmonic(Some(harmonic)));
        }
        let low = cell(1, 6);
        rejected(&mut h, &mut s, low, Edit::Insert(86)); // 40 + capo 2 + 86 = 128
        h.apply(&mut s, low, Edit::Insert(85)).unwrap();
    }

    #[test]
    fn invalid_selections_malformed_scores_and_percussion_are_reported() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        for bad in [
            Cell {
                track: usize::MAX,
                ..a
            },
            Cell {
                bar: usize::MAX,
                ..a
            },
            Cell {
                beat: usize::MAX,
                ..a
            },
            cell(0, 0),
            cell(0, 7),
        ] {
            rejected(&mut h, &mut s, bad, Edit::Delete);
            assert!(h.copy_bar(&s, bad).is_err());
        }
        for damage in 0..15 {
            let mut bad = score();
            let track = &mut bad.tracks[0];
            match damage {
                0 => bad.bars.clear(),
                1 => track.bars.clear(),
                2 => track.bars[0].voices.clear(),
                3 => track.bars[0].voices[0].clear(),
                4 => track.percussion = true,
                5 => track.tuning.clear(),
                6 => track.tuning = vec![48; 8],
                7 => track.tuning[0] = 128,
                8 => track.capo = -1,
                9 => track.capo = i32::MAX,
                10 => bad.bars[0].denominator = 0,
                11 => bad.bars[0].numerator = 33,
                12 => track.bars[0].voices[0][1].start += 1,
                13 => track.bars[0].voices[0][0].notes.push(note(1, 8)),
                _ => track.bars[0].voices[0][0].duration = i64::MAX,
            }
            rejected(&mut h, &mut bad, a, Edit::SetFret(9));
            assert!(h.copy_bar(&bad, a).is_err());
        }
        assert!(!h.dirty() && !h.can_undo() && !h.can_redo() && !h.has_clipboard());
        assert_eq!(h.undo(&mut s), None);
        assert_eq!(h.redo(&mut s), None);
    }

    #[test]
    fn resize_in_a_full_bar_consumes_only_overlapping_rests_and_preserves_onsets() {
        let (mut s, mut h) = (score(), EditHistory::default());
        s.tracks[0].bars[0] = bar(vec![
            beat(8, vec![note(1, 7), note(3, 2)]),
            beat(8, vec![]),
            beat(2, vec![]),
            TabBeat {
                text: "accent".into(),
                ..beat(4, vec![note(5, 1)])
            },
        ]);
        let a = cell(0, 3);
        let initial = music(&s);
        let last = beats(&s, a)[3].clone();
        assert_eq!(h.apply(&mut s, a, Edit::Duration(2)), Ok(a));
        let v = beats(&s, a);
        assert_eq!(v.len(), 3);
        assert_eq!((v[0].value, v[0].duration, v[0].notes.len()), (2, 1920, 2));
        assert_eq!(
            v[1],
            TabBeat {
                start: 1920,
                ..beat(4, vec![])
            }
        );
        assert_eq!(v[2], last);
        let expanded = music(&s);
        // A quarter-and-an-eighth of silence is spelled as one dotted quarter.
        h.apply(&mut s, a, Edit::Duration(8)).unwrap();
        let v = beats(&s, a);
        assert_eq!(
            v[1],
            TabBeat {
                start: 480,
                ..rhythm(4, true, None, 1440, vec![])
            }
        );
        assert_eq!(v[3], last);
        assert_eq!(v.iter().map(|b| b.duration).sum::<i64>(), 3840);
        rejected(&mut h, &mut s, a, Edit::Duration(1)); // within bar, but crosses the last note
        rejected(&mut h, &mut s, cell(3, 5), Edit::Duration(2)); // exceeds bar
        assert_eq!(h.undo(&mut s), Some(a));
        assert_eq!(music(&s), expanded);
        assert_eq!(h.undo(&mut s), Some(a));
        assert_eq!(music(&s), initial);
        assert!(!h.dirty());
    }

    #[test]
    fn shorten_between_notes_resize_a_rest_and_use_unwritten_tail() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        s.tracks[0].bars[0] = bar((0..4).map(|f| beat(4, vec![note(1, f)])).collect());
        let kept = beats(&s, a)[1..].to_vec();
        h.apply(&mut s, a, Edit::Duration(8)).unwrap();
        assert_eq!(
            beats(&s, a)[1],
            TabBeat {
                start: 480,
                ..beat(8, vec![])
            }
        );
        assert_eq!(&beats(&s, a)[2..], kept);
        let rest = cell(1, 6);
        h.apply(&mut s, rest, Edit::Duration(16)).unwrap(); // no note on the selected string
        assert_eq!(&beats(&s, a)[3..], kept);
        assert_eq!(
            beats(&s, a)[2],
            TabBeat {
                start: 720,
                ..beat(16, vec![])
            }
        );
        h.apply(&mut s, a, Edit::Duration(4)).unwrap();
        assert_eq!(&beats(&s, a)[1..], kept);
        assert!(!h.dirty()); // manual inverses, despite three history entries

        let (mut s, mut h) = (score(), EditHistory::default());
        s.tracks[0].bars[0] = bar(vec![beat(4, vec![note(2, 1)])]); // pickup/underfull bar
        h.apply(&mut s, a, Edit::Duration(1)).unwrap();
        assert_eq!(beats(&s, a), &[beat(1, vec![note(2, 1)])]);
    }

    #[test]
    fn dotted_and_tuplet_resizes_keep_their_notation_and_exact_next_attack() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        s.tracks[0].bars[0] = bar(vec![
            rhythm(4, true, None, 1440, vec![note(1, 0)]),
            rhythm(4, true, None, 1440, vec![]),
            beat(4, vec![note(2, 0)]),
        ]);
        h.apply(&mut s, a, Edit::Duration(8)).unwrap();
        assert_eq!(
            beats(&s, a)[0],
            rhythm(8, true, None, 720, vec![note(1, 0)])
        );
        assert_eq!(
            beats(&s, a)[1],
            TabBeat {
                start: 720,
                ..rhythm(8, true, None, 720, vec![])
            }
        );
        assert_eq!(beats(&s, a)[3].start, 2880);
        h.apply(&mut s, a, Edit::Duration(4)).unwrap();
        assert!(!h.dirty());

        s.tracks[0].bars[0] = bar(vec![
            rhythm(8, false, Some(3), 320, vec![note(1, 3)]),
            rhythm(8, false, Some(3), 320, vec![]),
            rhythm(8, false, Some(3), 320, vec![note(3, 3)]),
            rhythm(2, true, None, 2880, vec![]),
        ]);
        let mut h = EditHistory::default();
        h.apply(&mut s, a, Edit::Duration(4)).unwrap();
        assert_eq!(
            beats(&s, a)[0],
            rhythm(4, false, Some(3), 640, vec![note(1, 3)])
        );
        assert_eq!(beats(&s, a)[1].start, 640);
        h.apply(&mut s, a, Edit::Duration(8)).unwrap();
        assert_eq!(
            beats(&s, a)[1],
            TabBeat {
                start: 320,
                ..rhythm(8, false, Some(3), 320, vec![])
            }
        );
        assert!(!h.dirty());

        // A tuplet note growing into a straight rest leaves a *tuplet* rest.
        s.tracks[0].bars[0] = bar(vec![
            rhythm(4, false, Some(3), 640, vec![note(1, 5)]),
            beat(4, vec![]),
            beat(4, vec![note(2, 2)]),
        ]);
        let mut h = EditHistory::default();
        h.apply(&mut s, a, Edit::Duration(2)).unwrap();
        assert_eq!(
            beats(&s, a)[1],
            TabBeat {
                start: 1280,
                ..rhythm(8, false, Some(3), 320, vec![])
            }
        );
        assert_eq!(beats(&s, a)[2].start, 1600);
    }

    #[test]
    fn rhythm_errors_are_atomic_and_silence_is_never_rounded() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        for value in [0, 3, 6, 129, 256, u16::MAX] {
            rejected(&mut h, &mut s, a, Edit::Duration(value));
        }
        s.tracks[0].bars[0].voices[0][1].text = "Keep this instruction here".into();
        rejected(&mut h, &mut s, a, Edit::Duration(2));
        s.tracks[0].bars[0] = bar(vec![
            beat(128, vec![note(1, 0)]),
            rhythm(64, false, Some(9), 53, vec![]),
            beat(8, vec![note(2, 0)]),
        ]);
        rejected(&mut h, &mut s, a, Edit::Duration(64)); // 83 - 60 = 23 ticks: no exact rest
        s.tracks[0].bars[0] = bar(vec![rhythm(4, true, None, 1680, vec![note(1, 1)])]);
        rejected(&mut h, &mut s, a, Edit::Duration(8)); // double dot lost in simplified model
        s.tracks[0].bars[0] = bar(vec![beat(1, vec![note(1, 1)]), beat(4, vec![])]);
        rejected(&mut h, &mut s, a, Edit::SetFret(2)); // pre-existing overfull bar
        // The longest possible first rest is 45 ticks. Greedy leaves 5;
        // 30 (128th) + 20 (128th triplet) is exact.
        assert_eq!(
            spell_rests(13, 50, [Some(3), None]).unwrap(),
            vec![
                TabBeat {
                    start: 13,
                    ..beat(128, vec![])
                },
                TabBeat {
                    start: 43,
                    ..rhythm(128, false, Some(3), 20, vec![])
                }
            ]
        );
    }

    #[test]
    fn clipboard_pastes_both_voices_without_touching_other_tracks_or_master_bars() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let source = Cell {
            bar: 1,
            ..cell(0, 6)
        };
        let dest = Cell {
            track: 1,
            ..cell(3, 3)
        };
        let new_cell = Cell { beat: 0, ..dest };
        s.tracks[0].bars[1].voices.push(vec![beat(1, vec![note(2, 12)])]);
        s.tracks.push(s.tracks[0].clone());
        s.tracks[1].bars[0]
            .voices
            .push(vec![beat(1, vec![note(6, 9)])]);
        s.bars[0].marker = Some("Refrain".into());
        s.bars[0].tempo_changes = vec![(0, 130.0)];
        s.bars[0].repeat_open = true;
        s.sync_points = vec![FileSyncPoint {
            bar: 0,
            occurrence: 0,
            audio_secs: 1.75,
        }];
        s.backing_audio = Some(vec![1, 2, 3]);
        let initial = music(&s);
        rejected(&mut h, &mut s, dest, Edit::PasteBar);
        h.copy_bar(&s, source).unwrap();
        assert!(h.has_clipboard() && !h.dirty() && !h.can_undo());
        assert!(h.copy_bar(&s, Cell { beat: 99, ..dest }).is_err());
        h.apply(&mut s, source, Edit::SetFret(11)).unwrap();
        let before_paste = music(&s);
        assert_eq!(h.apply(&mut s, dest, Edit::PasteBar), Ok(new_cell));
        let mut expected = before_paste.clone();
        expected[1][0] = initial[0][1].clone();
        assert_eq!(music(&s), expected, "both copied voices; no other bar or track replaced");
        assert_eq!(s.bars[0].marker.as_deref(), Some("Refrain"));
        assert_eq!(s.bars[0].tempo_changes, vec![(0, 130.0)]);
        assert!(s.bars[0].repeat_open);
        assert_eq!(s.sync_points[0].audio_secs, 1.75);
        assert_eq!(s.backing_audio.as_deref(), Some([1, 2, 3].as_slice()));
        assert_eq!(h.undo(&mut s), Some(dest));
        assert_eq!(music(&s), before_paste);
        assert_eq!(h.undo(&mut s), Some(source));
        assert_eq!(music(&s), initial);
        assert!(h.has_clipboard() && !h.dirty());
        assert_eq!(h.redo(&mut s), Some(source));
        assert_eq!(h.redo(&mut s), Some(new_cell));
        assert_eq!(music(&s), expected);
    }

    #[test]
    fn paste_checks_meter_not_just_tick_count_tuning_capo_and_percussion() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        s.tracks.push(s.tracks[0].clone());
        h.copy_bar(&s, a).unwrap();
        let dest = Cell {
            track: 1,
            bar: 1,
            ..a
        };
        s.bars[1].numerator = 2;
        s.bars[1].denominator = 2; // still 3840 ticks, not the same meter
        rejected(&mut h, &mut s, dest, Edit::PasteBar);
        s.bars[1] = s.bars[0].clone();
        s.tracks[1].tuning.swap(0, 1);
        rejected(&mut h, &mut s, dest, Edit::PasteBar);
        s.tracks[1].tuning.swap(0, 1);
        s.tracks[1].capo += 1;
        rejected(&mut h, &mut s, dest, Edit::PasteBar);
        s.tracks[1].capo -= 1;
        s.tracks[1].percussion = true;
        rejected(&mut h, &mut s, dest, Edit::PasteBar);
        assert!(h.copy_bar(&s, dest).is_err()); // previous valid clipboard survives
        s.tracks[1].percussion = false;
        assert_eq!(h.apply(&mut s, dest, Edit::PasteBar), Ok(dest));
        assert_eq!(beats(&s, dest), beats(&s, a));
    }

    #[test]
    fn refuses_to_silently_change_tied_frets_in_this_or_a_later_bar() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        let tie = TabNote {
            tie: true,
            ..note(1, 7)
        };
        let next = Cell { bar: 1, ..a };
        s.tracks[0].bars[1] = bar(vec![beat(1, vec![tie.clone()])]);
        for (cell, e) in [
            (a, Edit::SetFret(8)),
            (a, Edit::MoveToString(2)),
            (a, Edit::Delete),
            (cell(1, 1), Edit::Insert(12)),
            (next, Edit::SetFret(5)),
        ] {
            rejected(&mut h, &mut s, cell, e);
        }
        h.copy_bar(&s, next).unwrap();
        rejected(&mut h, &mut s, a, Edit::PasteBar); // no fret preceding the pasted continuation
        s.tracks[0].bars[0].voices[0][1].notes.push(tie);
        rejected(&mut h, &mut s, a, Edit::Transpose(1));
        h.apply(&mut s, a, Edit::Hammer(true)).unwrap(); // doesn't change the tied fret
    }

    #[test]
    fn history_restores_exact_cells_dirty_state_and_redo_branches() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        let initial = music(&s);
        let moved = h.apply(&mut s, a, Edit::MoveToString(3)).unwrap();
        let first = music(&s);
        let b = Cell {
            bar: 1,
            ..cell(0, 6)
        };
        h.apply(&mut s, b, Edit::SetFret(9)).unwrap();
        let second = music(&s);
        assert!(h.dirty() && h.can_undo() && !h.can_redo());
        assert_eq!(h.undo(&mut s), Some(b));
        assert_eq!(music(&s), first);
        assert_eq!(h.undo(&mut s), Some(a));
        assert_eq!(music(&s), initial);
        assert!(!h.dirty() && !h.can_undo() && h.can_redo());
        assert_eq!(h.redo(&mut s), Some(moved));
        assert_eq!(music(&s), first);
        assert_eq!(h.redo(&mut s), Some(b));
        assert_eq!(music(&s), second);
        h.undo(&mut s).unwrap();
        // Copy, failure and no-op must all keep the pending redo.
        h.copy_bar(&s, moved).unwrap();
        rejected(&mut h, &mut s, moved, Edit::SetFret(-1));
        h.apply(&mut s, moved, Edit::MoveToString(3)).unwrap();
        assert!(h.can_redo());
        h.apply(&mut s, moved, Edit::SetPosition { string: 1, fret: 7 })
            .unwrap();
        assert_eq!(music(&s), initial);
        assert!(!h.dirty() && h.can_undo() && !h.can_redo());
        assert_eq!(h.undo(&mut s), Some(moved));
        assert_eq!(music(&s), first);
        assert!(h.dirty());
        assert_eq!(h.redo(&mut s), Some(a));
        assert!(!h.dirty());
    }

    #[test]
    fn history_is_bounded_without_losing_the_clean_baseline() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        for i in 0..=HISTORY_LIMIT {
            h.apply(&mut s, a, Edit::SetFret(8 + (i % 2) as i16))
                .unwrap();
        }
        let mut count = 0;
        while h.undo(&mut s).is_some() {
            count += 1;
        }
        assert_eq!(count, HISTORY_LIMIT);
        assert_eq!(get(&s, a).fret, 8); // the first action was evicted
        assert!(h.dirty() && !h.can_undo() && h.can_redo());
        h.apply(&mut s, a, Edit::SetFret(7)).unwrap();
        assert!(!h.dirty() && h.can_undo() && !h.can_redo());
        assert!(h.originals.is_empty());
    }

    #[test]
    fn cross_voice_ties_are_consulted_but_the_second_voice_is_never_changed() {
        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        let tied = TabNote {
            tie: true,
            ..note(1, 7)
        };
        s.tracks[0].bars[1]
            .voices
            .push(vec![beat(1, vec![tied.clone()])]);
        rejected(&mut h, &mut s, a, Edit::SetFret(12)); // secondary tie would inherit 12
        // A later attack in the secondary voice now supplies the tied fret.
        let other = vec![
            beat(2, vec![]),
            TabBeat {
                start: 1920,
                ..beat(2, vec![note(1, 7)])
            },
        ];
        s.tracks[0].bars[0].voices.push(other.clone());
        s.tracks[0].bars[1].voices[0][0].notes.push(tied);
        h.apply(&mut s, a, Edit::SetFret(12)).unwrap();
        h.apply(
            &mut s,
            Cell {
                bar: 1,
                ..cell(0, 6)
            },
            Edit::SetFret(5),
        )
        .unwrap();
        assert_eq!(s.tracks[0].bars[0].voices[1], other);
        // At simultaneous attacks, a tie prefers a predecessor in its own voice.
        let main = vec![beat(1, vec![note(1, 12)])];
        let second = vec![beat(1, vec![note(1, 7)])];
        let voices = [main.as_slice(), second.as_slice()];
        assert_eq!(last_fret(voices.into_iter(), 1, 0), Some(12));
        assert_eq!(last_fret(voices.into_iter(), 1, 1), Some(7));
    }

    #[test]
    fn note_insertion_keeps_beat_tapping_and_resizes_respect_the_gp5_voice_limit() {
        let (mut s, mut h) = (score(), EditHistory::default());
        s.tracks[0].bars[0].voices[0][0].notes[0].tap = true;
        let new = cell(0, 4);
        h.apply(&mut s, new, Edit::Insert(2)).unwrap();
        assert!(get(&s, new).tap);
        let mut s = score();
        let mut h = EditHistory::default();
        s.bars[0].numerator = 9;
        let mut voice = vec![beat(128, vec![]); 256];
        voice[0] = beat(64, vec![note(1, 1)]);
        s.tracks[0].bars[0] = bar(voice);
        let at = cell(0, 1);
        h.apply(&mut s, at, Edit::Duration(128)).unwrap();
        let v = beats(&s, at);
        assert_eq!(v.len(), 256); // 30 freed ticks + adjacent 30-tick rest
        assert_eq!((v[1].start, v[1].duration, v[1].value), (30, 60, 64));
        assert_eq!(h.undo(&mut s), Some(at));
        s.tracks[0].bars[0].voices[0][1].notes.push(note(2, 2));
        rejected(&mut h, &mut s, at, Edit::Duration(128)); // can't reclaim a beat across this attack

        let (mut s, mut h) = (score(), EditHistory::default());
        s.tracks[0].bars[0] = bar(vec![
            rhythm(16, false, Some(7), 137, vec![note(1, 1)]),
            rhythm(32, false, Some(7), 68, vec![]),
            beat(4, vec![note(2, 4)]),
        ]);
        // The freed 69 ticks alone can't be written; 69 + 68 is an exact
        // 7:4 sixteenth rest. The next attack must still start at tick 205.
        let original = music(&s);
        h.apply(&mut s, at, Edit::Duration(32)).unwrap();
        let v = beats(&s, at);
        assert_eq!(v[0].duration, 68);
        assert_eq!(v[1], TabBeat { start: 68, ..rhythm(16, false, Some(7), 137, vec![]) });
        assert_eq!((v[2].start, &v[2].notes), (205, &vec![note(2, 4)]));
        assert_eq!(h.undo(&mut s), Some(at));
        assert_eq!(music(&s), original);
        assert!(!h.dirty());
    }

    fn assert_full_bar_invariants(s: &Score) {
        for t in &s.tracks {
            for (i, bar) in t.bars.iter().enumerate() {
                let mut start = 0;
                for beat in &bar.voices[0] {
                    assert_eq!(beat.start, start);
                    assert!(beat.value.is_power_of_two() && beat.value <= 128);
                    let mut duration = 3840 / i64::from(beat.value);
                    if beat.dotted {
                        duration += duration / 2;
                    }
                    if let Some(n) = beat.tuplet {
                        let times = match n {
                            3 => 2,
                            5..=7 => 4,
                            9..=13 => 8,
                            _ => panic!("bad tuplet {n}"),
                        };
                        duration = duration * times / i64::from(n);
                    }
                    assert_eq!(beat.duration, duration);
                    start += duration;
                    assert_eq!(beat.palm_mute, beat.notes.iter().any(|n| n.palm_mute));
                    assert_eq!(beat.let_ring, beat.notes.iter().any(|n| n.let_ring));
                    let mut seen = std::collections::BTreeSet::new();
                    for n in &beat.notes {
                        assert!(seen.insert(n.string), "duplicate string");
                        assert!((1..=t.tuning.len()).contains(&usize::from(n.string)));
                        assert!((0..=99).contains(&n.fret));
                        let shift = match n.harmonic {
                            Some(Harmonic::Pinch) => 19,
                            Some(Harmonic::Artificial | Harmonic::Tapped) => 12,
                            _ => 0,
                        };
                        let sounding = i32::from(t.tuning[usize::from(n.string) - 1])
                            + t.capo
                            + n.semitones()
                            + shift;
                        assert!((0..=127).contains(&sounding));
                    }
                }
                assert_eq!(start, s.bars[i].length_ticks(), "a full bar must stay full");
            }
        }
    }

    #[test]
    fn deterministic_edit_sequences_preserve_invariants_and_undo_exactly() {
        struct Rng(u64);
        impl Rng {
            fn below(&mut self, n: usize) -> usize {
                self.0 = self
                    .0
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (self.0 >> 32) as usize % n
            }
        }
        let (mut changed, mut errors) = (0, 0);
        for seed in 1..=16 {
            let (mut rng, mut s, mut h) = (Rng(seed), score(), EditHistory::default());
            s.tracks.push(s.tracks[0].clone());
            h.copy_bar(&s, cell(0, 1)).unwrap();
            let initial = music(&s);
            let mut states = vec![initial.clone()]; // independent whole-score oracle
            let mut selections: Vec<(Cell, Cell)> = vec![];
            let mut cursor = 0;
            for _ in 0..96 {
                // even an all-success path fits in the history window
                let track = rng.below(2);
                let bar = rng.below(2);
                let v = &s.tracks[track].bars[bar].voices[0];
                let beat = rng.below(v.len());
                let notes = &v[beat].notes;
                let string = if !notes.is_empty() && rng.below(3) != 0 {
                    notes[rng.below(notes.len())].string
                } else {
                    (1 + rng.below(6)) as u8
                };
                let at = Cell {
                    track,
                    bar,
                    beat,
                    string,
                };
                match rng.below(12) {
                    0 => {
                        let got = h.undo(&mut s);
                        if cursor == 0 {
                            assert_eq!(got, None);
                        } else {
                            cursor -= 1;
                            assert_eq!(got, Some(selections[cursor].0));
                        }
                    }
                    1 => {
                        let got = h.redo(&mut s);
                        if cursor == selections.len() {
                            assert_eq!(got, None);
                        } else {
                            assert_eq!(got, Some(selections[cursor].1));
                            cursor += 1;
                        }
                    }
                    2 => h.copy_bar(&s, at).unwrap(),
                    _ => {
                        let fret = rng.below(28) as i16 - 2;
                        let dest = (1 + rng.below(7)) as u8;
                        let on = rng.below(2) == 0;
                        let edit = match rng.below(13) {
                            0 => Edit::SetFret(fret),
                            1 => Edit::SetPosition { string: dest, fret },
                            2 => Edit::MoveToString(dest),
                            3 => Edit::Transpose(rng.below(9) as i16 - 4),
                            4 => Edit::Delete,
                            5 => Edit::Insert(fret),
                            6 => Edit::Duration([1, 2, 3, 4, 8, 16, 32][rng.below(7)]),
                            7 => Edit::Bend(on.then(|| Bend::up(4, true))),
                            8 => Edit::Slide(on.then_some(SlideOut::Legato)),
                            9 => Edit::Hammer(on),
                            10 => Edit::PalmMute(on),
                            11 => Edit::Harmonic(
                                [
                                    None,
                                    Some(Harmonic::Natural),
                                    Some(Harmonic::Tapped),
                                    Some(Harmonic::Pinch),
                                ][rng.below(4)],
                            ),
                            _ => Edit::PasteBar,
                        };
                        match h.apply(&mut s, at, edit) {
                            Err(_) => errors += 1,
                            Ok(after) => {
                                assert!(
                                    after.beat < beats(&s, after).len()
                                        && (1..=6).contains(&after.string)
                                );
                                let now = music(&s);
                                if now != states[cursor] {
                                    changed += 1;
                                    selections.truncate(cursor);
                                    states.truncate(cursor + 1);
                                    selections.push((at, after));
                                    states.push(now);
                                    cursor += 1;
                                }
                            }
                        }
                    }
                }
                assert_eq!(music(&s), states[cursor], "seed {seed}, action {cursor}");
                assert_eq!(h.dirty(), states[cursor] != initial);
                assert_eq!(
                    (h.can_undo(), h.can_redo()),
                    (cursor > 0, cursor < selections.len())
                );
                assert_full_bar_invariants(&s);
            }
            for i in (0..cursor).rev() {
                assert_eq!(h.undo(&mut s), Some(selections[i].0));
                assert_eq!(music(&s), states[i]);
            }
            assert!(!h.can_undo() && !h.dirty());
            assert_eq!(music(&s), initial);
            for (i, &(_, after)) in selections.iter().enumerate() {
                assert_eq!(h.redo(&mut s), Some(after));
                assert_eq!(music(&s), states[i + 1]);
            }
            assert!(!h.can_redo());
        }
        assert!(
            changed > 200 && errors > 200,
            "changed {changed}, rejected {errors}"
        );
    }

    #[test]
    fn edited_main_voices_survive_a_real_gp5_round_trip() {
        use crate::shared::tab::{export::score_to_gp5, import::load_score_bytes};

        let (mut s, mut h) = (score(), EditHistory::default());
        let a = cell(0, 1);
        let original = TabNote {
            ghost: true,
            vibrato: true,
            slide_in: Some(SlideIn::FromAbove),
            let_ring: true,
            staccato: true,
            ..note(1, 7)
        };
        s.tracks[0].bars[0] = bar(vec![
            TabBeat {
                text: "Solo".into(),
                ..rhythm(
                    4,
                    false,
                    Some(3),
                    640,
                    vec![original.clone(), note(3, 9), note(6, 0)],
                )
            },
            rhythm(8, false, Some(3), 320, vec![]),
            beat(4, vec![]),
            rhythm(
                4,
                true,
                None,
                1440,
                vec![TabNote {
                    tap: true,
                    ..note(2, 8)
                }],
            ),
            beat(8, vec![]),
        ]);
        let bend = Bend {
            points: vec![(0, 0), (3, 2), (6, 4), (9, 4), (12, 0)],
        };
        h.apply(&mut s, a, Edit::SetFret(9)).unwrap();
        let solo = h.apply(&mut s, a, Edit::MoveToString(2)).unwrap();
        for edit in [
            Edit::Transpose(2),
            Edit::Bend(Some(bend.clone())),
            Edit::Slide(Some(SlideOut::Legato)),
            Edit::Hammer(true),
            Edit::PalmMute(true),
            Edit::Harmonic(Some(Harmonic::Pinch)),
        ] {
            h.apply(&mut s, solo, edit).unwrap();
        }
        h.apply(&mut s, cell(0, 6), Edit::SetPosition { string: 4, fret: 2 })
            .unwrap();
        h.apply(&mut s, cell(0, 3), Edit::Delete).unwrap();
        h.apply(&mut s, a, Edit::Insert(7)).unwrap();
        h.apply(&mut s, a, Edit::Harmonic(Some(Harmonic::Natural)))
            .unwrap();
        h.apply(&mut s, solo, Edit::Duration(8)).unwrap(); // 640 -> 320, still a triplet
        h.apply(&mut s, cell(4, 2), Edit::Duration(8)).unwrap(); // 1440 -> 720, still dotted
        h.apply(&mut s, cell(4, 2), Edit::Harmonic(Some(Harmonic::Tapped)))
            .unwrap();
        h.apply(&mut s, cell(4, 5), Edit::Insert(3)).unwrap();
        assert!(get(&s, cell(4, 5)).tap);
        h.copy_bar(&s, a).unwrap();
        h.apply(&mut s, Cell { bar: 1, ..a }, Edit::PasteBar)
            .unwrap();
        let v = beats(&s, a);
        assert_eq!(
            v[0].notes,
            vec![
                TabNote {
                    harmonic: Some(Harmonic::Natural),
                    ..note(1, 7)
                },
                TabNote {
                    string: 2,
                    fret: 16,
                    bend: Some(bend),
                    slide: Some(SlideOut::Legato),
                    hammer: true,
                    palm_mute: true,
                    harmonic: Some(Harmonic::Pinch),
                    ..original
                },
                note(4, 2)
            ]
        );
        let timing: Vec<_> = v
            .iter()
            .map(|b| (b.start, b.duration, b.value, b.dotted, b.tuplet))
            .collect();
        assert_eq!(
            timing,
            [
                (0, 320, 8, false, Some(3)),
                (320, 320, 8, false, Some(3)),
                (640, 320, 8, false, Some(3)),
                (960, 960, 4, false, None),
                (1920, 720, 8, true, None),
                (2640, 720, 8, true, None),
                (3360, 480, 8, false, None)
            ]
        );
        let bytes = score_to_gp5(&s).unwrap();
        let back = load_score_bytes(&bytes, Some("gp5")).unwrap();
        assert_eq!(back.tracks.len(), 1);
        assert_eq!(back.bars.len(), 2);
        assert_eq!(back.tracks[0].capo, 2);
        assert_eq!(back.tracks[0].tuning, s.tracks[0].tuning);
        for i in 0..2 {
            assert_eq!((back.bars[i].numerator, back.bars[i].denominator), (4, 4));
            assert_eq!(
                back.tracks[0].bars[i].voices[0], v,
                "entire edited voice after GP5, bar {i}"
            );
        }
    }
}
