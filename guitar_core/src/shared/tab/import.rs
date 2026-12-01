//! Loads Guitar Pro files (GP3, GP4, GP5, GPX, GP7/8) via the `guitarpro`
//! crate and flattens them into [`Score`].

use std::collections::HashMap;
use std::path::Path;

use guitarpro::model::legacy::effects::{BendEffect, HarmonicEffect};
use guitarpro::model::legacy::key_signature::Duration;
use guitarpro::{BeatStatus, BendType, HarmonicType, NoteType, SlapEffect, SlideType, Song};

use crate::shared::i18n::tr;
use crate::trf;

use super::model::{
    Bend, FileSyncPoint, Harmonic, MasterBar, Score, ScoreTrack, SlideIn, SlideOut, TabBeat,
    TabNote, TrackBar, TICKS_PER_QUARTER,
};

/// Sample rate Guitar Pro 8 uses for `SyncPoint` frame offsets.
const GP_SYNC_FRAME_RATE: f64 = 44_100.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabFormat {
    Gp3,
    Gp4,
    Gp5,
    Gpx,
    Gp,
}

/// File extensions accepted by [`load_score_file`], for file-picker filters.
pub const SUPPORTED_EXTENSIONS: &[&str] = &["gp3", "gp4", "gp5", "gpx", "gp"];

/// Picks the format from the file contents, falling back to the extension.
/// Content sniffing matters because tabs found online are often renamed.
pub fn detect_format(data: &[u8], extension: Option<&str>) -> Option<TabFormat> {
    if data.starts_with(b"PK") {
        return Some(TabFormat::Gp);
    }
    if data.starts_with(b"BCFZ") || data.starts_with(b"BCFS") {
        return Some(TabFormat::Gpx);
    }
    // GP3-5 start with a length-prefixed version string such as
    // "FICHIER GUITAR PRO v5.10".
    if data.len() > 31 {
        let header = String::from_utf8_lossy(&data[1..31]);
        if header.contains("v5.") {
            return Some(TabFormat::Gp5);
        }
        if header.contains("v4.") {
            return Some(TabFormat::Gp4);
        }
        if header.contains("v3.") {
            return Some(TabFormat::Gp3);
        }
    }
    match extension?.to_ascii_lowercase().as_str() {
        "gp3" => Some(TabFormat::Gp3),
        "gp4" => Some(TabFormat::Gp4),
        "gp5" => Some(TabFormat::Gp5),
        "gpx" => Some(TabFormat::Gpx),
        "gp" => Some(TabFormat::Gp),
        _ => None,
    }
}

pub fn load_score_file(path: &Path) -> Result<Score, String> {
    let data = std::fs::read(path).map_err(|e| trf!("Couldn't read the file: {e}", "Não foi possível ler o arquivo: {e}"))?;
    let extension = path.extension().and_then(|e| e.to_str());
    load_score_bytes(&data, extension)
}

pub fn load_score_bytes(data: &[u8], extension: Option<&str>) -> Result<Score, String> {
    let format = detect_format(data, extension)
        .ok_or_else(|| tr("Unknown format (expected GP3/GP4/GP5/GPX/GP)", "Formato não reconhecido (esperado GP3/GP4/GP5/GPX/GP)").to_string())?;
    let mut song = Song::default();
    let result = match format {
        TabFormat::Gp3 => song.read_gp3(data),
        TabFormat::Gp4 => song.read_gp4(data),
        TabFormat::Gp5 => song.read_gp5(data),
        TabFormat::Gpx | TabFormat::Gp => {
            use guitarpro::io::gpif_import::SongGpifOps;
            // Unpack once: guitarpro reads the notes/sync, and the smaller
            // RSE view reads the track sounds that its typed GPIF omits.
            let contents = super::gpif_archive::read(data, format)?;
            let g = quick_xml::de::from_str::<guitarpro::io::gpif::Gpif>(&contents.xml)
                .map_err(|e| trf!("Error reading the Guitar Pro score: {e}", "Erro ao ler a partitura Guitar Pro: {e}"))?;
            song.read_gpif(&g);
            song.backing_track_audio = contents.backing_audio;
            let extras = GpifExtras {
                tunings: gpif_track_tunings(&g),
                notes: gpif_notes(&g),
                sounds: super::rse::track_sounds(&contents.xml, g.tracks.tracks.len()),
            };
            return Ok(score_from_song(song, Some(extras)));
        }
    };
    result.map_err(|e| trf!("Error reading the Guitar Pro file: {e}", "Erro ao ler o arquivo Guitar Pro: {e}"))?;
    Ok(score_from_song(song, None))
}

