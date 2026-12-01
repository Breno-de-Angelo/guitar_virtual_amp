//! Simplified, playback- and rendering-oriented score model.
//!
//! The `guitarpro` crate's `Song` mirrors the Guitar Pro file layout closely
//! (and differs subtly between GP3-5 and GPIF-based GP6+ files). Everything
//! downstream (tab rendering, synth event scheduling, audio sync) only needs a
//! small subset of it, so `import` flattens a `Song` into these types once at
//! load time. That keeps format quirks in one place.

/// Ticks per quarter note, matching Guitar Pro's internal resolution.
pub const TICKS_PER_QUARTER: i64 = 960;

/// One full score: header bars shared by every track, plus the tracks.
#[derive(Clone, Debug, Default)]
pub struct Score {
    pub title: String,
    pub artist: String,
    /// Tempo at the start of the song, in quarter notes per minute.
    pub initial_tempo: f64,
    pub bars: Vec<MasterBar>,
    pub tracks: Vec<ScoreTrack>,
    /// Guitar Pro 8 audio sync anchors (empty for every other format).
    pub sync_points: Vec<FileSyncPoint>,
    /// Guitar Pro 8 embedded backing track (raw, still-encoded audio bytes).
    pub backing_audio: Option<Vec<u8>>,
}

/// Per-bar data shared by every track ("measure header" in GP terms).
#[derive(Clone, Debug, Default)]
pub struct MasterBar {
    pub numerator: u32,
    pub denominator: u32,
    /// Tempo changes inside this bar: `(tick offset from bar start, bpm)`,
    /// sorted by tick. Empty means "keep whatever tempo was playing".
    pub tempo_changes: Vec<(i64, f64)>,
    pub repeat_open: bool,
    /// How many times playback jumps back to the matching repeat-open bar
    /// when it reaches the end of this bar (0 = not a repeat-close bar).
    pub repeat_jumps: u32,
    /// Alternate-ending bitmask: bit `n` set means "played on pass `n + 1`".
    /// 0 means the bar is played on every pass.
    pub alternatives: u8,
    pub marker: Option<String>,
    /// Key signature in fifths: -7 (seven flats) to 7 (seven sharps).
    pub key_fifths: i8,
}

impl MasterBar {
    /// Nominal length of the bar in ticks, from its time signature.
    pub fn length_ticks(&self) -> i64 {
        let den = self.denominator.max(1) as i64;
        self.numerator.max(1) as i64 * TICKS_PER_QUARTER * 4 / den
    }
}

#[derive(Clone, Debug, Default)]
pub struct ScoreTrack {
    pub name: String,
    /// Open-string MIDI pitches, index 0 = string 1 (the highest-pitched).
    pub tuning: Vec<u8>,
    pub percussion: bool,
    /// General MIDI program (0-127).
    pub program: u8,
    /// Capo fret; added to every fret number to get the sounding pitch.
    pub capo: i32,
    /// MIDI volume 0-127 from the file's mixer settings.
    pub volume: u8,
    /// Opening amp/effect settings from a GPIF file, independent of synth playback.
    pub file_tone: Option<super::rse::FileTone>,
    /// One entry per `Score::bars` element.
    pub bars: Vec<TrackBar>,
}

impl ScoreTrack {
    pub fn string_count(&self) -> usize {
        self.tuning.len().max(1)
    }
}

