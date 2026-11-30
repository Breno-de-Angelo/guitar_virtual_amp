//! The local tab repository: a folder of Guitar Pro 5 files, each with a
//! `.gvtab.json` sidecar describing where it came from. Filled offline (the
//! "Transcrever áudio" button or the `transcribe` batch tool), and laid out
//! so it can later be synced with a shared repository:
//!
//! ```text
//! <repo>/<Artist> - <Title>.gp5          the tab (opens in any GP-compatible editor)
//! <repo>/<Artist> - <Title>.gvtab.json   TabMetadata: source audio hash, engines, bar times
//! ```
//!
//! Audio is never copied into the repository; the sidecar only remembers
//! the local path (for playback sync) and a SHA-256 of the file (to skip
//! songs already transcribed and, later, to match recordings across users).

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::export::score_to_gp5;
use super::model::Score;
use super::timeline::{SyncMap, Timeline};
use crate::shared::paths::app_data_dir;
use crate::shared::preset::sanitize_file_stem;
use crate::trf;

pub const SIDECAR_EXTENSION: &str = "gvtab.json";
pub const METADATA_VERSION: u32 = 1;
pub const EDITED_ORIGIN: &str = "edited";

pub fn default_repository_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("tab_repository"))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceAudio {
    pub file_name: String,
    /// Where the audio was when transcribed; used to reload it for playback.
    pub path: Option<PathBuf>,
    pub sha256: String,
    pub duration_secs: f64,
    /// YouTube video the audio was downloaded from, if any.
    pub youtube_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackInfo {
    pub name: String,
    /// Which separated stem the track was transcribed from ("mix" if none).
    pub stem: String,
    pub tuning_name: String,
    pub notes: usize,
    /// The instrument isolated from the recording: a file in the tab's
    /// [`track_audio_dir`] (`None` for tabs made without separation, or
    /// before the app kept them).
    pub audio: Option<String>,
}

/// One track's isolated audio, to save with the tab (mono).
pub struct TrackAudio<'a> {
    pub samples: &'a [f32],
    pub sample_rate: u32,
}

/// Folder of a tab's isolated tracks: `Song.gp5` -> `Song.tracks/`.
pub fn track_audio_dir(tab_path: &Path) -> PathBuf {
    tab_path.with_extension("tracks")
}

/// Where track `info`'s isolated audio is, when it was saved and is there.
pub fn track_audio_path(tab_path: &Path, info: &TrackInfo) -> Option<PathBuf> {
    let name = info.audio.as_deref()?;
    // Only a plain file name: the sidecar is user-editable.
    if Path::new(name).file_name()? != std::ffi::OsStr::new(name) {
        return None;
    }
    Some(track_audio_dir(tab_path).join(name)).filter(|p| p.is_file())
}