/// What GPIF-based files (GPX/GP) say that guitarpro's `Song` loses.
struct GpifExtras {
    /// Each track's tuning as read from the XML (see [`gpif_track_tunings`]).
    tunings: Vec<Option<Vec<u8>>>,
    notes: HashMap<GpifNoteKey, GpifNote>,
    sounds: Vec<super::rse::TrackSound>,
}

/// Per-track tunings (lowest string first) straight from the GPIF XML.
/// guitarpro 0.5.0 parses these but drops GP7 staff tunings when converting
/// to `Song`, falling back to standard guitar tuning for every track.
fn gpif_track_tunings(gpif: &guitarpro::io::gpif::Gpif) -> Vec<Option<Vec<u8>>> {
    let parse = |props: &[guitarpro::io::gpif::Property]| {
        props
            .iter()
            .find(|p| p.name == "Tuning")
            .and_then(|p| p.pitches.as_ref())
            .map(|s| {
                s.split_whitespace()
                    .filter_map(|v| v.parse::<i32>().ok())
                    .map(|v| v.clamp(0, 127) as u8)
                    .collect::<Vec<u8>>()
            })
            .filter(|t| !t.is_empty())
    };
    gpif.tracks
        .tracks
        .iter()
        .map(|t| {
            t.properties
                .as_ref()
                .and_then(|p| parse(&p.properties))
                .or_else(|| {
                    t.staves.as_ref()?.staves.iter().find_map(|s| {
                        s.properties.as_ref().and_then(|p| parse(&p.properties))
                    })
                })
        })
        .collect()
}

fn looks_like_drums(name: &str) -> bool {
    let name = name.to_lowercase();
    ["drum", "percussion", "bateria", "kit"].iter().any(|w| name.contains(w))
}

/// Best-effort General MIDI program for a track whose file doesn't tell us
/// (see the GP3-5 note in `score_from_song`), from its name and tuning.
fn guess_program(name: &str, tuning: &[u8]) -> u8 {
    let name = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    // Bass tunings: at most 6 strings and the highest string at or below G2.
    let bass_tuning = tuning.len() <= 6 && tuning.first().is_some_and(|p| *p <= 43);
    if has(&["bass"]) || bass_tuning {
        33 // Electric Bass (finger)
    } else if has(&["nylon", "classical"]) {
        24
    } else if has(&["acoustic", "violão"]) {
        25
    } else if has(&["piano", "keys", "keyboard", "teclado"]) {
        0
    } else if has(&["organ", "órgão"]) {
        16
    } else if has(&["string", "violin", "cello", "orchestr", "cordas", "orquestra"]) {
        48
    } else if has(&["vocal", "voice", "vox", "melody", "sing", "choir", "voz"]) {
        53 // Voice Oohs
    } else if has(&["flute"]) {
        73
    } else if has(&["sax"]) {
        65
    } else if has(&["trumpet", "brass", "horn"]) {
        61
    } else if has(&["synth", "pad"]) {
        89
    } else if has(&["clean"]) {
        27
    } else if has(&["dist", "lead", "solo", "rhythm", "rythm", "metal"]) {
        30 // Distortion Guitar
    } else {
        29 // Overdriven Guitar
    }
}

