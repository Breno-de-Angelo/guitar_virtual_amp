//! Non-destructive saves for the tab editor. The GP5, sidecar and isolated
//! tracks have one freshly reserved stem; the sidecar is published last.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use guitarpro::model::legacy::effects::DEFAULT_VELOCITY;
use guitarpro::{Beat, Song, SongBeatOps, SongMeasureOps, SongNoteOps};
use serde_json::Value;

use super::export::gp5_song;
use super::import::load_score_bytes;
use super::model::{Score, TabBeat};
use super::repository::{EDITED_ORIGIN, METADATA_VERSION, TabMetadata, TrackInfo, reserve_tab, sidecar_path, track_audio_dir};
use crate::shared::i18n::tr;
use crate::trf;

fn io_error(path: &Path, err: io::Error) -> String {
    trf!("Couldn't save the edited copy ({}): {err}", "Não foi possível salvar a cópia editada ({}): {err}", path.display())
}

fn source_loss() -> String {
    tr(
        "This tab contains notation or effects the editor cannot reproduce. No copy was saved.",
        "Esta tab contém notação ou efeitos que o editor não consegue reproduzir. Nenhuma cópia foi salva.",
    )
    .into()
}

fn gp_error(e: guitarpro::GpError) -> String {
    trf!("Couldn't encode the GP5 measures: {e}", "Não foi possível gerar os compassos GP5: {e}")
}

type Version = (u8, u8, u8);

/// Match the codec's actual bytes, not just what the simplified `Score`
/// remembers. GP5 has two equivalent spellings of forte: omitted, or an
/// explicit dynamic. Older transcriptions use both, even in one chord.
fn strip_beat<'a>(raw: &'a [u8], song: &Song, beat: &Beat, strings: &[(i8, i8)], version: &Version) -> Result<&'a [u8], String> {
    let mut bytes = Vec::new();
    song.write_beat(&mut bytes, beat, strings, version).map_err(gp_error)?;
    if let Some(left) = raw.strip_suffix(bytes.as_slice()) {
        return Ok(left);
    }
    if !beat.notes.iter().any(|n| n.velocity == DEFAULT_VELOCITY) {
        return Err(source_loss());
    }
    // GP5 puts its display flags (a zero short in a modeled beat) after the
    // string-ordered notes. Match everything else exactly, including text,
    // mix changes, effects and each note's flags. Work linearly in chord size.
    let mut expected = bytes.strip_suffix(&[0, 0]).ok_or_else(source_loss)?;
    let mut left = raw.strip_suffix(&[0, 0]).ok_or_else(source_loss)?;
    let mut notes: Vec<_> = beat.notes.iter().collect();
    notes.sort_unstable_by_key(|n| n.string);
    let mut encoded = Vec::new();
    for note in notes.into_iter().rev() {
        encoded.clear();
        song.write_note_v5(&mut encoded, note, strings, version).map_err(gp_error)?;
        expected = expected.strip_suffix(encoded.as_slice()).ok_or_else(source_loss)?;
        if let Some(rest) = left.strip_suffix(encoded.as_slice()) {
            left = rest;
        } else if note.velocity == DEFAULT_VELOCITY {
            let mut explicit = note.clone();
            // The writer rounds this up to forte but includes the dynamic byte.
            explicit.velocity -= 1;
            encoded.clear();
            song.write_note_v5(&mut encoded, &explicit, strings, version).map_err(gp_error)?;
            left = left.strip_suffix(encoded.as_slice()).ok_or_else(source_loss)?;
        } else {
            return Err(source_loss());
        }
    }
    left.strip_suffix(expected).ok_or_else(source_loss)
}

/// GP5 stores the measures last, interleaved by bar, then track. Only
/// replace them if we can account for that entire section of the original.
/// Its header (credits, lyrics, mixer, RSE, directions, track properties,
/// etc., much of which is NOT in `Score`) survives byte-for-byte.
fn original_header<'a>(mut raw: &'a [u8], before: &Song, version: &Version) -> Result<&'a [u8], String> {
    for bar in (0..before.measure_headers.len()).rev() {
        for track in before.tracks.iter().rev() {
            raw = raw.strip_suffix(&[0]).ok_or_else(source_loss)?; // ordinary measure line break
            for voice in track.measures[bar].voices.iter().rev() {
                for beat in voice.beats.iter().rev() {
                    raw = strip_beat(raw, before, beat, &track.strings, version)?;
                }
                raw = raw.strip_suffix(&(voice.beats.len() as i32).to_le_bytes()).ok_or_else(source_loss)?;
            }
        }
    }
    Ok(raw)
}

#[derive(Clone, Copy)]
enum Ending {
    Trailer,
    None,
    NoLastLineBreak,
}

/// Guitar Pro writes an unused voice as a single beat with the "empty"
/// status, which the importer skips. Write it back the same way.
fn fill_empty_voices(song: &mut Song) {
    for track in &mut song.tracks {
        for measure in &mut track.measures {
            for voice in &mut measure.voices {
                if voice.beats.is_empty() {
                    voice.beats.push(Beat { status: guitarpro::BeatStatus::Empty, ..Beat::default() });
                }
            }
        }
    }
}

/// Cheap, in-memory preflight before offering an editable draft. Disk-only
/// GP5 details and attachments are verified again on the save worker.
pub(crate) fn check_supported(score: &Score) -> Result<(), String> {
    if score.backing_audio.is_some() || !score.sync_points.is_empty() {
        return Err(tr(
            "GP5 cannot keep GP8 embedded audio or file sync points. No copy was saved.",
            "O GP5 não mantém áudio embutido nem pontos de sincronização do GP8. Nenhuma cópia foi salva.",
        )
        .into());
    }
    if score.bars.iter().any(|b| b.tempo_changes.len() > 1 || b.tempo_changes.iter().any(|(tick, _)| *tick != 0)) {
        return Err(tr(
            "The GP5 editor cannot keep tempo changes within a bar.",
            "O editor GP5 não mantém mudanças de andamento no meio do compasso.",
        )
        .into());
    }
    if score.tracks.is_empty() || score.tracks.len() > 64 || score.bars.is_empty() || score.bars.len() > u16::MAX as usize {
        return Err(tr("Unsupported GP5 track or bar count.", "Quantidade de faixas ou compassos não suportada no GP5.").into());
    }
    for track in &score.tracks {
        if !(1..=7).contains(&track.tuning.len()) || track.bars.len() != score.bars.len() {
            return Err(tr(
                "GP5 needs 1–7 strings and matching bars on every track.",
                "O GP5 precisa de 1 a 7 cordas e compassos correspondentes em todas as faixas.",
            )
            .into());
        }
        for bar in &track.bars {
            if bar.voices.iter().skip(2).any(|v| !v.is_empty()) {
                return Err(tr("GP5 can keep only two voices per bar.", "O GP5 mantém apenas duas vozes por compasso.").into());
            }
            for voice in &bar.voices {
                if voice.len() > 256
                    || voice.iter().any(|b| {
                        !matches!(b.tuplet, None | Some(3 | 5..=7 | 9..=13))
                            || b.notes
                                .iter()
                                .any(|n| !(0..=99).contains(&n.fret) || n.string == 0 || n.string as usize > track.tuning.len())
                    })
                {
                    return Err(tr(
                        "This voice has a rhythm, fret or string the GP5 reader cannot keep.",
                        "Esta voz tem ritmo, casa ou corda que o leitor GP5 não consegue manter.",
                    )
                    .into());
                }
            }
        }
    }
    Ok(())
}

