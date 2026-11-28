//! Chord names from the notes of a beat, as chord symbols ("Am", "G7",
//! "C/E", "E5"), for the labels above the tab and notation.

use super::model::{ScoreTrack, TabBeat};

/// A recognised chord: root and bass as pitch classes (C = 0) and the
/// quality written after the root ("" for major, "m7", "sus4"...).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub root: u8,
    pub bass: u8,
    pub quality: &'static str,
}

/// Interval sets (semitones above the root) and their symbols, simplest
/// first so that the plainest reading of a set wins. Sevenths and ninths
/// also match without their fifth, the way guitarists often voice them.
const QUALITIES: &[(&[u8], &str)] = &[
    (&[0, 4, 7], ""),
    (&[0, 3, 7], "m"),
    (&[0, 7], "5"),
    (&[0, 4, 7, 10], "7"),
    (&[0, 4, 10], "7"),
    (&[0, 3, 7, 10], "m7"),
    (&[0, 3, 10], "m7"),
    (&[0, 4, 7, 11], "maj7"),
    (&[0, 4, 11], "maj7"),
    (&[0, 5, 7], "sus4"),
    (&[0, 2, 7], "sus2"),
    (&[0, 3, 6], "dim"),
    (&[0, 4, 8], "aug"),
    (&[0, 4, 7, 9], "6"),
    (&[0, 3, 7, 9], "m6"),
    (&[0, 2, 4, 7], "add9"),
    (&[0, 2, 3, 7], "m(add9)"),
    (&[0, 5, 7, 10], "7sus4"),
    (&[0, 3, 6, 10], "m7(b5)"),
    (&[0, 3, 6, 9], "dim7"),
    (&[0, 3, 7, 11], "m(maj7)"),
    (&[0, 4, 8, 10], "7(#5)"),
    (&[0, 4, 6, 10], "7(b5)"),
    (&[0, 2, 4, 7, 10], "9"),
    (&[0, 2, 4, 10], "9"),
    (&[0, 2, 3, 7, 10], "m9"),
    (&[0, 2, 3, 10], "m9"),
    (&[0, 2, 4, 7, 11], "maj9"),
    (&[0, 2, 4, 7, 9], "6/9"),
    (&[0, 1, 4, 7, 10], "7(b9)"),
    (&[0, 3, 4, 7, 10], "7(#9)"),
];

/// Bit set of pitch classes.
fn mask(intervals: &[u8]) -> u16 {
    intervals.iter().fold(0, |m, &i| m | 1 << (i % 12))
}

/// `set` rotated so `root` becomes pitch class 0.
fn relative_to(set: u16, root: u8) -> u16 {
    let r = root as u32 % 12;
    (((set as u32) >> r | (set as u32) << (12 - r)) & 0xfff) as u16
}

/// Names the chord made by MIDI `pitches`, or `None` when they don't make
/// one (a single pitch class, a third alone, or a cluster with no common
/// name). A reading with the lowest note as the root is preferred; failing
/// that, the chord is written over its bass ("C/E"). Power chords only
/// count with the root in the bass: a fourth (B under E) is more often two
/// lines of a riff than an inverted E5.
pub fn identify(pitches: &[i32]) -> Option<Chord> {
    let bass = pitches.iter().min()?.rem_euclid(12) as u8;
    let set = pitches.iter().fold(0u16, |m, p| m | 1 << p.rem_euclid(12));
    if set.count_ones() < 2 {
        return None;
    }
    let roots = || (0..12u8).filter(|r| set & 1 << r != 0);
    let reading = |root: u8| {
        let rel = relative_to(set, root);
        QUALITIES.iter().position(|(intervals, _)| mask(intervals) == rel)
    };
    if let Some(q) = reading(bass) {
        return Some(Chord { root: bass, bass, quality: QUALITIES[q].1 });
    }
    roots()
        .filter_map(|root| reading(root).map(|q| (q, root)))
        .filter(|&(q, _)| QUALITIES[q].1 != "5")
        .min()
        .map(|(q, root)| Chord { root, bass, quality: QUALITIES[q].1 })
}

/// Pitch class names: sharps in sharp keys, flats in flat keys, and in C
/// the spellings guitar charts use most (C#, Eb, F#, Ab, Bb).
fn pitch_name(pc: u8, key_fifths: i8) -> &'static str {
    const SHARPS: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    const FLATS: [&str; 12] = ["C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B"];
    const NEUTRAL: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];
    let names = match key_fifths {
        f if f > 0 => &SHARPS,
        f if f < 0 => &FLATS,
        _ => &NEUTRAL,
    };
    names[pc as usize % 12]
}

impl Chord {
    /// The chord symbol, spelled for a key of `key_fifths` sharps (> 0) or
    /// flats (< 0). In C, a sharp or flat root sets the bass's spelling too
    /// (C#/G#, not C#/Ab).
    pub fn symbol(&self, key_fifths: i8) -> String {
        let root = pitch_name(self.root, key_fifths);
        let mut s = format!("{root}{}", self.quality);
        if self.bass != self.root {
            let bass_key = match key_fifths {
                0 if root.ends_with('#') => 1,
                0 if root.ends_with('b') => -1,
                k => k,
            };
            s.push('/');
            s.push_str(pitch_name(self.bass, bass_key));
        }
        s
    }
}