/// Writes the isolated tracks of the tab at `tab_path` (`audio[i]` for
/// track `i`, `None` to skip) into a fresh [`track_audio_dir`], replacing
/// what was there, and records them in `meta.tracks`. A track that fails
/// to save is left without audio (logged).
pub fn write_track_audio(tab_path: &Path, meta: &mut TabMetadata, audio: &[Option<TrackAudio>]) {
    let dir = track_audio_dir(tab_path);
    let temp = dir.with_extension("tracks.part");
    let _ = std::fs::remove_dir_all(&temp);
    if let Err(e) = std::fs::create_dir_all(&temp) {
        log::warn!("couldn't create {}: {e}", temp.display());
        return;
    }
    for (i, info) in meta.tracks.iter_mut().enumerate() {
        info.audio = None;
        let Some(Some(track)) = audio.get(i) else { continue };
        let name = format!("track{}.flac", i + 1);
        match crate::backend::audio_file::write_flac_mono(&temp.join(&name), track.samples, track.sample_rate) {
            Ok(()) => info.audio = Some(name),
            Err(e) => log::warn!("{e}"),
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    if meta.tracks.iter().all(|t| t.audio.is_none()) {
        let _ = std::fs::remove_dir_all(&temp);
    } else if let Err(e) = std::fs::rename(&temp, &dir) {
        log::warn!("couldn't move {} to {}: {e}", temp.display(), dir.display());
        meta.tracks.iter_mut().for_each(|t| t.audio = None);
    }
}

/// Stage a replacement without ever opening an existing path for writing:
/// an old `.part` could be a link to a protected copy (or another file).
fn replace_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    for n in 0..=u64::MAX {
        let temp = path.with_added_extension(if n == 0 { "part".into() } else { format!("part.{n}") });
        let mut file = match File::create_new(&temp) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        let result = written.and_then(|()| std::fs::rename(&temp, path));
        if result.is_err() { let _ = std::fs::remove_file(temp); }
        return result;
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Rewrites a tab's sidecar (e.g. after [`write_track_audio`]).
pub fn save_metadata(tab_path: &Path, meta: &TabMetadata) -> Result<(), String> {
    let json = serde_json::to_string_pretty(meta).map_err(|e| e.to_string())?;
    replace_file(&sidecar_path(tab_path), json.as_bytes())
        .map_err(|e| trf!("error saving the metadata: {e}", "erro ao gravar os metadados: {e}"))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TabMetadata {
    pub version: u32,
    pub title: String,
    pub artist: String,
    /// "transcription" for tabs made by the app, "import" for others, or
    /// [`EDITED_ORIGIN`] for a protected user edit.
    pub origin: String,
    pub created_unix: u64,
    pub source: SourceAudio,
    /// e.g. "demucs htdemucs_6s", or empty without separation.
    pub separation: String,
    pub transcription: String,
    pub app_version: String,
    pub tracks: Vec<TrackInfo>,
    pub tempo_bpm: f64,
    /// Audio time (seconds) where each bar starts, plus the end of the last.
    pub bar_audio_secs: Vec<f64>,
    pub spotify_track_id: Option<String>,
}

impl TabMetadata {
    /// Score-to-audio sync from the bar times, for `timeline` of this tab.
    pub fn sync_map(&self, timeline: &Timeline) -> Option<SyncMap> {
        let mut points: Vec<(f64, f64)> = self
            .bar_audio_secs
            .iter()
            .enumerate()
            .filter_map(|(bar, &audio)| {
                let score = timeline.nth_occurrence_start(bar, 0).or_else(|| {
                    // The end of the last bar.
                    (bar == timeline.occurrences.len()).then_some(timeline.duration_secs)
                })?;
                Some((score, audio))
            })
            .collect();
        points.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-9);
        (points.len() >= 2).then_some(SyncMap::Points(points))
    }
}

pub fn sidecar_path(tab_path: &Path) -> PathBuf {
    tab_path.with_extension(SIDECAR_EXTENSION)
}

pub fn load_metadata(tab_path: &Path) -> Option<TabMetadata> {
    let text = std::fs::read_to_string(sidecar_path(tab_path)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn file_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Every tab in `dir` with a readable sidecar: `(tab path, metadata)`.
fn tabs(dir: &Path) -> impl Iterator<Item = (PathBuf, TabMetadata)> + '_ {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter_map(move |path| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            let stem = name.strip_suffix(&format!(".{SIDECAR_EXTENSION}"))?;
            let meta: TabMetadata =
                serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
            Some((dir.join(format!("{stem}.gp5")), meta))
        })
}

/// First unedited tab in `dir` whose sidecar satisfies `matches`. An edit
/// retains its source identity, but is never a transcription replacement.
fn find_tab(dir: &Path, matches: impl Fn(&TabMetadata) -> bool) -> Option<PathBuf> {
    tabs(dir).find_map(|(path, meta)| (meta.origin != EDITED_ORIGIN && matches(&meta)).then_some(path))
}

/// Tabs in `dir` made from YouTube videos, by video ID (one folder scan,
/// for marking search results that already have a tab).
pub fn youtube_tabs(dir: &Path) -> HashMap<String, PathBuf> {
    tabs(dir)
        .filter(|(path, meta)| meta.origin != EDITED_ORIGIN && path.is_file())
        .filter_map(|(path, meta)| Some((meta.source.youtube_id?, path)))
        .collect()
}

/// Every tab in `dir` that has a sidecar and still exists, newest first
/// (by `created_unix`, then path). Reads every sidecar: worker threads only.
pub fn list_tabs(dir: &Path) -> Vec<(PathBuf, TabMetadata)> {
    let mut found: Vec<(PathBuf, TabMetadata)> = tabs(dir).filter(|(path, _)| path.is_file()).collect();
    found.sort_by(|a, b| b.1.created_unix.cmp(&a.1.created_unix).then_with(|| a.0.cmp(&b.0)));
    found
}

/// Tab already made from audio with this hash, if any.
pub fn find_by_audio_hash(dir: &Path, sha256: &str) -> Option<PathBuf> {
    find_tab(dir, |m| m.source.sha256 == sha256)
}

/// Tab already made from this YouTube video, if any.
pub fn find_by_youtube_id(dir: &Path, video_id: &str) -> Option<PathBuf> {
    find_tab(dir, |m| m.source.youtube_id.as_deref() == Some(video_id))
}

fn display_stem(meta: &TabMetadata) -> String {
    let title = if meta.title.trim().is_empty() {
        "Sem título"
    } else {
        meta.title.trim()
    };
    let raw = if meta.artist.trim().is_empty() {
        title.to_string()
    } else {
        format!("{} - {title}", meta.artist.trim())
    };
    // Keep spaces and dashes readable; only strip what file systems reject.
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if "/\\:*?\"<>|".contains(c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() {
        sanitize_file_stem(&raw)
    } else {
        cleaned
    }
}

/// Atomically claims a fresh tab name. The sidecar and tracks folder may
/// outlive a deleted GP5; those names (even dangling links) are taken too.
pub(super) fn reserve_tab(path: &Path) -> io::Result<Option<File>> {
    for sibling in [path.to_owned(), sidecar_path(path), track_audio_dir(path)] {
        match std::fs::symlink_metadata(sibling) {
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    match File::create_new(path) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(None),
        Err(e) => Err(e),
    }
}

/// Writes the tab and its sidecar into `dir`. A tab made from the same
/// audio file is replaced; a different song with the same name gets a
/// numbered file. Returns the `.gp5` path.
pub fn save(dir: &Path, score: &Score, meta: &TabMetadata) -> Result<PathBuf, String> {
    save_with_audio(dir, score, &mut meta.clone(), &[])
}

/// [`save`], plus the isolated track audio (see [`write_track_audio`]);
/// `meta.tracks[i].audio` comes back set for the tracks saved.
pub fn save_with_audio(dir: &Path, score: &Score, meta: &mut TabMetadata, audio: &[Option<TrackAudio>]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| trf!("couldn't create {}: {e}", "não foi possível criar {}: {e}", dir.display()))?;
    let bytes = score_to_gp5(score)?;
    let save_error = |e: io::Error| trf!("error saving the tab: {e}", "erro ao gravar a tab: {e}");
    let path = if let Some(existing) = find_by_audio_hash(dir, &meta.source.sha256)
        .filter(|_| !meta.source.sha256.is_empty())
    {
        replace_file(&existing, &bytes).map_err(save_error)?;
        existing
    } else {
        let stem = display_stem(meta);
        let mut n = 1u64;
        loop {
            let name = if n == 1 { format!("{stem}.gp5") } else { format!("{stem} ({n}).gp5") };
            let candidate = dir.join(name);
            if let Some(mut file) = reserve_tab(&candidate).map_err(save_error)? {
                if let Err(e) = file.write_all(&bytes) {
                    drop(file);
                    let _ = std::fs::remove_file(&candidate);
                    return Err(save_error(e));
                }
                break candidate;
            }
            n += 1;
        }
    };
    // Replaces the old tab's tracks (or removes them when there are none).
    write_track_audio(&path, meta, audio);
    save_metadata(&path, meta)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::tab::import::load_score_file;
    use crate::shared::tab::model::{MasterBar, ScoreTrack, TabBeat, TabNote, TrackBar};

    fn score() -> Score {
        let beat = TabBeat {
            duration: 3840,
            value: 1,
            notes: vec![TabNote {
                string: 6,
                fret: 3,
                velocity: 90,
                ..Default::default()
            }],
            ..Default::default()
        };
        Score {
            title: "Song".into(),
            artist: "AC/DC".into(),
            initial_tempo: 120.0,
            bars: vec![
                MasterBar {
                    numerator: 4,
                    denominator: 4,
                    tempo_changes: vec![(0, 120.0)],
                    ..Default::default()
                };
                2
            ],
            tracks: vec![ScoreTrack {
                name: "Guitarra (IA)".into(),
                tuning: vec![64, 59, 55, 50, 45, 40],
                program: 29,
                volume: 100,
                bars: vec![
                    TrackBar {
                        voices: vec![vec![beat]],
                    },
                    TrackBar::default(),
                ],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn isolated_tracks_are_saved_next_to_the_tab_and_replaced_with_it() {
        let dir = std::env::temp_dir().join(format!("gva_repo_tracks_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut m = meta("tracks");
        m.tracks = vec![TrackInfo { name: "Guitarra (IA)".into(), stem: "guitar".into(), ..Default::default() }, TrackInfo::default()];
        let tone: Vec<f32> = (0..3 * 44_100).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let audio = [Some(TrackAudio { samples: &tone, sample_rate: 44_100 }), None];
        let path = save_with_audio(&dir, &score(), &mut m, &audio).unwrap();
        assert_eq!(m.tracks[0].audio.as_deref(), Some("track1.flac"));
        assert_eq!(m.tracks[1].audio, None);
        // The sidecar points at it, and it decodes back (16-bit).
        let back = load_metadata(&path).unwrap();
        let file = track_audio_path(&path, &back.tracks[0]).expect("saved");
        assert_eq!(file.parent(), Some(track_audio_dir(&path).as_path()));
        let decoded = crate::backend::audio_file::decode_file(&file).unwrap();
        assert_eq!((decoded.sample_rate, decoded.samples.len()), (44_100, tone.len()));
        assert!(decoded.samples.iter().zip(&tone).all(|(a, b)| (a - b).abs() < 1e-3));
        // A name pointing outside the folder is refused.
        let outside = TrackInfo { audio: Some("../Song.gp5".into()), ..Default::default() };
        assert_eq!(track_audio_path(&path, &outside), None);
        // Saving the same recording again without audio drops the old tracks.
        let again = save(&dir, &score(), &meta("tracks")).unwrap();
        assert_eq!(again, path);
        assert!(!track_audio_dir(&path).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn meta(hash: &str) -> TabMetadata {
        TabMetadata {
            version: METADATA_VERSION,
            title: "Song".into(),
            artist: "AC/DC".into(),
            origin: "transcription".into(),
            source: SourceAudio {
                sha256: hash.into(),
                ..Default::default()
            },
            bar_audio_secs: vec![1.0, 3.1, 5.0],
            ..Default::default()
        }
    }

    #[test]
    fn saves_loadable_tabs_with_sidecars_and_dedups_by_audio() {
        let dir = std::env::temp_dir().join(format!("gva_repo_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = save(&dir, &score(), &meta("aaa")).unwrap();
        assert_eq!(first.file_name().unwrap(), "AC_DC - Song.gp5");
        assert_eq!(
            load_score_file(&first).unwrap().tracks[0].bars[0].voices[0][0].notes[0].fret,
            3
        );
        assert_eq!(load_metadata(&first).unwrap().source.sha256, "aaa");
        // Same audio again: same file. Other audio, same name: numbered.
        assert_eq!(save(&dir, &score(), &meta("aaa")).unwrap(), first);
        let second = save(&dir, &score(), &meta("bbb")).unwrap();
        assert_eq!(second.file_name().unwrap(), "AC_DC - Song (2).gp5");
        assert_eq!(find_by_audio_hash(&dir, "bbb"), Some(second));
        assert_eq!(find_by_audio_hash(&dir, "ccc"), None);
        let mut from_video = meta("ddd");
        from_video.source.youtube_id = Some("M4uG1MmZVl0".into());
        let third = save(&dir, &score(), &from_video).unwrap();
        assert_eq!(find_by_youtube_id(&dir, "M4uG1MmZVl0"), Some(third.clone()));
        assert_eq!(find_by_youtube_id(&dir, "xxxxxxxxxxx"), None);
        let by_video = youtube_tabs(&dir);
        assert_eq!(by_video.len(), 1);
        assert_eq!(by_video.get("M4uG1MmZVl0"), Some(&third));
        assert!(youtube_tabs(&dir.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_voice_only_edit_survives_linked_retranscription_staging_paths() {
        let dir = std::env::temp_dir().join(format!("gva_voice2_stage_{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let m = meta("same recording");
        let original = save(&dir, &score(), &m).unwrap();
        let mut gp = super::super::export::gp5_song(&score()).unwrap();
        gp.tracks[0].measures[0].voices.swap(0, 1); // genuine zero-beat first voice
        std::fs::write(&original, gp.write((5, 1, 0), None).unwrap()).unwrap();
        let mut edit = load_score_file(&original).unwrap();
        edit.tracks[0].bars[0].voices[1][0].notes[0].fret = 8;
        let copy = super::super::edited_copy::save_edited_copy(&dir, &original, &edit).unwrap();
        let back = load_score_file(&copy).unwrap();
        assert!(back.tracks[0].bars[0].voices[0].is_empty());
        assert_eq!(back.tracks[0].bars[0].voices[1][0].notes[0].fret, 8);
        assert_eq!(back.bars[0].tempo_changes, vec![(0, 120.0)]);

        let tab = std::fs::read(&copy).unwrap();
        let json = std::fs::read(sidecar_path(&copy)).unwrap();
        std::fs::hard_link(&copy, original.with_added_extension("part")).unwrap();
        std::fs::hard_link(sidecar_path(&copy), sidecar_path(&original).with_added_extension("part")).unwrap();
        assert_eq!(save(&dir, &score(), &m).unwrap(), original);
        assert_eq!(std::fs::read(&copy).unwrap(), tab);
        assert_eq!(std::fs::read(sidecar_path(&copy)).unwrap(), json);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lists_tabs_newest_first() {
        let dir = std::env::temp_dir().join(format!("gva_repo_list_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut old = meta("old");
        old.title = "Old".into();
        old.created_unix = 100;
        let mut new = meta("new");
        new.title = "New".into();
        new.created_unix = 200;
        let old_path = save(&dir, &score(), &old).unwrap();
        let new_path = save(&dir, &score(), &new).unwrap();
        let listed: Vec<PathBuf> = list_tabs(&dir).into_iter().map(|(p, _)| p).collect();
        assert_eq!(listed, vec![new_path.clone(), old_path]);
        // A sidecar whose tab is gone isn't listed.
        std::fs::remove_file(&new_path).unwrap();
        assert_eq!(list_tabs(&dir).len(), 1);
        assert!(list_tabs(&dir.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bar_times_become_a_sync_map() {
        let s = score();
        let timeline = Timeline::build(&s);
        let sync = meta("x").sync_map(&timeline).unwrap();
        // Bar 2 starts at score 2.0 s and audio 3.1 s.
        assert!((sync.score_to_audio(2.0) - 3.1).abs() < 1e-9);
        assert!((sync.score_to_audio(0.0) - 1.0).abs() < 1e-9);
        assert!((sync.audio_to_score(5.0) - 4.0).abs() < 1e-9);
    }

    #[test]
    fn hashes_files() {
        let path = std::env::temp_dir().join(format!("gva_hash_{}", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(
            file_sha256(&path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_file(path);
    }
}