fn same_beat(a: &TabBeat, b: &TabBeat) -> bool {
    (a.start, a.duration, a.value, a.dotted, a.tuplet, &a.text) == (b.start, b.duration, b.value, b.dotted, b.tuplet, &b.text)
        && (a.palm_mute, a.let_ring) == (b.palm_mute, b.let_ring)
        && a.notes.len() == b.notes.len()
        && a.notes.iter().all(|note| b.notes.contains(note))
}

/// GP5 orders chord notes by string and supplies a whole rest for an empty
/// main voice. Otherwise insist on exactly what the player will reload,
/// including tie pitches, note effects/dynamics and the tempo map.
fn check_reloaded(score: &Score, back: &Score) -> Result<(), String> {
    if (&score.title, &score.artist, score.initial_tempo) != (&back.title, &back.artist, back.initial_tempo)
        || score.tracks.len() != back.tracks.len()
        || score.bars.len() != back.bars.len()
        || !score.bars.iter().zip(&back.bars).all(|(a, b)| {
            (a.numerator, a.denominator, &a.tempo_changes, a.repeat_open, a.repeat_jumps, a.alternatives, &a.marker, a.key_fifths)
                == (b.numerator, b.denominator, &b.tempo_changes, b.repeat_open, b.repeat_jumps, b.alternatives, &b.marker, b.key_fifths)
        })
    {
        return Err(tr(
            "GP5 would change the score header or bar timing. No copy was saved.",
            "O GP5 mudaria o cabeçalho da partitura ou o tempo dos compassos. Nenhuma cópia foi salva.",
        )
        .into());
    }
    for (a, b) in score.tracks.iter().zip(&back.tracks) {
        if (&a.name, &a.tuning, a.percussion, a.program, a.capo, a.volume, a.bars.len())
            != (&b.name, &b.tuning, b.percussion, b.program, b.capo, b.volume, b.bars.len())
        {
            return Err(trf!(
                "GP5 would change track '{}'. No copy was saved.",
                "O GP5 mudaria a faixa '{}'. Nenhuma cópia foi salva.",
                a.name
            ));
        }
        for (i, (ab, bb)) in a.bars.iter().zip(&b.bars).enumerate() {
            for v in 0..2 {
                let va = ab.voices.get(v).map(Vec::as_slice).unwrap_or(&[]);
                let vb = bb.voices.get(v).map(Vec::as_slice).unwrap_or(&[]);
                if v == 0 && va.is_empty() && matches!(vb, [r] if r.start == 0 && r.value == 1 && r.is_rest() && r.text.is_empty()) {
                    continue;
                }
                if va.len() != vb.len() || !va.iter().zip(vb).all(|(a, b)| same_beat(a, b)) {
                    return Err(trf!(
                        "GP5 would change notes, dynamics or rhythm in '{}', bar {}, voice {}. No copy was saved.",
                        "O GP5 mudaria notas, dinâmica ou ritmo em '{}', compasso {}, voz {}. Nenhuma cópia foi salva.",
                        a.name,
                        i + 1,
                        v + 1
                    ));
                }
            }
        }
    }
    Ok(())
}

fn edited_gp5(original: &Path, score: &Score) -> Result<Vec<u8>, String> {
    check_supported(score)?;
    if !fs::symlink_metadata(original).map_err(|e| io_error(original, e))?.is_file() {
        return Err(tr(
            "Open the original tab file, not a link, so its audio attachments can be located.",
            "Abra o arquivo original da tab, não um link, para localizar os anexos de áudio.",
        )
        .into());
    }
    let bytes = fs::read(original).map_err(|e| io_error(original, e))?;
    let version = match bytes.get(..25) {
        Some(b"\x18FICHIER GUITAR PRO v5.10") => (5, 1, 0),
        Some(b"\x18FICHIER GUITAR PRO v5.00") => (5, 0, 0),
        _ => {
            return Err(tr(
                "Edited copies currently require a GP5 original; converting this file could discard material.",
                "Cópias editadas precisam de um original GP5; converter este arquivo poderia descartar conteúdo.",
            )
            .into());
        }
    };
    let before = load_score_bytes(&bytes, Some("gp5"))?;
    check_supported(&before)?;
    if before.bars.len() != score.bars.len() || before.tracks.len() != score.tracks.len() {
        return Err(tr(
            "The original and the edit have different bar or track counts.",
            "O original e a edição têm quantidades diferentes de compassos ou faixas.",
        )
        .into());
    }
    // Two spellings of an empty voice: no beats (this app) or one beat with
    // the "empty" status (Guitar Pro). Neither carries content.
    let plain = gp5_song(&before)?;
    let mut filled = plain.clone();
    fill_empty_voices(&mut filled);
    // Song::write appends a zero i32 *after* write_measures. Some other
    // editors end at the last measure, and Guitar Pro even leaves out the
    // last measure's line-break byte (readers default it to 0). Verify the
    // body in each case and keep the original ending.
    let padded = [bytes.as_slice(), &[0]].concat();
    let ending = [Ending::Trailer, Ending::None, Ending::NoLastLineBreak].into_iter().find_map(|ending| {
        let body: &[u8] = match ending {
            Ending::Trailer => bytes.strip_suffix(&[0; 4])?,
            Ending::None => &bytes,
            Ending::NoLastLineBreak => &padded,
        };
        [false, true].into_iter().find_map(|fill| {
            let model = if fill { &filled } else { &plain };
            original_header(body, model, &version).ok().map(|h| (ending, fill, h.len()))
        })
    });
    let (ending, fill, header_len) = ending.ok_or_else(source_loss)?;
    let mut saved = bytes[..header_len].to_vec();
    let mut song = gp5_song(score)?;
    if fill {
        fill_empty_voices(&mut song);
    }
    song.write_measures(&mut saved, &version).map_err(gp_error)?;
    match ending {
        Ending::Trailer => saved.extend_from_slice(&[0; 4]),
        Ending::None => {}
        // write_measures ends with that line-break byte (always 0 here).
        Ending::NoLastLineBreak => { saved.pop(); }
    }
    check_reloaded(score, &load_score_bytes(&saved, Some("gp5"))?)?;
    Ok(saved)
}

/// Preserve untouched fields verbatim. In particular, decoding and encoding
/// bar anchors on every save can round them again. Serde supplies the token
/// boundaries so braces in nested objects and quoted text aren't special.
fn patch_metadata(raw: &[u8], patch: &Value) -> Option<Vec<u8>> {
    fn take<'a, T: serde::Deserialize<'a>>(bytes: &'a [u8]) -> Option<(T, &'a [u8])> {
        let mut values = serde_json::Deserializer::from_slice(bytes).into_iter::<T>();
        let value = values.next()?.ok()?;
        Some((value, &bytes[values.byte_offset()..]))
    }
    let mut rest = raw.trim_ascii_start().strip_prefix(b"{")?.trim_ascii_start();
    let mut out = b"{\n".to_vec();
    while !rest.starts_with(b"}") {
        let (key, tail) = take::<String>(rest)?;
        let (_, end) = take::<serde::de::IgnoredAny>(tail.trim_ascii_start().strip_prefix(b":")?)?;
        if patch.get(&key).is_none() {
            out.extend_from_slice(&rest[..rest.len() - end.len()]);
            out.extend_from_slice(b",\n");
        }
        rest = end.trim_ascii_start();
        if let Some(more) = rest.strip_prefix(b",") {
            rest = more.trim_ascii_start();
        }
    }
    out.extend_from_slice(serde_json::to_vec_pretty(patch).ok()?.strip_prefix(b"{")?);
    Some(out)
}