/// A GP bend as points; `None` for a flat one (GP7 writes those).
fn bend_of(bend: Option<&BendEffect>) -> Option<Bend> {
    let b = bend?;
    let mut points: Vec<(u8, u8)> = b
        .points
        .iter()
        .map(|p| (p.position.min(Bend::END), p.value.clamp(0, 48) as u8))
        .collect();
    points.sort_by_key(|p| p.0);
    if points.is_empty() && b.value > 0 {
        // Pointless GP3 bends: just the height (GP units, 25 per quarter tone).
        let height = (b.value / 25).clamp(1, 48) as u8;
        let release = matches!(b.kind, BendType::BendRelease);
        return Some(Bend::up(height, release));
    }
    let bend = Bend { points };
    (bend.peak() > 0).then_some(bend)
}

fn slides_of(slides: &[SlideType]) -> (Option<SlideOut>, Option<SlideIn>) {
    let out = slides.iter().find_map(|s| match s {
        SlideType::ShiftSlideTo => Some(SlideOut::Shift),
        SlideType::LegatoSlideTo => Some(SlideOut::Legato),
        SlideType::OutDownwards => Some(SlideOut::Down),
        SlideType::OutUpWards => Some(SlideOut::Up),
        _ => None,
    });
    let into = slides.iter().find_map(|s| match s {
        SlideType::IntoFromBelow => Some(SlideIn::FromBelow),
        SlideType::IntoFromAbove => Some(SlideIn::FromAbove),
        _ => None,
    });
    (out, into)
}

fn harmonic_of(h: Option<&HarmonicEffect>) -> Option<Harmonic> {
    Some(match h?.kind {
        HarmonicType::Natural => Harmonic::Natural,
        HarmonicType::Artificial => Harmonic::Artificial,
        HarmonicType::Pinch => Harmonic::Pinch,
        HarmonicType::Tapped => Harmonic::Tapped,
        HarmonicType::Semi => Harmonic::Semi,
    })
}

/// What guitarpro 0.5.0 drops converting a GPIF note to `Song`: bends whose
/// start and end are both flat (bend and release: only GPIF's middle point
/// is up) and tapping.
#[derive(Default)]
struct GpifNote {
    bend: Option<Bend>,
    tap: bool,
}

/// `(track, bar, voice, beat, note)`, counted the way guitarpro converts
/// GPIF into `Song`, so it indexes the converted song's notes.
type GpifNoteKey = (usize, usize, usize, usize, usize);

fn gpif_ids(s: &str) -> impl Iterator<Item = i32> + '_ {
    s.split_whitespace().filter_map(|t| t.parse().ok())
}

/// A GPIF bend: origin, middle (two offsets, one value) and destination,
/// offsets 0-100 across the note and values 100 per whole step.
fn gpif_bend(props: &[guitarpro::io::gpif::Property]) -> Option<Bend> {
    let float = |name: &str| props.iter().find(|p| p.name == name).and_then(|p| p.float);
    let value = |name: &str| float(name).map(|v| (v / 25.0).round().clamp(0.0, 48.0) as u8);
    let offset = |name: &str, default: f64| {
        let o = float(name).unwrap_or(default).clamp(0.0, 100.0);
        (o * Bend::END as f64 / 100.0).round() as u8
    };
    let origin = value("BendOriginValue");
    let destination = value("BendDestinationValue");
    let middle = value("BendMiddleValue");
    if origin.is_none() && destination.is_none() && middle.is_none() {
        return None;
    }
    let (o, d) = (origin.unwrap_or(0), destination.unwrap_or(0));
    let mut points = vec![(offset("BendOriginOffset", 0.0), o)];
    if let Some(m) = middle {
        points.push((offset("BendMiddleOffset1", 50.0), m));
        points.push((offset("BendMiddleOffset2", 50.0), m));
    }
    points.push((offset("BendDestinationOffset", 100.0), d));
    points.sort_by_key(|p| p.0);
    // Duplicated or collinear points only clutter the drawing.
    points.dedup();
    let mut kept: Vec<(u8, u8)> = Vec::with_capacity(points.len());
    for (i, p) in points.iter().enumerate() {
        if let (Some(prev), Some(next)) = (kept.last(), points.get(i + 1)) {
            let rises = |a: (u8, u8), b: (u8, u8)| (b.1 as i16 - a.1 as i16).signum();
            if rises(*prev, *p) == rises(*p, *next) && rises(*prev, *p) != 0 {
                continue;
            }
        }
        kept.push(*p);
    }
    if kept.last().is_some_and(|p| p.0 < Bend::END) {
        let last = kept[kept.len() - 1].1;
        kept.push((Bend::END, last));
    }
    let bend = Bend { points: kept };
    (bend.peak() > 0).then_some(bend)
}

