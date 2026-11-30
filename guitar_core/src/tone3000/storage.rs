//! On-disk layout for TONE3000 data, under the app data directory:
//!
//! ```text
//! tone3000/session.json                      OAuth tokens (owner-only permissions)
//! tone3000/models/<tone_id>/<model_id>.nam   downloaded model or .wav IR
//! tone3000/models/<tone_id>/<model_id>.json  creator, license and source URL
//! ```
//!
//! Files land here only when the user asks for a model, as the API terms
//! require. Nothing from the catalog is prefetched or mirrored.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use super::client::Session;
use super::types::{Model, Tone};
use crate::shared::{paths::app_data_dir, pedals::Tone3000Source};

fn tone3000_dir() -> Option<PathBuf> {
    app_data_dir().map(|dir| dir.join("tone3000"))
}

pub fn session_path() -> Option<PathBuf> {
    tone3000_dir().map(|dir| dir.join("session.json"))
}

pub fn models_dir() -> Option<PathBuf> {
    tone3000_dir().map(|dir| dir.join("models"))
}

/// File extension for a tone format. TONE3000 serves IRs as WAV.
pub fn extension_for(format: &str) -> &'static str {
    match format {
        "ir" => "wav",
        _ => "nam",
    }
}

pub fn model_file_path(tone: &Tone, model: &Model) -> Option<PathBuf> {
    models_dir().map(|dir| {
        dir.join(tone.id.to_string())
            .join(format!("{}.{}", model.id, extension_for(&tone.format)))
    })
}

/// Writes `bytes` to `path` so only the current user can read it.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.flush()
}

pub fn load_session(path: &Path) -> Option<Session> {
    let contents = fs::read_to_string(path).ok()?;
    serde_json::from_str(&contents).ok()
}

pub fn save_session(path: &Path, session: &Session) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(session).map_err(std::io::Error::other)?;
    write_private(path, &json)
}

/// Validate the staged download before replacing either the asset or its attribution.
pub fn write_model(path: &Path, bytes: &[u8], source: &Tone3000Source) -> std::io::Result<()> {
    use crate::backend::pedals::{cabinet, nam};
    use std::io::{Error, ErrorKind};
    use tempfile::NamedTempFile;

    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut asset = NamedTempFile::new_in(dir)?;
    asset.write_all(bytes)?;
    asset.flush()?;
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("nam") => nam::validate_model(asset.path()),
        Some("wav") => cabinet::validate_ir(asset.path()).map_err(|e| e.message(path)),
        _ => return Err(Error::new(ErrorKind::InvalidInput, "expected a .nam or .wav destination")),
    }
    .map_err(|e| Error::new(ErrorKind::InvalidData, e))?;

    let mut sidecar = NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut sidecar, source).map_err(Error::other)?;
    sidecar.flush()?;
    asset.persist(path)?;
    sidecar.persist(path.with_extension("json"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_round_trips_with_private_permissions() {
        let dir = std::env::temp_dir().join("guitar_virtual_amp_t3k_storage");
        let path = dir.join("session.json");
        let session = Session {
            access_token: "a".into(),
            refresh_token: "r".into(),
            expires_at: 123,
            scope: None,
        };
        save_session(&path, &session).unwrap();
        assert_eq!(load_session(&path), Some(session));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(
                mode & 0o077,
                0,
                "session file must not be group/world readable"
            );
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_corrupt_redownloads_without_replacing_files_or_attribution() {
        use crate::backend::pedals::nam::tests::TINY_MODEL;
        use crate::tone3000::types::source_for;

        let wave = |sample: i16| {
            let mut wav = std::io::Cursor::new(Vec::new());
            let spec = hound::WavSpec {
                channels: 1, sample_rate: 48_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::new(&mut wav, spec).unwrap();
            writer.write_sample(sample).unwrap();
            writer.finalize().unwrap();
            wav.into_inner()
        };
        let (wav, new_wav) = (wave(123), wave(-456));
        let new_nam = TINY_MODEL.replace("Tiny", "Replacement");
        // Valid JSON with an unbuildable network; a readable WAV header with a missing sample byte.
        let bad_nam = TINY_MODEL.replace("\"channels\": 1", "\"channels\": 2");
        for (format, good, bad, replacement) in [
            ("nam", TINY_MODEL.as_bytes(), bad_nam.as_bytes(), new_nam.as_bytes()),
            ("ir", wav.as_slice(), &wav[..wav.len() - 1], new_wav.as_slice()),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("42").with_extension(extension_for(format));
            let json = path.with_extension("json");
            let foreign = [path.with_extension("part"), path.with_extension("json.tmp")];
            for file in &foreign { fs::write(file, b"not ours").unwrap(); }
            let original = source_for(&Tone { format: format.into(), ..Tone::default() }, &Model::default());
            let updated = Tone3000Source { license: "cc0".into(), ..original.clone() };

            assert!(write_model(&path, bad, &updated).is_err());
            assert!(!path.exists() && !json.exists());
            write_model(&path, good, &original).unwrap();
            let attribution = fs::read(&json).unwrap();
            assert_eq!(write_model(&path, bad, &updated).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
            assert_eq!(fs::read(&path).unwrap(), good);
            assert_eq!(fs::read(&json).unwrap(), attribution);

            write_model(&path, replacement, &updated).unwrap();
            assert_eq!(fs::read(&path).unwrap(), replacement);
            assert_eq!(serde_json::from_slice::<Tone3000Source>(&fs::read(json).unwrap()).unwrap(), updated);
            for file in &foreign { assert_eq!(fs::read(file).unwrap(), b"not ours"); }
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4);
        }
    }

    #[test]
    fn ir_tones_are_saved_as_wav() {
        assert_eq!(extension_for("ir"), "wav");
        assert_eq!(extension_for("nam"), "nam");
    }
}
