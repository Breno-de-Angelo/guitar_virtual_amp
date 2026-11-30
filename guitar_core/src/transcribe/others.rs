//! Tracks for the separator's other stems: piano, everything else
//! ("other": strings, synths, organ...) and the vocal melody, so a song
//! gets one track per instrument the separator heard. Guitar and bass have
//! their own stages in [`super`].
//!
//! A stem becomes a track only when it holds a real part: separators
//! always write every stem, and an absent instrument comes out as silence
//! or faint bleed. Notes come from Basic Pitch (it was trained on many
//! instruments, the guitar CRNN wasn't); notes of "other" that the guitar
//! or bass tracks already have (same pitch, same onset) are bleed and
//! dropped, and the vocal line is reduced to one note at a time.

use super::basic_pitch::{NoteEstimate, NoteParams};

#[cfg(test)]
mod eval_voice_tracks;

/// A separator stem that can become a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OtherStem {
    Piano,
    Other,
    Vocals,
}

impl OtherStem {
    pub const ALL: [OtherStem; 3] = [OtherStem::Piano, OtherStem::Other, OtherStem::Vocals];

    /// File stem the separators write (`Stems::path`).
    pub fn stem(self) -> &'static str {
        match self {
            OtherStem::Piano => "piano",
            OtherStem::Other => "other",
            OtherStem::Vocals => "vocals",
        }
    }

    /// Track name written into the tab. Stored, never translated; it has
    /// to be one `shared::tab::import::guess_program` maps to this sound.
    pub fn track_name(self) -> &'static str {
        match self {
            OtherStem::Piano => "Piano (IA)",
            OtherStem::Other => "Cordas/synth (IA)",
            OtherStem::Vocals => "Voz (IA)",
        }
    }

    /// General MIDI program (0-based): piano, string ensemble, voice oohs.
    pub fn program(self) -> u8 {
        match self {
            OtherStem::Piano => 0,
            OtherStem::Other => 48,
            OtherStem::Vocals => 53,
        }
    }

    pub fn note_params(self) -> NoteParams {
        match self {
            // Sustained parts: short blips are attack noise or bleed.
            OtherStem::Piano | OtherStem::Other => NoteParams {
                onset_threshold: 0.5,
                frame_threshold: 0.3,
                min_frames: 8,
                energy_tolerance: 11,
                min_pitch: 36,
                max_pitch: 102,
            },
            // Sung notes glide and wobble: a lower onset threshold and
            // more slack keep one syllable one note.
            OtherStem::Vocals => NoteParams {
                onset_threshold: 0.45,
                frame_threshold: 0.3,
                min_frames: 8,
                energy_tolerance: 15,
                min_pitch: 40,
                max_pitch: 88,
            },
        }
    }
}

/// A stem needs this share of the mix's energy (-20 dB) to be a part
/// rather than bleed.
pub const MIN_ENERGY_SHARE: f64 = 0.01;
/// ...and this many notes after bleed removal.
pub const MIN_NOTES: usize = 20;

/// Mean power of `stem` relative to `mix` (any sample rates).
pub fn energy_share(stem: &[f32], mix: &[f32]) -> f64 {
    let power =
        |x: &[f32]| x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64;
    power(stem) / power(mix).max(1e-12)
}

/// Drops notes that `others` (the guitar and bass tracks) already have:
/// same pitch with onsets within 50 ms. Separators leave some of a loud
/// guitar in "other", and Basic Pitch hears it there too.
pub fn drop_bleed(notes: Vec<NoteEstimate>, others: &[&[NoteEstimate]]) -> Vec<NoteEstimate> {
    let mut sorted: Vec<&NoteEstimate> = others.iter().flat_map(|n| n.iter()).collect();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    notes
        .into_iter()
        .filter(|n| {
            let from = sorted.partition_point(|o| o.start < n.start - 0.05);
            !sorted[from..]
                .iter()
                .take_while(|o| o.start <= n.start + 0.05)
                .any(|o| o.pitch == n.pitch)
        })
        .collect()
}

/// One note at a time: of notes starting within 35 ms the strongest
/// (amplitude times length, so a loud blip doesn't beat a sung note)
/// stays, and every note ends where the next one starts. Notes left
/// shorter than 60 ms are dropped.
pub fn monophonic(mut notes: Vec<NoteEstimate>) -> Vec<NoteEstimate> {
    notes.sort_by(|a, b| a.start.total_cmp(&b.start));
    let strength = |n: &NoteEstimate| n.amplitude as f64 * (n.end - n.start);
    let mut kept: Vec<NoteEstimate> = Vec::with_capacity(notes.len());
    for n in notes {
        match kept.last_mut() {
            Some(last) if n.start - last.start < 0.035 => {
                if strength(&n) > strength(last) {
                    *last = n;
                }
            }
            _ => kept.push(n),
        }
    }
    for i in 1..kept.len() {
        let next = kept[i].start;
        if kept[i - 1].end > next {
            kept[i - 1].end = next;
        }
    }
    kept.retain(|n| n.end - n.start >= 0.06);
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(start: f64, end: f64, pitch: u8, amplitude: f32) -> NoteEstimate {
        NoteEstimate {
            start,
            end,
            pitch,
            amplitude,
        }
    }

    #[test]
    fn bleed_from_the_guitar_is_dropped() {
        let guitar = vec![n(1.0, 1.5, 64, 0.9), n(2.0, 2.5, 67, 0.9)];
        let other = vec![
            n(1.02, 1.4, 64, 0.3), // the guitar's note, heard in "other"
            n(1.0, 3.0, 60, 0.6),  // a string pad under it
            n(2.2, 2.6, 67, 0.4),  // same pitch, later: a real note
        ];
        let kept = drop_bleed(other, &[&guitar]);
        assert_eq!(kept.iter().map(|k| k.pitch).collect::<Vec<_>>(), vec![60, 67]);
    }

    #[test]
    fn the_vocal_line_is_one_note_at_a_time() {
        let line = monophonic(vec![
            n(0.0, 0.6, 60, 0.5),
            n(0.01, 0.4, 72, 0.2), // an overtone starting with it
            n(0.5, 1.0, 62, 0.6),  // the next syllable cuts the first
            n(0.98, 1.01, 64, 0.9), // a loud 30 ms blip
            n(1.01, 1.5, 65, 0.5),
        ]);
        let got: Vec<(u8, f64)> = line.iter().map(|n| (n.pitch, n.end)).collect();
        assert_eq!(got, vec![(60, 0.5), (62, 1.0), (65, 1.5)]);
    }

    #[test]
    fn energy_share_is_relative_to_the_mix() {
        let mix = vec![1.0f32; 100];
        let stem = vec![0.1f32; 300]; // another rate, same power
        assert!((energy_share(&stem, &mix) - 0.01).abs() < 1e-9);
    }
}