/// Bends and tapping of every GPIF note (see [`GpifNote`]), walking the
/// file in guitarpro's conversion order: tracks, master bars, the track's
/// bar, its voices (ids >= 0), beats and notes found by id.
fn gpif_notes(gpif: &guitarpro::io::gpif::Gpif) -> HashMap<GpifNoteKey, GpifNote> {
    let bars: HashMap<i32, _> = gpif.bars.bars.iter().map(|b| (b.id, b)).collect();
    let voices: HashMap<i32, _> = gpif.voices.voices.iter().map(|v| (v.id, v)).collect();
    let beats: HashMap<i32, _> = gpif.beats.beats.iter().map(|b| (b.id, b)).collect();
    let notes: HashMap<i32, _> = gpif.notes.notes.iter().map(|n| (n.id, n)).collect();
    let mut out = HashMap::new();
    for t in 0..gpif.tracks.tracks.len() {
        for (m, master) in gpif.master_bars.master_bars.iter().enumerate() {
            let Some(bar) = gpif_ids(&master.bars).nth(t).and_then(|id| bars.get(&id)) else {
                continue;
            };
            for (v, vid) in gpif_ids(&bar.voices).filter(|id| *id >= 0).enumerate() {
                let Some(voice) = voices.get(&vid) else { continue };
                let voice_beats = gpif_ids(&voice.beats).filter_map(|id| beats.get(&id));
                for (b, beat) in voice_beats.enumerate() {
                    let beat_tap = beat.properties.as_ref().is_some_and(|p| {
                        p.properties.iter().any(|bp| bp.name == "Tapped" && bp.enable.is_some())
                    });
                    let ids = beat.notes.as_deref().unwrap_or("");
                    for (n, note) in gpif_ids(ids).filter_map(|id| notes.get(&id)).enumerate() {
                        let props = &note.properties.properties;
                        let note_tap = props
                            .iter()
                            .any(|p| p.name == "LeftHandTapped" && p.enable.is_some());
                        let extra = GpifNote { bend: gpif_bend(props), tap: beat_tap || note_tap };
                        if extra.bend.is_some() || extra.tap {
                            out.insert((t, m, v, b, n), extra);
                        }
                    }
                }
            }
        }
    }
    out
}

fn duration_ticks(d: &Duration) -> i64 {
    let value = d.value.max(1) as i64;
    let mut ticks = TICKS_PER_QUARTER * 4 / value;
    if d.double_dotted {
        ticks = ticks * 7 / 4;
    } else if d.dotted {
        ticks = ticks * 3 / 2;
    }
    if d.tuplet_enters > 1 && d.tuplet_times > 0 {
        ticks = ticks * d.tuplet_times as i64 / d.tuplet_enters as i64;
    }
    ticks.max(1)
}