/// Missing metadata is fine for a library file; unreadable or corrupt is not.
fn metadata(original: &Path, score: &Score) -> Result<(TabMetadata, Vec<u8>), String> {
    let sidecar = sidecar_path(original);
    let bad = |e: serde_json::Error| trf!("Invalid tab metadata: {e}", "Metadados da tab inválidos: {e}");
    let raw = match fs::symlink_metadata(&sidecar) {
        Ok(m) if m.is_file() => fs::read(&sidecar).map_err(|e| io_error(&sidecar, e))?,
        Ok(_) => return Err(tr("The tab sidecar is not a regular file.", "O arquivo de metadados da tab não é um arquivo regular.").into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => serde_json::to_vec(&TabMetadata {
            version: METADATA_VERSION,
            title: score.title.clone(),
            artist: score.artist.clone(),
            tempo_bpm: score.initial_tempo,
            app_version: env!("CARGO_PKG_VERSION").into(),
            tracks: score.tracks.iter().map(|t| TrackInfo { name: t.name.clone(), ..Default::default() }).collect(),
            ..Default::default()
        })
        .map_err(bad)?,
        Err(e) => return Err(io_error(&sidecar, e)),
    };
    let meta: TabMetadata = serde_json::from_slice(&raw).map_err(bad)?;
    if meta.version > METADATA_VERSION {
        return Err(
            tr("This tab's metadata is newer than this editor.", "Os metadados desta tab são mais recentes que este editor.").into()
        );
    }
    let anchors = &meta.bar_audio_secs;
    if !anchors.is_empty()
        && (anchors.len() != score.bars.len() + 1
            || anchors.windows(2).any(|a| a[1] <= a[0])
            || super::timeline::playback_order(score).into_iter().ne(0..score.bars.len()))
    {
        return Err(tr(
            "The audio anchors do not match the tab's bars. No copy was saved.",
            "Os pontos de sincronização do áudio não correspondem aos compassos da tab. Nenhuma cópia foi salva.",
        )
        .into());
    }
    if !meta.tracks.is_empty() && meta.tracks.len() != score.tracks.len() {
        return Err(tr("The sidecar's tracks do not match the score.", "As faixas dos metadados não correspondem às da partitura.").into());
    }
    let mut patch = serde_json::json!({
        "version": METADATA_VERSION,
        "origin": EDITED_ORIGIN,
        "created_unix": SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
    });
    if !meta.tracks.is_empty() {
        let mut fields: Value = serde_json::from_slice(&raw).map_err(bad)?;
        let tracks = fields
            .get_mut("tracks")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| tr("Invalid track metadata.", "Metadados de faixa inválidos."))?;
        for (info, track) in tracks.iter_mut().zip(&score.tracks) {
            if !info.is_object() {
                return Err(tr("Invalid track metadata.", "Metadados de faixa inválidos.").into());
            }
            info["notes"] =
                track.bars.iter().flat_map(|b| b.voices.iter().flatten()).flat_map(|b| &b.notes).filter(|n| !n.tie).count().into();
        }
        patch["tracks"] = std::mem::take(tracks).into();
    }
    let json = patch_metadata(&raw, &patch).ok_or_else(|| tr("Invalid tab metadata object.", "Objeto de metadados da tab inválido."))?;
    Ok((meta, json))
}

/// Only ever unlink paths created by this attempt (no recursive deletion).
#[derive(Default)]
struct Pending {
    files: Vec<PathBuf>,
    dir: Option<PathBuf>,
    committed: bool,
}

impl Pending {
    fn file(&mut self, path: &Path) -> Result<File, String> {
        let f = File::create_new(path).map_err(|e| io_error(path, e))?;
        self.files.push(path.to_owned());
        Ok(f)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.committed {
            for path in self.files.iter().rev() {
                let _ = fs::remove_file(path);
            }
            if let Some(dir) = &self.dir {
                let _ = fs::remove_dir(dir);
            }
        }
    }
}

fn copy_tracks(original: &Path, copy: &Path, meta: &TabMetadata, pending: &mut Pending) -> Result<(), String> {
    let mut names = HashSet::new();
    let from = track_audio_dir(original);
    let to = track_audio_dir(copy);
    for name in meta.tracks.iter().filter_map(|t| t.audio.as_deref()) {
        if !names.insert(name) {
            continue;
        } // two tracks may reference the same file
        if Path::new(name).file_name() != Some(std::ffi::OsStr::new(name)) || name.contains(['/', '\\', ':']) {
            return Err(tr("Invalid isolated-track filename.", "Nome de arquivo inválido para a faixa isolada.").into());
        }
        if pending.dir.is_none() {
            if !fs::symlink_metadata(&from).map_err(|e| io_error(&from, e))?.is_dir() {
                return Err(
                    tr("The isolated tracks folder must not be a link.", "A pasta das faixas isoladas não pode ser um link.").into()
                );
            }
            fs::create_dir(&to).map_err(|e| io_error(&to, e))?;
            pending.dir = Some(to.clone());
        }
        let src = from.join(name);
        if !fs::symlink_metadata(&src).map_err(|e| io_error(&src, e))?.is_file() {
            return Err(tr(
                "Isolated audio must be a regular file, not a link.",
                "O áudio isolado precisa ser um arquivo regular, não um link.",
            )
            .into());
        }
        let mut input = File::open(&src).map_err(|e| io_error(&src, e))?;
        let dest = to.join(name);
        let mut output = pending.file(&dest)?;
        io::copy(&mut input, &mut output).and_then(|_| output.sync_all()).map_err(|e| io_error(&dest, e))?;
    }
    Ok(())
}

/// Before a user invests in edits, verify that this original GP5 and its
/// sidecar are supported. Off the UI thread. Never writes or copies audio.
/// Saving repeats the checks: the disk contents can change during a session.
pub(crate) fn check_source(original: &Path, score: &Score) -> Result<(), String> {
    edited_gp5(original, score)?;
    metadata(original, score)?;
    Ok(())
}

/// Save a new library GP5. `original` may be inside or outside `repo`;
/// nothing is written at its path, and no edit or transcription is replaced.
/// Call off the UI thread (isolated tracks may be large). On success reload
/// the returned path normally; on error the caller's score/history is intact.
pub fn save_edited_copy(repo: &Path, original: &Path, score: &Score) -> Result<PathBuf, String> {
    let bytes = edited_gp5(original, score)?;
    let (meta, json) = metadata(original, score)?;
    publish(repo, original, &meta, &bytes, &json)
}

fn revision(stem: &str) -> Option<(&str, u64)> {
    let (base, suffix) = stem.rsplit_once(" (edited ")?;
    Some((base, suffix.strip_suffix(')')?.parse().ok()?))
}

