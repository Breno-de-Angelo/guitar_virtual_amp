use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use super::pedals::PedalInstance;

/// A named, shareable snapshot of a pedal chain.
///
/// Presets are the on-disk unit for saving/loading a pedal chain configuration.
/// They're serialized as human-diffable JSON so factory preset packs can be
/// hand-authored/reviewed as plain files.
///
/// `song`/`artist` are optional free-form metadata (e.g. `song: Some("Sweet
/// Child O' Mine")`, `artist: Some("inspired by Guns N' Roses")`) describing
/// what a preset is going for tonally. They're not used by any loading logic
/// today, but are the seam a future preset-sharing/social feature (searching,
/// browsing by artist, etc.) will build on -- kept `#[serde(default)]` so
/// presets saved before this field existed still deserialize.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    pub author: Option<String>,
    pub pedals: Vec<PedalInstance>,
    pub tags: Vec<String>,
    #[serde(default)]
    pub song: Option<String>,
    #[serde(default)]
    pub artist: Option<String>,
}

/// Errors that can occur while saving or loading a [`Preset`].
#[derive(Debug)]
pub enum PresetError {
    Io(std::io::Error),
    Serde(serde_json::Error),
}

impl fmt::Display for PresetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PresetError::Io(e) => f.write_str(&crate::trf!("preset I/O error: {e}", "erro de E/S do preset: {e}")),
            PresetError::Serde(e) => f.write_str(&crate::trf!(
                "preset (de)serialization error: {e}",
                "erro de (de)serialização do preset: {e}"
            )),
        }
    }
}

impl std::error::Error for PresetError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PresetError::Io(e) => Some(e),
            PresetError::Serde(e) => Some(e),
        }
    }
}

impl From<std::io::Error> for PresetError {
    fn from(e: std::io::Error) -> Self {
        PresetError::Io(e)
    }
}

impl From<serde_json::Error> for PresetError {
    fn from(e: serde_json::Error) -> Self {
        PresetError::Serde(e)
    }
}

fn parent_dir(path: &Path) -> &Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

/// Finish writing the JSON before making any change to the destination.
fn stage(preset: &Preset, path: &Path) -> Result<NamedTempFile, PresetError> {
    let dir = parent_dir(path);
    fs::create_dir_all(dir)?;
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(&serde_json::to_vec_pretty(preset)?)?;
    file.as_file().sync_all()?;
    Ok(file)
}

/// Writes pretty-printed JSON, replacing `path` if it exists. Used for an
/// explicit save of a loaded preset and for regenerated tone estimates.
/// Missing parent directories are created first.
pub fn save_to_file(preset: &Preset, path: &Path) -> Result<(), PresetError> {
    stage(preset, path)?.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn name_in_use(path: &Path) -> PresetError {
    let message = crate::trf!("{} already exists; choose another name", "{} já existe; escolha outro nome", path.display());
    io::Error::new(io::ErrorKind::AlreadyExists, message).into()
}

/// Publish to a new path only, even if it became occupied after the user
/// chose it (including by a broken symlink, for which `exists()` is false).
pub(crate) fn save_new_to_file(preset: &Preset, path: &Path) -> Result<(), PresetError> {
    stage(preset, path)?.persist_noclobber(path).map_err(|e| {
        if e.error.kind() == io::ErrorKind::AlreadyExists { name_in_use(path) } else { e.error.into() }
    })?;
    Ok(())
}

/// Compare actual directory entries, not display names or the cached listing:
/// even a directory or an unreadable preset occupies its name. For a rename
/// onto the source's own spelling (ignoring case), keep its original path.
fn path_for_name(dir: &Path, name: &str, source: Option<&Path>) -> Result<PathBuf, PresetError> {
    let filename = format!("{}.json", sanitize_file_stem(name));
    let key = filename.to_lowercase();
    let mut dest = dir.join(filename);
    fs::create_dir_all(dir)?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let entry_name = entry.file_name();
        if entry_name.to_str().is_some_and(|s| s.to_lowercase() == key) {
            let Some(from) = source.filter(|p| p.file_name() == Some(entry_name.as_os_str())) else {
                return Err(name_in_use(&entry.path()));
            };
            dest = from.to_owned();
        }
    }
    Ok(dest)
}

/// Saves a new user preset without replacing another preset with a colliding name.
pub(crate) fn create_named(preset: &Preset, dir: &Path) -> Result<PathBuf, PresetError> {
    let path = path_for_name(dir, &preset.name, None)?;
    save_new_to_file(preset, &path)?;
    Ok(path)
}