/// `gpif` is `Some` for GPIF-based files (GPX/GP).
fn score_from_song(mut song: Song, mut gpif: Option<GpifExtras>) -> Score {
    let gpif_based = gpif.is_some();
    let mut sounds = gpif.as_mut().map(|g| std::mem::take(&mut g.sounds)).unwrap_or_default().into_iter();
    let gpif_tunings = gpif.as_ref().map(|g| &g.tunings);
    let mut bars: Vec<MasterBar> = song
        .measure_headers
        .iter()
        .map(|h| {
            let mut tempo_changes = Vec::new();
            if h.tempo > 0 {
                tempo_changes.push((0, h.tempo as f64));
            }
            // GP3-5 store "number of jump-backs" here; the GPIF importer
            // stores the total play count instead (GPIF's `count` attribute).
            let repeat_jumps = if h.repeat_close > 0 {
                if gpif_based {
                    (h.repeat_close as u32).saturating_sub(1).max(1)
                } else {
                    h.repeat_close as u32
                }
            } else {
                0
            };
            MasterBar {
                numerator: h.time_signature.numerator.max(1) as u32,
                denominator: h.time_signature.denominator.value.max(1) as u32,
                tempo_changes,
                repeat_open: h.repeat_open,
                repeat_jumps,
                alternatives: h.repeat_alternative,
                marker: h.marker.as_ref().map(|m| m.title.clone()),
                key_fifths: h.key_signature.key.clamp(-7, 7),
            }
        })
        .collect();

    let channels = std::mem::take(&mut song.channels);
    let mut tracks = Vec::with_capacity(song.tracks.len());
    for (track_index, track) in song.tracks.iter().enumerate() {
        let mut strings = track.strings.clone();
        strings.sort_by_key(|(number, _)| *number);
        let mut tuning: Vec<u8> = strings.iter().map(|(_, pitch)| (*pitch).max(0) as u8).collect();
        if let Some(Some(xml_tuning)) = gpif_tunings.as_ref().and_then(|t| t.get(track_index)) {
            tuning = xml_tuning.clone();
        }
        // GPIF numbers strings from the lowest one; GP3-5 (and this model)
        // from the highest. Normalize to "string 1 = highest".
        if gpif_based {
            tuning.reverse();
        }
        let string_count = tuning.len().max(1) as i8;
        let normalize_string = |s: i8| -> u8 {
            if gpif_based { (string_count + 1 - s).max(1) as u8 } else { s.max(1) as u8 }
        };

        // guitarpro 0.5.0 doesn't record which MIDI channel a GP3-5 track
        // uses (`channel_index` stays 0, and GP5 flags percussion by track
        // number). For GPIF prefer the opening Sound's MIDI program, then
        // track-level GeneralMidi. Guess from name/tuning only without one;
        // the all-zero tuning also identifies drums.
        let zero_tuning = !tuning.is_empty() && tuning.iter().all(|p| *p == 0);
        let percussion = (track.percussion_track && gpif_based)
            || zero_tuning
            || (gpif_based && looks_like_drums(&track.name));
        let sound = sounds.next().unwrap_or_default();
        let program = sound.program.unwrap_or_else(|| match track.midi_program_gpif {
            Some(p) if gpif_based => p.clamp(0, 127) as u8,
            _ => guess_program(&track.name, &tuning),
        });
        let volume = if gpif_based {
            channels
                .get(track.channel_index)
                .map(|c| c.volume.clamp(0, 127) as u8)
                .filter(|v| *v > 0)
                .unwrap_or(100)
        } else {
            100
        };

        let mut track_bars = Vec::with_capacity(bars.len());
        for (bar_index, measure) in track.measures.iter().enumerate() {
            let mut voices = Vec::with_capacity(measure.voices.len());
            for (voice_index, voice) in measure.voices.iter().enumerate() {
                let mut cursor: i64 = 0;
                let mut beats = Vec::with_capacity(voice.beats.len());
                for (beat_index, beat) in voice.beats.iter().enumerate() {
                    let duration = duration_ticks(&beat.duration);
                    let start = cursor;
                    cursor += duration;

                    if let Some(mix) = &beat.effect.mix_table_change
                        && let Some(tempo) = &mix.tempo
                        && tempo.value > 0
                        && let Some(bar) = bars.get_mut(bar_index)
                    {
                        bar.tempo_changes.push((start, tempo.value as f64));
                    }

                    if beat.status == BeatStatus::Empty {
                        continue;
                    }

                    let notes: Vec<TabNote> = if beat.status == BeatStatus::Rest {
                        Vec::new()
                    } else {
                        let beat_tap = beat.effect.slap_effect == SlapEffect::Tapping;
                        beat.notes
                            .iter()
                            .enumerate()
                            .filter(|(_, n)| n.kind != NoteType::Rest && n.string >= 1)
                            .map(|(note_index, n)| {
                                let key = (track_index, bar_index, voice_index, beat_index, note_index);
                                let extra = gpif.as_ref().and_then(|g| g.notes.get(&key));
                                let (slide, slide_in) = slides_of(&n.effect.slides);
                                TabNote {
                                    string: normalize_string(n.string),
                                    fret: n.value,
                                    velocity: n.velocity.clamp(1, 127) as u8,
                                    tie: n.kind == NoteType::Tie,
                                    dead: n.kind == NoteType::Dead,
                                    ghost: n.effect.ghost_note,
                                    hammer: n.effect.hammer,
                                    slide,
                                    slide_in,
                                    bend: match extra {
                                        Some(e) if e.bend.is_some() => e.bend.clone(),
                                        _ => bend_of(n.effect.bend.as_ref()),
                                    },
                                    vibrato: n.effect.vibrato || beat.effect.vibrato,
                                    harmonic: harmonic_of(n.effect.harmonic.as_ref()),
                                    palm_mute: n.effect.palm_mute,
                                    let_ring: n.effect.let_ring,
                                    staccato: n.effect.staccato,
                                    tap: beat_tap || extra.is_some_and(|e| e.tap),
                                }
                            })
                            .collect()
                    };

                    beats.push(TabBeat {
                        start,
                        duration,
                        value: beat.duration.value.max(1),
                        dotted: beat.duration.dotted || beat.duration.double_dotted,
                        tuplet: (beat.duration.tuplet_enters > 1)
                            .then_some(beat.duration.tuplet_enters),
                        palm_mute: notes.iter().any(|n| n.palm_mute),
                        let_ring: notes.iter().any(|n| n.let_ring),
                        text: beat.text.clone(),
                        notes,
                    });
                }
                voices.push(beats);
            }
            track_bars.push(TrackBar { voices });
        }
        // Some files have fewer measures in a track than headers; pad so every
        // track has exactly one `TrackBar` per `MasterBar`.
        track_bars.resize_with(bars.len(), TrackBar::default);

        tracks.push(ScoreTrack {
            name: track.name.trim().to_string(),
            tuning,
            percussion,
            program,
            capo: track.offset.max(0),
            volume,
            file_tone: sound.tone,
            bars: track_bars,
        });
    }

    for bar in &mut bars {
        bar.tempo_changes.sort_by_key(|(tick, _)| *tick);
        // Several tracks can carry the same tempo change; keep one per tick.
        bar.tempo_changes.dedup_by_key(|(tick, _)| *tick);
    }

    let sync_points = song
        .sync_points
        .iter()
        .filter_map(|p| {
            let frames = p.frame_offset?;
            Some(FileSyncPoint {
                bar: p.bar_index.max(0) as usize,
                occurrence: p.bar_occurrence.max(0) as usize,
                audio_secs: frames as f64 / GP_SYNC_FRAME_RATE,
            })
        })
        .collect();

    Score {
        title: song.name.trim().to_string(),
        artist: song.artist.trim().to_string(),
        initial_tempo: if song.tempo > 0 { song.tempo as f64 } else { 120.0 },
        bars,
        tracks,
        sync_points,
        backing_audio: song.backing_track_audio.take(),
    }
}