#[derive(Clone, Debug, Default)]
pub struct TrackBar {
    /// Voices in file order; voice 0 is the main one drawn on the tab.
    pub voices: Vec<Vec<TabBeat>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabBeat {
    /// Offset from the start of the bar, in ticks.
    pub start: i64,
    /// Duration in ticks (dots and tuplets already applied).
    pub duration: i64,
    /// Notated base value: 1 = whole, 2 = half, 4 = quarter, 8 = eighth...
    pub value: u16,
    pub dotted: bool,
    /// Tuplet "enters" count (3 for a triplet), when the beat is in a tuplet.
    pub tuplet: Option<u8>,
    pub notes: Vec<TabNote>,
    /// Text shown above the beat (palm mute, let ring, beat text).
    pub palm_mute: bool,
    pub let_ring: bool,
    pub text: String,
}

impl TabBeat {
    pub fn is_rest(&self) -> bool {
        self.notes.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabNote {
    /// 1-based string number (1 = highest-pitched string).
    pub string: u8,
    /// Fret number; for percussion tracks this is the GM drum key instead.
    pub fret: i16,
    pub velocity: u8,
    /// Continues the previous note on the same string instead of re-picking.
    pub tie: bool,
    pub dead: bool,
    pub ghost: bool,
    /// Hammer-on or pull-off into the next note on the string.
    pub hammer: bool,
    /// Slide out of the note: into the next one, or off into nothing.
    pub slide: Option<SlideOut>,
    /// Slide into the note from an unpitched start.
    pub slide_in: Option<SlideIn>,
    pub bend: Option<Bend>,
    pub vibrato: bool,
    pub harmonic: Option<Harmonic>,
    pub palm_mute: bool,
    pub let_ring: bool,
    pub staccato: bool,
    /// Tapped with the picking hand.
    pub tap: bool,
}

impl TabNote {
    /// Semitones above the open string the note sounds: its fret, except
    /// for a natural harmonic, which sounds the partial its fret touches
    /// (`<12>` an octave up, `<7>` an octave and a fifth...).
    pub fn semitones(&self) -> i32 {
        let fret = self.fret as i32;
        if self.harmonic != Some(Harmonic::Natural) {
            return fret;
        }
        match fret {
            12 => 12,
            7 | 19 => 19,
            5 | 24 => 24,
            4 | 9 | 16 => 28,
            3 => 31,
            f => f + 12,
        }
    }
}

/// How a note slides out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlideOut {
    /// Into the next note, which is picked again.
    Shift,
    /// Into the next note, which isn't picked.
    Legato,
    /// Off the note, downwards.
    Down,
    /// Off the note, upwards.
    Up,
}

impl SlideOut {
    /// Slides into the next note (rather than off into nothing).
    pub fn to_next(self) -> bool {
        matches!(self, SlideOut::Shift | SlideOut::Legato)
    }
}

/// Where a slide into a note comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlideIn {
    FromBelow,
    FromAbove,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Harmonic {
    /// Touching the string over a fret (written `<12>`).
    Natural,
    /// Fretted, then touched 12 frets higher (A.H.).
    Artificial,
    /// The picking thumb grazes the string (P.H.).
    Pinch,
    /// Tapped 12 frets above the fretted note (T.H.).
    Tapped,
    /// Half pinch, half normal (S.H.).
    Semi,
}

impl Harmonic {
    /// Label written above the note (natural harmonics have none).
    pub fn label(self) -> Option<&'static str> {
        match self {
            Harmonic::Natural => None,
            Harmonic::Artificial => Some("A.H."),
            Harmonic::Pinch => Some("P.H."),
            Harmonic::Tapped => Some("T.H."),
            Harmonic::Semi => Some("S.H."),
        }
    }
}

/// A bend's shape, like Guitar Pro's: points `(position, height)` with the
/// position from 0 (the attack) to [`Bend::END`] (the end of the note) and
/// the height in quarter tones (4 = whole step), sorted by position.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bend {
    pub points: Vec<(u8, u8)>,
}

/// One move of a bend, for drawing: from `from` to `to` quarter tones,
/// between two positions of the note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BendMove {
    pub start: u8,
    pub end: u8,
    pub from: u8,
    pub to: u8,
}

impl Bend {
    pub const END: u8 = 12;