/// A localized label for a file already identified as `origin: edited`.
/// Titles stored in the GP5 and sidecar remain usable for song matching.
pub fn edition_label(path: &Path) -> String {
    match path.file_stem().and_then(|s| s.to_str()).and_then(revision) {
        Some((_, n)) => trf!("Edit {n}", "Edição {n}"),
        None => tr("Edited copy", "Cópia editada").into(),
    }
}

fn publish(repo: &Path, original: &Path, meta: &TabMetadata, bytes: &[u8], json: &[u8]) -> Result<PathBuf, String> {
    let stem = original.file_stem().unwrap_or_default().to_string_lossy();
    // Use a single path component, never a title or a path from a sidecar.
    let stem = if meta.origin == EDITED_ORIGIN {
        revision(&stem).map_or(&*stem, |(base, _)| base)
    } else {
        &stem
    };
    let stem: String = stem.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let stem = &stem[..stem.floor_char_boundary(200)]; // leave room for the index and all extensions
    fs::create_dir_all(repo).map_err(|e| io_error(repo, e))?;
    for n in 1..=u64::MAX {
        let path = repo.join(format!("{stem} (edited {n}).gp5"));
        let Some(mut tab) = reserve_tab(&path).map_err(|e| io_error(&path, e))? else { continue };
        let mut pending = Pending { files: vec![path.clone()], dir: None, committed: false };
        let write = tab.write_all(bytes).and_then(|()| tab.sync_all());
        drop(tab); // close before rollback (Windows)
        write.map_err(|e| io_error(&path, e))?;
        copy_tracks(original, &path, meta, &mut pending)?;
        let sidecar = sidecar_path(&path);
        let mut file = pending.file(&sidecar)?;
        file.write_all(json).and_then(|()| file.sync_all()).map_err(|e| io_error(&sidecar, e))?;
        pending.committed = true;
        return Ok(path);
    }
    Err(tr("No free edited-copy name.", "Não há nome livre para a cópia editada.").into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::tab::export::score_to_gp5;
    use crate::shared::tab::import::load_score_file;
    use crate::shared::tab::model::{Bend, FileSyncPoint, MasterBar, ScoreTrack, TabNote, TrackBar};
    use crate::shared::tab::repository::{self as repo, SourceAudio, TrackAudio};
    use crate::shared::tab::timeline::Timeline;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            loop {
                let p = std::env::temp_dir().join(format!("gva-edits-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
                match fs::create_dir(&p) {
                    Ok(()) => return Self(p),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("{e}"),
                }
            }
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // Synthetic two-voice tab; the upper voice's chord deliberately mixes
    // explicit forte (90 before GP5 quantization) with implicit forte (95).
    fn example() -> Score {
        let note = |string, fret, velocity| TabNote { string, fret, velocity, ..Default::default() };
        let beat = |notes| TabBeat { value: 1, duration: 3840, notes, ..Default::default() };
        let bar = TrackBar { voices: vec![vec![beat(vec![note(2, 3, 90), note(1, 5, 95)])], vec![beat(vec![note(4, 7, 79)])]] };
        let track = |name: &str| ScoreTrack {
            name: name.into(),
            tuning: vec![64, 59, 55, 50, 45, 40],
            volume: 100,
            program: 29,
            bars: vec![bar.clone(); 2],
            ..Default::default()
        };
        Score {
            title: "Étude".into(),
            artist: "Band".into(),
            initial_tempo: 120.0,
            bars: vec![MasterBar { numerator: 4, denominator: 4, tempo_changes: vec![(0, 120.0)], ..Default::default() }; 2],
            tracks: vec![track("Guitar"), track("Guitar 2")],
            ..Default::default()
        }
    }

    fn first(score: &mut Score) -> &mut TabNote {
        &mut score.tracks[0].bars[0].voices[0][0].notes[0]
    }

    #[test]
    fn correction_keeps_two_versions_where_transcription_save_replaces_one() {
        // Same starting GP5, source hash and fret correction in each arm.
        let scratch = Scratch::new();
        let meta = TabMetadata { title: "Study".into(), origin: "transcription".into(), source: SourceAudio { sha256: "same-recording".into(), ..Default::default() }, ..Default::default() };
        for edited_copy in [false, true] {
            let dir = scratch.0.join(if edited_copy { "editor" } else { "transcription" });
            let original = repo::save(&dir, &example(), &meta).unwrap();
            let original_bytes = fs::read(&original).unwrap();
            let mut correction = load_score_file(&original).unwrap();
            first(&mut correction).fret = 12;
            let saved = if edited_copy { save_edited_copy(&dir, &original, &correction).unwrap() }
                else { repo::save(&dir, &correction, &meta).unwrap() };
            assert_eq!(first(&mut load_score_file(&saved).unwrap()).fret, 12);
            assert_eq!(fs::read(&original).unwrap() == original_bytes, edited_copy);
            assert_eq!(repo::list_tabs(&dir).len(), if edited_copy { 2 } else { 1 });
        }
    }

    #[test]
    fn saves_external_gp5_twice_and_reopens_each_independent_edit() {
        let scratch = Scratch::new();
        let original = scratch.0.join("my.tab.gp5");
        let repo = scratch.0.join("library");
        let mut song = gp5_song(&example()).unwrap();
        // None of these original GP5 header details can be rebuilt from Score.
        song.copyright = "Synthetic notice".into();
        song.channels[0].instrument = 73;
        song.measure_headers[0].marker = Some(guitarpro::model::legacy::headers::Marker { title: "Verse".into(), color: 42 });
        let original_bytes = song.write((5, 1, 0), None).unwrap();
        fs::write(&original, &original_bytes).unwrap();
        let mut model = load_score_file(&original).unwrap();
        first(&mut model).fret = 9;
        first(&mut model).bend = Some(Bend::up(4, true));
        let one = save_edited_copy(&repo, &original, &model).unwrap();
        first(&mut model).fret = 11;
        let two = save_edited_copy(&repo, &original, &model).unwrap();
        for (path, fret) in [(&one, 9), (&two, 11)] {
            assert_eq!(path.parent(), Some(repo.as_path()));
            assert_eq!(path.extension().unwrap(), "gp5");
            let back = load_score_file(path).unwrap();
            let vs = &back.tracks[0].bars[0].voices;
            assert_eq!((vs[0][0].notes[0].fret, vs[0][0].notes[0].bend.clone()), (fret, Some(Bend::up(4, true))));
            assert_eq!(vs[1][0].notes[0].fret, 7);
            assert_eq!(back.tracks[1].bars[1].voices[1][0].notes[0].velocity, 79);
            let mut native = Song::default();
            native.read_gp5(&fs::read(path).unwrap()).unwrap();
            assert_eq!(native.copyright, "Synthetic notice");
            assert_eq!(native.channels[0].instrument, 73);
            assert_eq!(native.measure_headers[0].marker.as_ref().unwrap().color, 42);
        }
        assert_ne!(one, two);
        assert_eq!(fs::read(&original).unwrap(), original_bytes);
        assert!(!sidecar_path(&original).exists());
        let three = save_edited_copy(&repo, &two, &load_score_file(&two).unwrap()).unwrap();
        assert_ne!(three, two);
        assert_eq!(three.file_name().unwrap(), "my.tab (edited 3).gp5");
        assert!(repo::list_tabs(&repo).iter().all(|(_, m)| m.origin == EDITED_ORIGIN));
    }

    /// Guitar Pro writes an unused voice as one "empty" beat and ends the
    /// file before the last line-break byte. Neither is content to lose.
    #[test]
    fn gp5_edits_accept_guitar_pro_empty_voices_and_final_line_break() {
        let scratch = Scratch::new();
        let mut score = example();
        for track in &mut score.tracks {
            track.bars[1].voices[1].clear();
        }
        for version in [(5, 0, 0), (5, 1, 0)] {
            let mut song = gp5_song(&score).unwrap();
            fill_empty_voices(&mut song);
            let whole = song.write(version, None).unwrap();
            let guitar_pro = whole.strip_suffix(&[0; 5]).unwrap();
            let path = scratch.0.join("guitar_pro.gp5");
            fs::write(&path, guitar_pro).unwrap();
            let mut edit = load_score_file(&path).unwrap();
            first(&mut edit).fret = 12;
            let bytes = edited_gp5(&path, &edit).unwrap();
            assert_eq!(first(&mut load_score_bytes(&bytes, Some("gp5")).unwrap()).fret, 12);
            // The copy keeps Guitar Pro's spelling: one empty beat in the
            // unused voice and no line-break byte after the last measure.
            let mut native = Song::default();
            native.read_gp5(&bytes).unwrap();
            let unused = &native.tracks[1].measures[1].voices[1].beats;
            assert!(matches!(unused.as_slice(), [b] if b.status == guitarpro::BeatStatus::Empty));
            assert_eq!(&bytes[bytes.len() - 6..], &[0x40, 0, 0, 0, 0, 0]);
        }
    }

    #[test]
    fn gp5_edits_preserve_the_optional_file_trailer_after_the_last_measure() {
        let scratch = Scratch::new();
        for version in [(5, 0, 0), (5, 1, 0)] {
            let whole = gp5_song(&example()).unwrap().write(version, None).unwrap();
            let bare = whole.strip_suffix(&[0; 4]).unwrap();
            let path = scratch.0.join("footer.gp5");
            let edit = |data: &[u8]| {
                fs::write(&path, data).unwrap();
                let mut score = load_score_file(&path).unwrap();
                first(&mut score).fret = 12;
                let bytes = edited_gp5(&path, &score).unwrap();
                assert_eq!(first(&mut load_score_bytes(&bytes, Some("gp5")).unwrap()).fret, 12);
                bytes
            };
            let with = edit(&whole);
            assert_eq!(with.strip_suffix(&[0; 4]).unwrap(), edit(bare));
        }
    }

    #[test]
    fn keeps_exact_sync_source_and_flac_after_retranscription() {
        let scratch = Scratch::new();
        let library = scratch.0.join("repo");
        let mix_path = scratch.0.join("mix.flac");
        let tone: Vec<_> = (0..8192).map(|i| (i as f32 * 0.1).sin() * 0.5).collect();
        crate::backend::audio_file::write_flac_mono(&mix_path, &tone, 44_100).unwrap();
        let hash = repo::file_sha256(&mix_path).unwrap();
        let mut meta = TabMetadata {
            version: METADATA_VERSION,
            origin: "transcription".into(),
            title: "Étude".into(),
            source: SourceAudio {
                path: Some(mix_path),
                sha256: hash.clone(),
                youtube_id: Some("synthetic-1".into()),
                ..Default::default()
            },
            tracks: vec![TrackInfo { name: "Guitar".into(), stem: "guitar".into(), ..Default::default() }, TrackInfo::default()],
            bar_audio_secs: vec![0.125, 2.1875, 4.25],
            ..Default::default()
        };
        let original =
            repo::save_with_audio(&library, &example(), &mut meta, &[Some(TrackAudio { samples: &tone, sample_rate: 44_100 }), None])
                .unwrap();
        let mut extra: Value = serde_json::from_slice(&fs::read(sidecar_path(&original)).unwrap()).unwrap();
        extra["custom"] = "keep".into();
        fs::write(sidecar_path(&original), serde_json::to_vec(&extra).unwrap()).unwrap();
        let mut edit = load_score_file(&original).unwrap();
        edit.tracks[0].bars[0].voices[0][0].notes.pop();
        let copy = save_edited_copy(&library, &original, &edit).unwrap();
        let saved = fs::read(&copy).unwrap();
        let sidecar = fs::read(sidecar_path(&copy)).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&sidecar).unwrap()["custom"], "keep");
        let m = repo::load_metadata(&copy).unwrap();
        assert_eq!(m.bar_audio_secs, meta.bar_audio_secs);
        assert_eq!(m.source, meta.source);
        assert_eq!(m.tracks[0].stem, "guitar");
        assert_eq!(m.tracks[0].notes, 5);
        assert_eq!(m.tracks[1].audio, None);
        let tl = Timeline::build(&load_score_file(&copy).unwrap());
        let sync = m.sync_map(&tl).unwrap();
        for (t, anchor) in [0., 2., 4.].into_iter().zip(&m.bar_audio_secs) {
            assert_eq!(sync.score_to_audio(t), *anchor);
            assert_eq!(sync.audio_to_score(*anchor), t);
        }
        let stem = repo::track_audio_path(&copy, &m.tracks[0]).unwrap();
        let flac = fs::read(repo::track_audio_path(&original, &meta.tracks[0]).unwrap()).unwrap();
        assert_eq!(fs::read(&stem).unwrap(), flac);
        assert_eq!(repo::find_by_audio_hash(&library, &hash).unwrap(), original);
        assert_eq!(repo::find_by_youtube_id(&library, "synthetic-1").unwrap(), original);
        assert_eq!(repo::youtube_tabs(&library)["synthetic-1"], original);
        assert_eq!(repo::save(&library, &example(), &meta).unwrap(), original);
        assert!(!track_audio_dir(&original).exists());
        assert_eq!(repo::load_metadata(&copy).unwrap(), m);
        assert_eq!(crate::backend::audio_file::decode_file(&stem).unwrap().samples.len(), tone.len());
        // Once only the edit remains, even an exact hash AND basename match
        // must allocate a new transcription, not select or truncate the edit.
        fs::remove_file(&original).unwrap();
        fs::remove_file(sidecar_path(&original)).unwrap();
        assert!(repo::find_by_audio_hash(&library, &hash).is_none());
        meta.title = copy.file_stem().unwrap().to_str().unwrap().into();
        assert_ne!(repo::save(&library, &example(), &meta).unwrap(), copy);
        assert_eq!(fs::read(copy).unwrap(), saved);
        assert_eq!(fs::read(stem).unwrap(), flac);
    }

    #[test]
    fn missing_second_attachment_rolls_back_and_the_edit_can_be_retried() {
        let scratch = Scratch::new();
        let original = scratch.0.join("source.gp5");
        let repo = scratch.0.join("repo");
        let source = score_to_gp5(&example()).unwrap();
        fs::write(&original, &source).unwrap();
        let metadata = br#"{"tracks":[{"audio":"a.flac"},{"audio":"b.flac"}]}"#;
        fs::write(sidecar_path(&original), metadata).unwrap();
        let tracks = track_audio_dir(&original);
        fs::create_dir(&tracks).unwrap();
        fs::write(tracks.join("a.flac"), b"first attachment").unwrap();
        let mut model = load_score_file(&original).unwrap();
        let previous = first(&mut model).clone();
        first(&mut model).fret = 17;
        assert!(save_edited_copy(&repo, &original, &model).is_err());
        assert_eq!(fs::read_dir(&repo).unwrap().count(), 0);
        assert_eq!(fs::read(&original).unwrap(), source);
        assert_eq!(fs::read(sidecar_path(&original)).unwrap(), metadata);
        assert_eq!(fs::read(tracks.join("a.flac")).unwrap(), b"first attachment");
        // No failed save consumed the draft; it can still be undone or saved.
        assert_eq!(first(&mut model).fret, 17);
        let draft = std::mem::replace(first(&mut model), previous);
        assert_eq!(first(&mut model).fret, 5);
        *first(&mut model) = draft;
        fs::write(tracks.join("b.flac"), b"second attachment").unwrap();
        let ret = save_edited_copy(&repo, &original, &model).unwrap();
        assert_eq!(first(&mut load_score_file(&ret).unwrap()).fret, 17);
    }

    #[test]
    fn refuses_losses_and_damaged_sidecars_before_publishing() {
        let scratch = Scratch::new();
        let original = scratch.0.join("source.gp5");
        let repo = scratch.0.join("repo");
        fs::write(&original, score_to_gp5(&example()).unwrap()).unwrap();
        let base = load_score_file(&original).unwrap();
        let refuse = |edit: fn(&mut Score)| {
            let mut model = base.clone();
            edit(&mut model);
            assert!(save_edited_copy(&repo, &original, &model).is_err());
            assert!(!repo.exists());
        };
        refuse(|s| s.backing_audio = Some(vec![1]));
        refuse(|s| s.sync_points.push(FileSyncPoint { bar: 0, occurrence: 0, audio_secs: 0.1 }));
        refuse(|s| s.bars[0].tempo_changes.push((960, 80.0)));
        refuse(|s| {
            let v = &mut s.tracks[0].bars[0].voices;
            v.push(v[1].clone());
        });
        refuse(|s| s.tracks[0].bars[0].voices[0][0].duration -= 10);
        refuse(|s| s.tracks[0].bars[0].voices[0][0].start = 123);
        refuse(|s| s.tracks[0].tuning.resize(8, 20));
        refuse(|s| first(s).tap = true); // GP5 tap would affect both notes on this beat
        for bad in ["{", r#"{"version":999}"#, r#"{"bar_audio_secs":[1,0,2]}"#, r#"{"bar_audio_secs":[0,1]}"#] {
            fs::write(sidecar_path(&original), bad).unwrap();
            assert!(save_edited_copy(&repo, &original, &base).is_err());
            assert!(!repo.exists());
        }
        fs::remove_file(sidecar_path(&original)).unwrap();
        // An effect present on disk but not represented in Score must not
        // disappear just because a model-only round trip would succeed.
        let mut extra = gp5_song(&example()).unwrap();
        extra.tracks[1].measures[1].voices[0].beats[0].effect.fade_in = true;
        fs::write(&original, extra.write((5, 1, 0), None).unwrap()).unwrap();
        assert!(save_edited_copy(&repo, &original, &load_score_file(&original).unwrap()).is_err());
        for format in [b"PK\x03\x04".as_slice(), b"BCFZ", b"not a GP5 file"] {
            fs::write(&original, format).unwrap();
            assert!(save_edited_copy(&repo, &original, &base).is_err());
        }
        assert!(!repo.exists());
    }

    #[test]
    fn keeps_original_decimal_anchors_and_accepts_a_sparse_sidecar() {
        let scratch = Scratch::new();
        let original = scratch.0.join("song.gp5");
        let repo = scratch.0.join("repo");
        fs::write(&original, score_to_gp5(&example()).unwrap()).unwrap();
        let model = load_score_file(&original).unwrap();
        let anchors = "[0.19364061778541416, 2.13456300000000001, 4.1999999999999998]";
        let original_json = format!(r#"{{ "bar_audio_secs" : {anchors}, "nested":{{"odd":"}},\"x"}}, "origin":"transcription" }}"#);
        fs::write(sidecar_path(&original), original_json).unwrap();
        let saved = save_edited_copy(&repo, &original, &model).unwrap();
        let json = fs::read_to_string(sidecar_path(&saved)).unwrap();
        assert!(json.contains(anchors));
        let metadata = repo::load_metadata(&saved).unwrap();
        assert_eq!(metadata.origin, EDITED_ORIGIN);
        assert_eq!(metadata.bar_audio_secs, repo::load_metadata(&original).unwrap().bar_audio_secs);
        assert!(metadata.tracks.is_empty());
        assert_eq!(serde_json::from_str::<Value>(&json).unwrap()["nested"]["odd"], "},\"x");
    }

    /// Measure a real save + disk reload in a fresh scratch repo per item.
    /// Source files are read-only; no song names or notes are printed, and
    /// the copy and its attachments are deleted before the next case. Split
    /// by basename hash so every case stays on the same dev/test half.
    #[test]
    #[ignore = "set GVA_EDIT_EVAL_DIR to a folder of local GP5 tabs"]
    fn measure_edited_copies() {
        use super::super::edit::{Cell, Edit, EditHistory};
        use sha2::{Digest, Sha256};
        let dir = std::env::var_os("GVA_EDIT_EVAL_DIR").expect("set GVA_EDIT_EVAL_DIR");
        let split = std::env::var("GVA_EDIT_EVAL_SPLIT").unwrap_or_else(|_| "dev".into());
        assert!(matches!(split.as_str(), "dev" | "test"));
        let mut paths: Vec<_> = fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| {
            p.extension().is_some_and(|s| s.eq_ignore_ascii_case("gp5")) &&
            (Sha256::digest(p.file_name().unwrap().as_encoded_bytes())[0] % 2 == u8::from(split == "test"))
        }).collect();
        paths.sort();
        let (mut edited, mut round_trips, mut verified_bars, mut anchors, mut stems, mut stem_bytes) = (0, 0, 0, 0, 0, 0u64);
        let mut refused = std::collections::BTreeMap::new();
        let mut ms = vec![];
        for path in &paths {
            // A file the importer can't read is counted, not a crash (one GP5 v5.00 hits a guitarpro bug).
            let Ok(mut score) = load_score_file(path) else { *refused.entry("import error").or_insert(0) += 1; continue };
            let cell = score.tracks.iter().enumerate().filter(|(_, t)| !t.percussion).find_map(|(track, t)| {
                t.bars.iter().enumerate().find_map(|(bar, b)| b.voices.first()?.iter().enumerate().find_map(|(beat, b)| {
                    b.notes.iter().find(|n| !n.tie && n.harmonic.is_none() && n.fret < 24).map(|n| (Cell { track, bar, beat, string: n.string }, n.fret))
                }))
            });
            let Some((cell, before)) = cell else { continue };
            if EditHistory::default().apply(&mut score, cell, Edit::SetFret(before + 1)).is_err() { continue; }
            edited += 1;
            let original_hash = repo::file_sha256(path).unwrap();
            let scratch = Scratch::new();
            let start = std::time::Instant::now();
            let saved = match save_edited_copy(&scratch.0, path, &score) {
                Ok(saved) => saved,
                Err(e) => {
                    let kind = if e == source_loss() { "unmodeled measures" } else if e.contains("within a bar") { "mid-bar tempo" }
                        else if e.contains("anchors") { "anchors" } else if e.contains("would change") { "reload mismatch" } else { "other" };
                    *refused.entry(kind).or_insert(0) += 1;
                    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
                    continue;
                }
            };
            let reloaded = load_score_file(&saved).unwrap();
            let meta = repo::load_metadata(&saved).unwrap();
            ms.push(start.elapsed().as_secs_f64() * 1000.0);
            check_reloaded(&score, &reloaded).unwrap();
            let beat = &reloaded.tracks[cell.track].bars[cell.bar].voices[0][cell.beat];
            assert_eq!(beat.notes.iter().find(|n| n.string == cell.string).unwrap().fret, before + 1);
            assert_eq!(repo::file_sha256(path).unwrap(), original_hash);
            assert_eq!(meta.origin, EDITED_ORIGIN);
            if let Some(original) = repo::load_metadata(path) {
                assert_eq!(meta.source, original.source);
                assert_eq!(meta.bar_audio_secs, original.bar_audio_secs);
                for t in original.tracks.iter().filter(|t| t.audio.is_some()) {
                    let src = repo::track_audio_path(path, t).unwrap();
                    let dest = repo::track_audio_path(&saved, t).unwrap();
                    assert_eq!(repo::file_sha256(&src).unwrap(), repo::file_sha256(&dest).unwrap());
                    stems += 1; stem_bytes += fs::metadata(dest).unwrap().len();
                }
            }
            verified_bars += score.bars.len(); anchors += meta.bar_audio_secs.len(); round_trips += 1;
        }
        ms.sort_by(f64::total_cmp);
        println!("split={split} tabs={} fret_changed={edited} round_trips={round_trips} bars={verified_bars} anchors={anchors} identical_stems={stems} stem_bytes={stem_bytes} refused={refused:?} median_save_reopen_ms={:.2}", paths.len(), ms.get(ms.len()/2).copied().unwrap_or(0.0));
    }

    /// Which GP5 content makes `original_header` refuse a file? Walk the
    /// measures from the end like `original_header`, but align on the
    /// native song (what the codec read) and compare it with the song
    /// rebuilt from `Score` (what the editor would write). Counts per file,
    /// no titles, notes or bytes printed. Read-only on the source folder.
    #[test]
    #[ignore = "set GVA_EDIT_EVAL_DIR to a folder of local GP5 tabs"]
    fn diagnose_unmodeled_measures() {
        use sha2::{Digest, Sha256};
        use std::collections::{BTreeMap, BTreeSet};
        let dir = std::env::var_os("GVA_EDIT_EVAL_DIR").expect("set GVA_EDIT_EVAL_DIR");
        let split = std::env::var("GVA_EDIT_EVAL_SPLIT").unwrap_or_else(|_| "dev".into());
        let mut paths: Vec<_> = fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| {
            p.extension().is_some_and(|s| s.eq_ignore_ascii_case("gp5")) &&
            (Sha256::digest(p.file_name().unwrap().as_encoded_bytes())[0] % 2 == u8::from(split == "test"))
        }).collect();
        paths.sort();
        let mut files: BTreeMap<String, usize> = BTreeMap::new();
        let mut occurrences: BTreeMap<String, usize> = BTreeMap::new();
        let (mut loaded, mut refused) = (0, 0);
        for path in &paths {
            let bytes = fs::read(path).unwrap();
            let version = match bytes.get(..25) {
                Some(b"\x18FICHIER GUITAR PRO v5.10") => (5, 1, 0),
                Some(b"\x18FICHIER GUITAR PRO v5.00") => (5, 0, 0),
                _ => { *files.entry("not GP5 5.00/5.10".into()).or_default() += 1; continue }
            };
            let Ok(before) = load_score_bytes(&bytes, Some("gp5")) else { *files.entry("import error".into()).or_default() += 1; continue };
            loaded += 1;
            // Same check as a save of the unedited score; other refusals have their own message.
            match edited_gp5(path, &before) {
                Ok(_) => continue,
                Err(e) if e != source_loss() => { *files.entry("other refusal".into()).or_default() += 1; continue }
                Err(_) => {}
            }
            let mut modeled = gp5_song(&before).unwrap();
            fill_empty_voices(&mut modeled);
            refused += 1;
            let mut native = Song::default();
            native.read_gp5(&bytes).unwrap();
            let mut found = BTreeSet::new();
            let mut note = |found: &mut BTreeSet<String>, k: &str| {
                found.insert(k.to_string());
                *occurrences.entry(k.to_string()).or_default() += 1;
            };
            // GVA_EDIT_TRAILER: 4 (zero int after the measures), 0 (none) or
            // -1 (Guitar Pro: the file ends before the last line-break byte).
            let trailer: i64 = std::env::var("GVA_EDIT_TRAILER").ok().and_then(|v| v.parse().ok()).unwrap_or(-1);
            let padded: Vec<u8> = if trailer < 0 { [bytes.as_slice(), &[0]].concat() } else { bytes[..bytes.len() - trailer as usize].to_vec() };
            let mut raw = padded.as_slice();
            'walk: for bar in (0..native.measure_headers.len()).rev() {
                for (t, track) in native.tracks.iter().enumerate().rev() {
                    let Some(rest) = raw.strip_suffix(&[0]) else { note(&mut found, "measure line break"); break 'walk };
                    raw = rest;
                    let mine = &modeled.tracks[t].measures[bar];
                    for (v, voice) in track.measures[bar].voices.iter().enumerate().rev() {
                        let ours = mine.voices.get(v).map_or(&[][..], |v| v.beats.as_slice());
                        let same_count = ours.len() == voice.beats.len();
                        if !same_count { note(&mut found, "beat count (empty beats or rests)"); }
                        for (b, beat) in voice.beats.iter().enumerate().rev() {
                            if same_count && let Ok(rest) = strip_beat(raw, &modeled, &ours[b], &track.strings, &version) {
                                raw = rest;
                                continue;
                            }
                            let mut enc = Vec::new();
                            native.write_beat(&mut enc, beat, &track.strings, &version).unwrap();
                            let Some(rest) = raw.strip_suffix(enc.as_slice()) else {
                                note(&mut found, "raw bytes the codec does not keep");
                                let x = &beat.effect;
                                let mut present: Vec<&str> = vec![];
                                for (k, on) in [
                                    ("text", !beat.text.is_empty()), ("chord", x.chord.is_some()), ("mix", x.mix_table_change.is_some()),
                                    ("tremolo bar", x.tremolo_bar.is_some()), ("stroke", format!("{:?}", x.stroke) != format!("{:?}", guitarpro::model::legacy::beat::BeatStroke::default())),
                                    ("grace", beat.notes.iter().any(|n| n.effect.grace.is_some())), ("trill", beat.notes.iter().any(|n| n.effect.trill.is_some())),
                                    ("tremolo picking", beat.notes.iter().any(|n| n.effect.tremolo_picking.is_some())),
                                    ("bend", beat.notes.iter().any(|n| n.effect.bend.is_some())), ("harmonic", beat.notes.iter().any(|n| n.effect.harmonic.is_some())),
                                    ("slide", beat.notes.iter().any(|n| !n.effect.slides.is_empty())), ("empty", beat.notes.is_empty()),
                                ] { if on { present.push(k); } }
                                let walked = native.measure_headers.len() - 1 - bar;
                                println!("  stop: {walked}/{} bars walked from the end, beat features {present:?}", native.measure_headers.len());
                                break 'walk;
                            };
                            raw = rest;
                            if !same_count { continue; }
                            let o = &ours[b];
                            let (e, f) = (&beat.effect, &o.effect);
                            for (k, differs) in [
                                ("beat text", beat.text != o.text),
                                ("beat duration", format!("{:?}", beat.duration) != format!("{:?}", o.duration)),
                                ("beat octave (8va)", format!("{:?}", beat.octave) != format!("{:?}", o.octave)),
                                ("beat display (beams/brackets)", format!("{:?}", beat.display) != format!("{:?}", o.display)),
                                ("beat status", format!("{:?}", beat.status) != format!("{:?}", o.status)),
                                ("stroke/rasgueado", format!("{:?}{}", e.stroke, e.has_rasgueado) != format!("{:?}{}", f.stroke, f.has_rasgueado)),
                                ("pick stroke", format!("{:?}", e.pick_stroke) != format!("{:?}", f.pick_stroke)),
                                ("chord diagram", e.chord.is_some() != f.chord.is_some() || format!("{:?}", e.chord) != format!("{:?}", f.chord)),
                                ("fade in", e.fade_in != f.fade_in),
                                ("tremolo bar", format!("{:?}", e.tremolo_bar) != format!("{:?}", f.tremolo_bar)),
                                ("mix table change", format!("{:?}", e.mix_table_change) != format!("{:?}", f.mix_table_change)),
                                ("slap/tap/pop", format!("{:?}", e.slap_effect) != format!("{:?}", f.slap_effect)),
                                ("beat vibrato", e.vibrato != f.vibrato),
                                ("note count", beat.notes.len() != o.notes.len()),
                            ] {
                                if differs { note(&mut found, k); }
                            }
                            for n in &beat.notes {
                                let Some(m) = o.notes.iter().find(|m| m.string == n.string) else { continue };
                                let (x, y) = (&n.effect, &m.effect);
                                for (k, differs) in [
                                    ("note fret/type", n.value != m.value || format!("{:?}", n.kind) != format!("{:?}", m.kind)),
                                    ("note dynamic", n.velocity != m.velocity),
                                    ("note duration percent", n.duration_percent != m.duration_percent),
                                    ("note swap accidentals", n.swap_accidentals != m.swap_accidentals),
                                    ("note own duration/tuplet", (n.duration, n.tuplet) != (m.duration, m.tuplet)),
                                    ("accent", x.accentuated_note != y.accentuated_note || x.heavy_accentuated_note != y.heavy_accentuated_note),
                                    ("bend", format!("{:?}", x.bend) != format!("{:?}", y.bend)),
                                    ("ghost", x.ghost_note != y.ghost_note),
                                    ("grace note", format!("{:?}", x.grace) != format!("{:?}", y.grace)),
                                    ("hammer/pull", x.hammer != y.hammer),
                                    ("harmonic", format!("{:?}", x.harmonic) != format!("{:?}", y.harmonic)),
                                    ("fingering", format!("{:?}{:?}", x.left_hand_finger, x.right_hand_finger) != format!("{:?}{:?}", y.left_hand_finger, y.right_hand_finger)),
                                    ("let ring", x.let_ring != y.let_ring),
                                    ("palm mute", x.palm_mute != y.palm_mute),
                                    ("slides", format!("{:?}", x.slides) != format!("{:?}", y.slides)),
                                    ("staccato", x.staccato != y.staccato),
                                    ("tremolo picking", format!("{:?}", x.tremolo_picking) != format!("{:?}", y.tremolo_picking)),
                                    ("trill", format!("{:?}", x.trill) != format!("{:?}", y.trill)),
                                    ("note vibrato", x.vibrato != y.vibrato),
                                ] {
                                    if differs { note(&mut found, k); }
                                }
                            }
                        }
                        let count = (voice.beats.len() as i32).to_le_bytes();
                        let Some(rest) = raw.strip_suffix(&count) else { note(&mut found, "voice framing"); break 'walk };
                        raw = rest;
                    }
                }
            }
            if found.is_empty() { found.insert("unexplained".into()); }
            for k in found { *files.entry(k).or_default() += 1; }
        }
        println!("split={split} gp5={} loaded={loaded} refused={refused}", paths.len());
        for (k, n) in &files {
            println!("  files {n:>2}  occurrences {:>6}  {k}", occurrences.get(k).copied().unwrap_or(0));
        }
    }

    #[test]
    fn simultaneous_saves_respect_existing_files_and_orphan_siblings() {
        let scratch = Scratch::new();
        let original = scratch.0.join("source.gp5");
        fs::write(&original, score_to_gp5(&example()).unwrap()).unwrap();
        let repo = &scratch.0;
        let occupied = repo.join("source (edited 1).gp5");
        fs::write(&occupied, b"unrelated GP5").unwrap();
        let orphan = repo.join("source (edited 2).gvtab.json");
        fs::write(&orphan, b"orphan sidecar").unwrap();
        let tracks = repo.join("source (edited 3).tracks");
        fs::create_dir(&tracks).unwrap();
        fs::write(tracks.join("keep"), b"orphan stem").unwrap();
        let model = load_score_file(&original).unwrap();
        let paths = std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..4).map(|_| scope.spawn(|| save_edited_copy(repo, &original, &model).unwrap())).collect();
            jobs.into_iter().map(|j| j.join().unwrap()).collect::<HashSet<_>>()
        });
        assert_eq!(paths.len(), 4);
        for path in paths {
            assert!(load_score_file(&path).is_ok());
        }
        assert_eq!(fs::read(occupied).unwrap(), b"unrelated GP5");
        assert_eq!(fs::read(orphan).unwrap(), b"orphan sidecar");
        assert_eq!(fs::read(tracks.join("keep")).unwrap(), b"orphan stem");
    }

    #[cfg(unix)]
    #[test]
    fn neither_follows_dangling_destination_links_nor_copies_external_tracks() {
        use std::os::unix::fs::symlink;
        let scratch = Scratch::new();
        let original = scratch.0.join("song.gp5");
        let dest = scratch.0.join("repo");
        fs::create_dir(&dest).unwrap();
        fs::write(&original, score_to_gp5(&example()).unwrap()).unwrap();
        let model = load_score_file(&original).unwrap();
        let link = dest.join("song (edited 1).gvtab.json");
        let nowhere = scratch.0.join("absent");
        symlink(&nowhere, &link).unwrap();
        let safe = save_edited_copy(&dest, &original, &model).unwrap();
        assert_ne!(sidecar_path(&safe), link);
        assert!(link.is_symlink() && !nowhere.exists());
        fs::create_dir(track_audio_dir(&original)).unwrap();
        symlink(&original, track_audio_dir(&original).join("external")).unwrap();
        let initial_files = fs::read_dir(&dest).unwrap().count();
        for name in ["external", "../song.gp5", "..\\outside", "/outside", "C:outside"] {
            let bad = serde_json::json!({"tracks":[{"audio":name},{}]});
            fs::write(sidecar_path(&original), serde_json::to_vec(&bad).unwrap()).unwrap();
            assert!(save_edited_copy(&dest, &original, &model).is_err());
            assert_eq!(fs::read_dir(&dest).unwrap().count(), initial_files);
        }
    }
}