/// Pre-RSE import route, for the optional same-file parity measurement only.
/// This deliberately calls the original container readers twice, as the old
/// code did for the Song and the tuning/note extras respectively.
#[cfg(test)]
pub(super) fn pre_rse_score(data: &[u8], extension: Option<&str>) -> Option<Score> {
    let mut song = Song::default();
    let g = match detect_format(data, extension)? {
        TabFormat::Gp => { song.read_gp(data).ok()?; guitarpro::io::gpx::read_gp(data).ok()? }
        TabFormat::Gpx => { song.read_gpx(data).ok()?; guitarpro::io::gpx::read_gpx(data).ok()? }
        _ => return None,
    };
    Some(score_from_song(song, Some(GpifExtras {
        tunings: gpif_track_tunings(&g), notes: gpif_notes(&g), sounds: Vec::new(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_format_from_magic_bytes_before_extension() {
        assert_eq!(detect_format(b"PK\x03\x04rest", Some("gp5")), Some(TabFormat::Gp));
        assert_eq!(detect_format(b"BCFZ....", None), Some(TabFormat::Gpx));
        let mut gp5 = vec![24u8];
        gp5.extend_from_slice(b"FICHIER GUITAR PRO v5.10      ");
        gp5.extend_from_slice(&[0; 8]);
        assert_eq!(detect_format(&gp5, Some("gp3")), Some(TabFormat::Gp5));
        assert_eq!(detect_format(b"???", Some("GP4")), Some(TabFormat::Gp4));
        assert_eq!(detect_format(b"???", Some("txt")), None);
    }

    #[test]
    fn duration_ticks_applies_dots_and_tuplets() {
        let quarter = Duration { value: 4, ..Default::default() };
        assert_eq!(duration_ticks(&quarter), 960);
        let dotted_eighth = Duration { value: 8, dotted: true, ..Default::default() };
        assert_eq!(duration_ticks(&dotted_eighth), 720);
        let triplet_eighth =
            Duration { value: 8, tuplet_enters: 3, tuplet_times: 2, ..Default::default() };
        assert_eq!(duration_ticks(&triplet_eighth), 320);
    }

    #[test]
    fn gpif_bends_keep_their_middle_point() {
        use guitarpro::io::gpif::Property;
        let prop = |name: &str, v: f64| Property {
            name: name.into(),
            fret: None,
            string: None,
            pitch: None,
            number: None,
            enable: None,
            float: Some(v),
            flags: None,
            hfret: None,
            htype: None,
            pitches: None,
            direction: None,
        };
        // Bend and release as GP7 writes it: flat at both ends, a full
        // step in the middle (guitarpro drops these).
        let release = [
            prop("BendDestinationOffset", 50.0),
            prop("BendDestinationValue", 0.0),
            prop("BendMiddleOffset1", 17.0),
            prop("BendMiddleOffset2", 34.0),
            prop("BendMiddleValue", 100.0),
            prop("BendOriginOffset", 0.0),
            prop("BendOriginValue", 0.0),
        ];
        let bend = gpif_bend(&release).unwrap();
        assert_eq!(bend.points, vec![(0, 0), (2, 4), (4, 4), (6, 0), (12, 0)]);
        assert!(bend.released() && bend.prebend() == 0 && bend.peak() == 4);
        // A plain full bend: its middle point is just halfway up.
        let up = [
            prop("BendDestinationOffset", 25.0),
            prop("BendDestinationValue", 100.0),
            prop("BendMiddleOffset1", 12.0),
            prop("BendMiddleOffset2", 12.0),
            prop("BendMiddleValue", 50.0),
            prop("BendOriginOffset", 0.0),
            prop("BendOriginValue", 0.0),
        ];
        assert_eq!(gpif_bend(&up).unwrap().points, vec![(0, 0), (3, 4), (12, 4)]);
        // Pre-bent a half step and held.
        let pre = [prop("BendOriginValue", 50.0), prop("BendDestinationValue", 50.0)];
        let pre = gpif_bend(&pre).unwrap();
        assert!(pre.prebend() == 2 && !pre.released() && pre.moves().is_empty());
        assert!(gpif_bend(&[prop("BendOriginValue", 0.0)]).is_none());
    }

    /// Optional check on real files: set `GVA_TAB_PAIRS` to a directory
    /// tree holding the same tabs as `.gp` and `.gp5` (GOAT has them) to
    /// see that both read the same techniques, GPIF bends included.
    #[test]
    fn gp_and_gp5_copies_read_the_same_techniques() {
        let Ok(dir) = std::env::var("GVA_TAB_PAIRS") else {
            return;
        };
        let mut files: Vec<std::path::PathBuf> = Vec::new();
        let mut stack = vec![std::path::PathBuf::from(dir)];
        while let Some(d) = stack.pop() {
            for entry in std::fs::read_dir(&d).unwrap().flatten() {
                let p = entry.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|e| e == "gp") && p.with_extension("gp5").exists() {
                    files.push(p);
                }
            }
        }
        // Per technique: notes in the .gp files, and how many the .gp5 copy
        // marks the same way at the same bar, beat and string.
        let mut counts: std::collections::BTreeMap<&str, (usize, usize)> = Default::default();
        for gp in &files {
            let (Ok(a), Ok(b)) = (load_score_file(gp), load_score_file(&gp.with_extension("gp5"))) else {
                continue;
            };
            let notes = |s: &Score| {
                let mut out = HashMap::new();
                for (t, track) in s.tracks.iter().enumerate() {
                    for (bar, tb) in track.bars.iter().enumerate() {
                        for beat in tb.voices.first().into_iter().flatten() {
                            for n in &beat.notes {
                                out.insert((t, bar, beat.start, n.string), n.clone());
                            }
                        }
                    }
                }
                out
            };
            let (na, nb) = (notes(&a), notes(&b));
            for (key, n) in &na {
                let m = nb.get(key);
                if std::env::var("GVA_TAB_PAIRS_VERBOSE").is_ok()
                    && (m.map(|m| (&m.slide, m.bend.as_ref().map(Bend::peak)))
                        != Some((&n.slide, n.bend.as_ref().map(Bend::peak))))
                {
                    eprintln!("{} {key:?}\n  gp  {n:?}\n  gp5 {m:?}", gp.display());
                }
                let mut count = |name, has: &dyn Fn(&TabNote) -> bool, same: bool| {
                    if has(n) {
                        let c = counts.entry(name).or_default();
                        c.0 += 1;
                        c.1 += same as usize;
                    }
                };
                count("bend", &|n| n.bend.is_some(), m.is_some_and(|m| m.bend == n.bend));
                count("bend peak", &|n| n.bend.is_some(), m.is_some_and(|m| m.bend.as_ref().map(Bend::peak) == n.bend.as_ref().map(Bend::peak)));
                count("slide", &|n| n.slide.is_some(), m.is_some_and(|m| m.slide == n.slide));
                count("slide in", &|n| n.slide_in.is_some(), m.is_some_and(|m| m.slide_in == n.slide_in));
                count("harmonic", &|n| n.harmonic.is_some(), m.is_some_and(|m| m.harmonic == n.harmonic));
                count("palm mute", &|n| n.palm_mute, m.is_some_and(|m| m.palm_mute));
                count("tap", &|n| n.tap, m.is_some_and(|m| m.tap));
            }
        }
        for (name, (total, same)) in &counts {
            eprintln!("{name:10} {total:5} in .gp, {same:5} the same in .gp5");
        }
        assert!(!files.is_empty());
    }

    /// Optional smoke test against real files: set `GVA_TAB_SAMPLES` to a
    /// directory of Guitar Pro files to check that every one of them loads.
    /// Skipped otherwise, since no third-party tabs are checked into the repo.
    #[test]
    fn loads_sample_directory_when_provided() {
        let Ok(dir) = std::env::var("GVA_TAB_SAMPLES") else {
            return;
        };
        for entry in std::fs::read_dir(dir).expect("read sample dir") {
            let path = entry.expect("dir entry").path();
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !SUPPORTED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()) {
                continue;
            }
            let score = load_score_file(&path)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(!score.bars.is_empty(), "{}: no bars", path.display());
            assert!(!score.tracks.is_empty(), "{}: no tracks", path.display());
            for track in &score.tracks {
                assert_eq!(track.bars.len(), score.bars.len());
            }
        }
    }
}