    /// Up `height` quarter tones from the fretted pitch and held, or back
    /// down halfway through the note when `release`.
    pub fn up(height: u8, release: bool) -> Self {
        let points = if release {
            vec![(0, 0), (3, height), (6, height), (9, 0), (Self::END, 0)]
        } else {
            vec![(0, 0), (6, height), (Self::END, height)]
        };
        Self { points }
    }

    /// Highest point, in quarter tones.
    pub fn peak(&self) -> u8 {
        self.points.iter().map(|p| p.1).max().unwrap_or(0)
    }

    /// Height when the note is struck (a pre-bend when above 0).
    pub fn prebend(&self) -> u8 {
        self.points.first().map_or(0, |p| p.1)
    }

    /// Comes back down from its peak before the note ends.
    pub fn released(&self) -> bool {
        self.points.last().is_some_and(|p| p.1 < self.peak())
    }

    /// The rises and falls, in order, with holds dropped.
    pub fn moves(&self) -> Vec<BendMove> {
        let mut moves: Vec<BendMove> = Vec::new();
        for w in self.points.windows(2) {
            let ((start, from), (end, to)) = (w[0], w[1]);
            if from == to {
                continue;
            }
            // Consecutive steps the same way are one move.
            if let Some(last) = moves.last_mut()
                && last.end == start
                && (last.to > last.from) == (to > from)
            {
                last.end = end;
                last.to = to;
                continue;
            }
            moves.push(BendMove { start, end, from, to });
        }
        moves
    }
}

/// How a bend height is written: "¼", "½", "full", "1½", "2"...
pub fn bend_label(quarter_tones: u8) -> String {
    let whole = quarter_tones / 4;
    let frac = match quarter_tones % 4 {
        1 => "¼",
        2 => "½",
        3 => "¾",
        _ => "",
    };
    match (whole, frac) {
        (0, "") => "0".into(),
        (1, "") => "full".into(),
        (0, f) => f.into(),
        (w, f) => format!("{w}{f}"),
    }
}

/// A Guitar Pro 8 sync point: "occurrence `occurrence` of bar `bar` starts at
/// `audio_secs` in the embedded backing track".
#[derive(Clone, Debug, PartialEq)]
pub struct FileSyncPoint {
    pub bar: usize,
    pub occurrence: usize,
    pub audio_secs: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bend_heights_are_written_like_guitar_pro() {
        let labels: Vec<String> = [1, 2, 3, 4, 6, 8, 10].into_iter().map(bend_label).collect();
        assert_eq!(labels, ["¼", "½", "¾", "full", "1½", "2", "2½"]);
    }

    #[test]
    fn bend_moves_join_steps_and_drop_holds() {
        let bend = Bend { points: vec![(0, 0), (2, 2), (3, 4), (6, 4), (9, 0), (10, 0), (12, 4)] };
        let moves: Vec<(u8, u8)> = bend.moves().iter().map(|m| (m.from, m.to)).collect();
        assert_eq!(moves, vec![(0, 4), (4, 0), (0, 4)]);
        assert!(!bend.released() && bend.prebend() == 0 && bend.peak() == 4);
        let pre = Bend { points: vec![(0, 2), (6, 2), (12, 0)] };
        assert!(pre.released() && pre.prebend() == 2);
        assert_eq!(Bend::up(4, true).moves().len(), 2);
    }

    #[test]
    fn natural_harmonics_sound_the_partial_they_touch() {
        let note = |fret, harmonic| TabNote { fret, harmonic, ..Default::default() };
        assert_eq!(note(7, None).semitones(), 7);
        assert_eq!(note(12, Some(Harmonic::Natural)).semitones(), 12);
        assert_eq!(note(7, Some(Harmonic::Natural)).semitones(), 19);
        assert_eq!(note(5, Some(Harmonic::Natural)).semitones(), 24);
        // Other harmonics are fretted where they are written.
        assert_eq!(note(7, Some(Harmonic::Pinch)).semitones(), 7);
    }
}