/// The chord a beat of `track` plays, from its sounding notes (dead notes
/// left out). Percussion has no chords.
pub fn beat_chord(track: &ScoreTrack, beat: &TabBeat) -> Option<Chord> {
    if track.percussion || beat.notes.len() < 2 {
        return None;
    }
    let pitches: Vec<i32> = beat
        .notes
        .iter()
        .filter(|n| !n.dead)
        .filter_map(|n| {
            let open = *track.tuning.get((n.string as usize).checked_sub(1)?)? as i32;
            Some(open + track.capo + n.fret as i32)
        })
        .collect();
    if pitches.len() < 2 { None } else { identify(&pitches) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::tab::model::TabNote;

    fn name(pitches: &[i32]) -> Option<String> {
        identify(pitches).map(|c| c.symbol(0))
    }

    #[test]
    fn open_chords_get_their_usual_names() {
        // Open E, A minor, C, G, D7 as played on a standard-tuned guitar.
        assert_eq!(name(&[40, 47, 52, 56, 59, 64]).as_deref(), Some("E"));
        assert_eq!(name(&[45, 52, 57, 60, 64]).as_deref(), Some("Am"));
        assert_eq!(name(&[48, 52, 55, 60, 64]).as_deref(), Some("C"));
        assert_eq!(name(&[43, 47, 50, 55, 59, 67]).as_deref(), Some("G"));
        assert_eq!(name(&[50, 57, 60, 66]).as_deref(), Some("D7"));
        assert_eq!(name(&[45, 52, 55, 60, 64]).as_deref(), Some("Am7"));
        assert_eq!(name(&[48, 52, 55, 59, 64]).as_deref(), Some("Cmaj7"));
    }

    #[test]
    fn power_chords_and_slash_chords() {
        assert_eq!(name(&[40, 47, 52]).as_deref(), Some("E5"));
        assert_eq!(name(&[45, 52]).as_deref(), Some("A5"));
        assert_eq!(name(&[47, 52]), None, "a fourth is not an inverted power chord");
        // C major over its third.
        assert_eq!(name(&[40, 48, 55, 60]).as_deref(), Some("C/E"));
        // The bass decides between C6 and Am7/C... and Am7.
        assert_eq!(name(&[48, 52, 55, 57]).as_deref(), Some("C6"));
        assert_eq!(name(&[45, 48, 52, 55]).as_deref(), Some("Am7"));
        // sus2 on the bass rather than a sus4 inversion.
        assert_eq!(name(&[50, 57, 64]).as_deref(), Some("Dsus2"));
    }

    #[test]
    fn non_chords_get_no_name() {
        assert_eq!(name(&[52]), None);
        assert_eq!(name(&[40, 52, 64]), None, "octaves");
        assert_eq!(name(&[60, 64]), None, "a third alone");
        assert_eq!(name(&[60, 61, 62]), None, "a cluster");
        assert_eq!(name(&[]), None);
    }

    #[test]
    fn spelling_follows_the_key_signature() {
        let bb = Chord { root: 10, bass: 10, quality: "" };
        assert_eq!(bb.symbol(-2), "Bb");
        assert_eq!(bb.symbol(0), "Bb");
        assert_eq!(bb.symbol(4), "A#");
        let fsharp_m = Chord { root: 6, bass: 6, quality: "m" };
        assert_eq!(fsharp_m.symbol(0), "F#m");
        assert_eq!(fsharp_m.symbol(-3), "Gbm");
        assert_eq!(Chord { root: 9, bass: 1, quality: "" }.symbol(3), "A/C#");
        assert_eq!(Chord { root: 1, bass: 8, quality: "m" }.symbol(0), "C#m/G#");
        assert_eq!(Chord { root: 3, bass: 10, quality: "" }.symbol(0), "Eb/Bb");
    }

    #[test]
    fn beats_use_sounding_pitches() {
        let track = ScoreTrack { tuning: vec![64, 59, 55, 50, 45, 40], capo: 2, ..Default::default() };
        let note = |string: u8, fret: i16| TabNote { string, fret, ..Default::default() };
        // An open-A-minor shape with a capo on 2 sounds B minor.
        let beat = TabBeat {
            notes: vec![note(5, 0), note(4, 2), note(3, 2), note(2, 1), note(1, 0)],
            ..Default::default()
        };
        assert_eq!(beat_chord(&track, &beat).map(|c| c.symbol(2)).as_deref(), Some("Bm"));
        let single = TabBeat { notes: vec![note(1, 0)], ..Default::default() };
        assert_eq!(beat_chord(&track, &single), None);
        let mut dead = beat.clone();
        dead.notes.iter_mut().skip(1).for_each(|n| n.dead = true);
        assert_eq!(beat_chord(&track, &dead), None, "one sounding note");
        let kit = ScoreTrack { percussion: true, ..track };
        assert_eq!(beat_chord(&kit, &beat), None);
    }
}