/// Change the JSON name in place if its filename still fits. Otherwise
/// publish the new file first; never unlink the source on a collision.
pub(crate) fn rename_file(from: &Path, name: &str) -> Result<PathBuf, PresetError> {
    let mut preset = load_from_file(from)?;
    preset.name = name.to_string();
    let to = path_for_name(parent_dir(from), name, Some(from))?;
    if to == from {
        save_to_file(&preset, from)?;
    } else {
        save_new_to_file(&preset, &to)?;
        // Don't try to roll back by deleting a path another writer may now own.
        fs::remove_file(from).map_err(|e| {
            let message = crate::trf!(
                "saved a copy at {}, but could not remove {}: {e}",
                "uma cópia foi salva em {}, mas não foi possível remover {}: {e}", to.display(), from.display()
            );
            io::Error::new(e.kind(), message)
        })?;
    }
    Ok(to)
}

/// Reads and deserializes a [`Preset`] from `path`.
pub fn load_from_file(path: &Path) -> Result<Preset, PresetError> {
    let contents = fs::read_to_string(path)?;
    let preset = serde_json::from_str(&contents)?;
    Ok(preset)
}

/// Fixed subpath (relative to a platform data directory) where user presets live.
const PRESET_SUBPATH: &str = "guitar_virtual_amp/presets";

/// Appends the fixed preset subpath onto an arbitrary base directory.
///
/// This is the piece callers on platforms without a resolvable data
/// directory (e.g. Android, which has no `$HOME`) can use directly, by
/// supplying their own base path.
pub fn user_preset_dir_in(base: &Path) -> PathBuf {
    base.join(PRESET_SUBPATH)
}

/// Resolves the per-platform user preset directory on desktop (Linux/macOS/Windows)
/// using `dirs::data_dir()`. Returns `None` if no data directory can be resolved
/// for the current platform (e.g. Android) — callers on those platforms should
/// fall back to [`user_preset_dir_in`] with an explicit base path.
pub fn user_preset_dir() -> Option<PathBuf> {
    dirs::data_dir()
        .map(|base| user_preset_dir_in(&base))
        // Android: the app's private storage (`paths::set_app_data_dir`).
        .or_else(|| super::paths::app_data_dir().map(|dir| dir.join("presets")))
}

impl Preset {
    /// Made by the tone estimate of a transcription
    /// ([`crate::shared::tab::tone::ESTIMATED_TAG`]), not by the user.
    pub fn is_estimated(&self) -> bool {
        self.tags.iter().any(|t| t == crate::shared::tab::tone::ESTIMATED_TAG)
    }
}

/// One entry in a preset listing: the preset's own `name` field plus the file
/// it was loaded from (needed for subsequent load/rename/delete calls), and
/// what the Presets page groups it by.
#[derive(Clone, Debug)]
pub struct PresetListing {
    pub name: String,
    pub path: PathBuf,
    /// See [`Preset::is_estimated`].
    pub estimated: bool,
    pub song: Option<String>,
    pub artist: Option<String>,
}

/// Lists every `.json` preset file directly inside `dir` (non-recursive),
/// reading just enough of each file to recover its `name` field. Files that
/// fail to parse as a [`Preset`] are silently skipped rather than failing the
/// whole listing -- one corrupt/foreign file shouldn't hide the rest. Returns
/// an empty list if `dir` doesn't exist.
pub fn list_presets(dir: &Path) -> Vec<PresetListing> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };

    let mut listings: Vec<PresetListing> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter_map(|path| {
            let preset = load_from_file(&path).ok()?;
            Some(PresetListing {
                estimated: preset.is_estimated(),
                name: preset.name,
                path,
                song: preset.song,
                artist: preset.artist,
            })
        })
        .collect();

    listings.sort_by(|a, b| a.name.cmp(&b.name));
    listings
}

/// Deletes the preset file at `path`.
pub fn delete_file(path: &Path) -> Result<(), PresetError> {
    fs::remove_file(path)?;
    Ok(())
}

/// Sanitizes an arbitrary preset name into a filesystem-safe file stem by
/// replacing anything that isn't alphanumeric, `-`, or `_` with `_`. Used to
/// derive a preset's filename from its user-entered `name` field.
pub fn sanitize_file_stem(name: &str) -> String {
    let sanitized: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    if sanitized.is_empty() {
        "preset".to_string()
    } else {
        sanitized
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::pedals::{AmpParams, DelayParams, PedalDescription};

    fn sample_preset() -> Preset {
        Preset {
            name: "Test Preset".to_string(),
            author: Some("Breno".to_string()),
            pedals: vec![
                PedalInstance::new(PedalDescription::Amp(AmpParams {
                    gain: 1.5,
                    ..Default::default()
                })),
                PedalInstance::new(PedalDescription::Delay(DelayParams::default())),
            ],
            tags: vec!["clean".to_string(), "test".to_string()],
            song: Some("Test Song".to_string()),
            artist: Some("Test Artist".to_string()),
        }
    }

    fn unique_temp_path(name: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "guitar_virtual_amp_preset_test_{}_{}",
            std::process::id(),
            name
        ));
        dir
    }

    #[test]
    fn preset_round_trips_through_file() {
        let preset = sample_preset();
        let path = unique_temp_path("round_trip").join("preset.json");

        save_to_file(&preset, &path).expect("save preset");
        let loaded = load_from_file(&path).expect("load preset");

        assert_eq!(preset, loaded);

        // Clean up.
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn save_creates_missing_directories() {
        let preset = sample_preset();
        let base = unique_temp_path("missing_dir");
        let path = base.join("nested").join("deeper").join("preset.json");

        assert!(!path.parent().unwrap().exists());

        save_to_file(&preset, &path).expect("save preset into missing dir");

        assert!(path.exists());
        let loaded = load_from_file(&path).expect("load preset");
        assert_eq!(preset, loaded);

        // Clean up.
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_destination_occupied_after_name_selection_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let preset = sample_preset();
        let path = path_for_name(dir.path(), &preset.name, None).unwrap();
        // A foreign file arrived after the name check. It is not in list_presets.
        let bytes = b"keep even non-preset contents\x00";
        fs::write(&path, bytes).unwrap();
        assert!(save_new_to_file(&preset, &path).is_err());
        assert_eq!(fs::read(&path).unwrap().as_slice(), bytes);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn sanitized_and_case_collisions_leave_both_files_intact() {
        let dir = tempfile::tempdir().unwrap();
        let mut preset = sample_preset();
        let source = create_named(&preset, dir.path()).unwrap();
        preset.name = "Pré Amp".into();
        preset.pedals.clear();
        let occupied = create_named(&preset, dir.path()).unwrap();
        let original = fs::read(&source).unwrap();
        let other = fs::read(&occupied).unwrap();
        for name in ["Pré/Amp", "PRÉ AMP"] {
            preset.name = name.into();
            assert!(create_named(&preset, dir.path()).is_err());
            assert!(rename_file(&source, name).is_err());
            assert_eq!(fs::read(&source).unwrap(), original);
            assert_eq!(fs::read(&occupied).unwrap(), other);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn rename_onto_own_stem_changes_only_the_display_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut expected = sample_preset();
        let path = create_named(&expected, dir.path()).unwrap();
        for name in ["Test/Preset", "test preset"] {
            assert_eq!(rename_file(&path, name).unwrap(), path);
            expected.name = name.into();
            assert_eq!(load_from_file(&path).unwrap(), expected);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_link_is_an_occupied_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("link.json");
        let missing = dir.path().join("missing.json");
        std::os::unix::fs::symlink(&missing, &path).unwrap();
        assert!(save_new_to_file(&sample_preset(), &path).is_err());
        assert_eq!(fs::read_link(path).unwrap(), missing);
        assert!(!missing.exists());
    }

    #[test]
    fn user_preset_dir_in_appends_fixed_subpath() {
        let base = Path::new("/some/base");
        let dir = user_preset_dir_in(base);
        assert_eq!(dir, base.join("guitar_virtual_amp/presets"));
    }

    #[test]
    fn presets_saved_before_song_artist_existed_still_deserialize() {
        // No "song"/"artist" keys at all -- simulates a preset file written
        // before those fields were added to the schema.
        let json = r#"{
            "name": "Old Preset",
            "author": null,
            "pedals": [],
            "tags": []
        }"#;

        let preset: Preset = serde_json::from_str(json).expect("deserialize legacy preset");
        assert_eq!(preset.song, None);
        assert_eq!(preset.artist, None);
    }

    #[test]
    fn list_presets_finds_json_files_and_reads_their_names() {
        let dir = unique_temp_path("list_presets");
        let mut preset_a = sample_preset();
        preset_a.name = "Preset A".to_string();
        let mut preset_b = sample_preset();
        preset_b.name = "Preset B".to_string();

        save_to_file(&preset_a, &dir.join("a.json")).expect("save a");
        save_to_file(&preset_b, &dir.join("b.json")).expect("save b");
        fs::write(dir.join("not_a_preset.txt"), "ignore me").expect("write junk file");

        let listings = list_presets(&dir);
        let names: Vec<&str> = listings.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, vec!["Preset A", "Preset B"]);
        assert!(listings.iter().all(|l| !l.estimated));
        assert_eq!(listings[0].song.as_deref(), Some("Test Song"));

        // Clean up.
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_presets_on_missing_dir_returns_empty() {
        let dir = unique_temp_path("does_not_exist");
        assert!(list_presets(&dir).is_empty());
    }

    #[test]
    fn delete_file_removes_the_preset() {
        let preset = sample_preset();
        let path = unique_temp_path("delete").join("preset.json");
        save_to_file(&preset, &path).expect("save preset");
        assert!(path.exists());

        delete_file(&path).expect("delete preset");
        assert!(!path.exists());

        // Clean up.
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn sanitize_file_stem_replaces_unsafe_characters() {
        assert_eq!(sanitize_file_stem("Metal High-Gain_v2"), "Metal_High-Gain_v2");
        assert_eq!(sanitize_file_stem("Ambient / Reverb"), "Ambient___Reverb");
        assert_eq!(sanitize_file_stem(""), "preset");
    }
}
