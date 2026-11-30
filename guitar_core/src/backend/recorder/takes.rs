//! On-disk layout and no-clobber publication. Staging lives on the destination
//! filesystem. Nothing with a partial WAV header is linked into the take list.

use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::path::{Component, Path, PathBuf};

use crate::shared::i18n::tr;
use crate::trf;

pub(super) const DI: &str = "di.wav";
const PROCESSED: &str = "processed.wav";
const PACKAGE: &str = "gvatake";

/// A complete take. `path` is always playable, including for paired takes.
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    pub path: PathBuf,
    pub dry_path: Option<PathBuf>,
    pub duration_secs: f64,
}

impl Recording {
    pub fn name(&self) -> String {
        let path = if self.dry_path.is_some() { self.path.parent() } else { Some(self.path.as_path()) };
        path.and_then(Path::file_stem).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

pub(super) fn file_error(path: &Path, e: impl std::fmt::Display) -> String {
    trf!("Recording {}: {e}", "Gravação {}: {e}", path.display())
}

pub(super) fn extension(path: &Path, ext: &str) -> bool {
    path.extension().is_some_and(|s| s.eq_ignore_ascii_case(ext))
}

fn parent_dir(path: &Path) -> &Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

pub(super) fn is_pcm16(spec: hound::WavSpec) -> bool {
    spec.channels == 1 && spec.bits_per_sample == 16 && spec.sample_format == hound::SampleFormat::Int
        && (1..=u32::MAX / 2).contains(&spec.sample_rate)
}

fn wav_info(path: &Path) -> Option<(hound::WavSpec, u32)> {
    // Do not follow a stem or a legacy WAV symlink, or open a FIFO/device.
    if !fs::symlink_metadata(path).ok()?.is_file() { return None; }
    let mut reader = hound::WavReader::open(path).ok()?;
    let spec = reader.spec();
    if spec.channels == 0 || spec.sample_rate == 0 { return None; }
    let frames = reader.duration();
    // Hound's duration comes from the header. A truncated managed stem is
    // not a complete take. Verify its last frame without decoding the file.
    if is_pcm16(spec) && frames > 0 {
        reader.seek(frames - 1).ok()?;
        reader.samples::<i16>().next()?.ok()?;
    }
    Some((spec, frames))
}

/// Verify the directory as a whole before moving it or removing its stems.
fn only_stems(dir: &Path) -> Result<(), String> {
    let unexpected = || tr("The take has missing or foreign files; nothing was changed", "Há arquivos ausentes ou desconhecidos na gravação; nada foi alterado").to_owned();
    if !fs::symlink_metadata(dir).map_err(|e| file_error(dir, e))?.is_dir() { return Err(unexpected()); }
    let mut count = 0;
    for entry in fs::read_dir(dir).map_err(|e| file_error(dir, e))? {
        let entry = entry.map_err(|e| file_error(dir, e))?;
        let name = entry.file_name();
        if (name != DI && name != PROCESSED) || !entry.file_type().map_err(|e| file_error(dir, e))?.is_file() {
            return Err(unexpected());
        }
        count += 1;
    }
    if count != 2 { return Err(unexpected()); }
    Ok(())
}

/// The file or directory which owns the take's public name.
struct Location {
    outer: PathBuf,
    paired: bool,
}

impl Location {
    fn playable(&self) -> PathBuf {
        if self.paired { self.outer.join(PROCESSED) } else { self.outer.clone() }
    }

    fn recording(&self) -> Option<Recording> {
        let path = self.playable();
        if self.paired && !fs::symlink_metadata(&self.outer).ok()?.is_dir() { return None; }
        let (spec, frames) = wav_info(&path)?;
        let dry_path = self.paired.then(|| self.outer.join(DI));
        if let Some(dry) = &dry_path {
            if !is_pcm16(spec) || wav_info(dry)? != (spec, frames) { return None; }
        }
        Some(Recording { path, dry_path, duration_secs: frames as f64 / spec.sample_rate as f64 })
    }

    /// Both public paths must describe the *same* complete take. Never use a
    /// caller-supplied DI path as a separate rename/delete target.
    fn checked(recording: &Recording) -> Result<Self, String> {
        let invalid = || tr("Not a complete recording", "Não é uma gravação completa").to_owned();
        if recording.path.components().any(|c| c == Component::ParentDir) { return Err(invalid()); }
        let parent = recording.path.parent().ok_or_else(invalid)?;
        let paired = recording.dry_path.is_some();
        let outer = if paired {
            if !extension(parent, PACKAGE) || recording.path.file_name().is_none_or(|s| s != PROCESSED)
                || recording.dry_path.as_deref() != Some(parent.join(DI).as_path()) {
                return Err(invalid());
            }
            parent
        } else {
            if !extension(&recording.path, "wav") || extension(parent, PACKAGE) { return Err(invalid()); }
            &recording.path
        };
        let library = parent_dir(outer);
        // A caller must not disguise a stem (or a file in a subdirectory
        // of a package) as a standalone take, including through a symlink.
        let physical = fs::canonicalize(library).map_err(|e| file_error(library, e))?;
        if !fs::symlink_metadata(library).map_err(|e| file_error(library, e))?.is_dir()
            || physical.ancestors().any(|p| extension(p, PACKAGE) || extension(p, "gva-part")) {
            return Err(invalid());
        }
        let location = Self { outer: outer.to_owned(), paired };
        location.recording().ok_or_else(invalid)?;
        if paired { only_stems(outer)?; }
        Ok(location)
    }

    /// Hard links publish finalized regular files atomically *without replacing*
    /// an existing path (including a dangling symlink). For a pair, claim a
    /// new directory and publish the playable stem last, as the commit point.
    fn publish(&self, processed: &Path, di: &Path) -> io::Result<()> {
        if !fs::symlink_metadata(parent_dir(processed))?.is_dir() || !fs::symlink_metadata(processed)?.is_file()
            || (self.paired && !fs::symlink_metadata(di)?.is_file()) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, tr("Recording files changed", "Os arquivos da gravação mudaram")));
        }
        if !self.paired { return fs::hard_link(processed, &self.outer); }
        fs::create_dir(&self.outer)?;
        let dry_target = self.outer.join(DI);
        if let Err(e) = fs::hard_link(di, &dry_target) {
            let _ = fs::remove_dir(&self.outer);
            return Err(e);
        }
        if let Err(e) = fs::hard_link(processed, self.outer.join(PROCESSED)) {
            let _ = fs::remove_file(dry_target);
            let _ = fs::remove_dir(&self.outer);
            return Err(e);
        }
        Ok(())
    }
}

/// Normalize a caller-provided library root before deriving a managed take
/// path. A legitimate XDG/TMPDIR can contain `..`; individual take paths and
/// user-supplied names still must not contain traversal components.
fn library_root(dir: &Path) -> io::Result<std::borrow::Cow<'_, Path>> {
    if dir.components().any(|c| c == Component::ParentDir) {
        fs::canonicalize(dir).map(std::borrow::Cow::Owned)
    } else {
        Ok(std::borrow::Cow::Borrowed(dir))
    }
}

/// Finished paired takes and legacy/standalone WAVs in `dir`, newest first.
pub fn list_recordings(dir: &Path) -> Vec<Recording> {
    let Ok(entries) = library_root(dir).and_then(fs::read_dir) else { return Vec::new() };
    let mut found: Vec<_> = entries.flatten().filter_map(|e| {
        let outer = e.path();
        let paired = extension(&outer, PACKAGE);
        if !paired && !extension(&outer, "wav") { return None; }
        let recording = Location { outer, paired }.recording()?;
        let modified = fs::metadata(&recording.path).ok()?.modified().ok()?;
        Some((modified, recording))
    }).collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found.into_iter().map(|(_, recording)| recording).collect()
}

fn valid_name(name: &str) -> bool {
    // Apply the same single-component rules on Unix and Windows (including
    // alternate data streams and DOS device names). Allow spaces and Unicode.
    let first = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|p| first.strip_prefix(*p).is_some_and(|s| {
            matches!(s, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
        }));
    !name.is_empty() && name == name.trim() && !name.starts_with('.') && !name.ends_with('.')
        && !name.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c)) && !reserved
}

fn occupied_name(dir: &Path, stem: &std::ffi::OsStr) -> io::Result<bool> {
    // The library also recognizes e.g. `.WAV`. A name should not become
    // ambiguous just because the recording directory is on a case-sensitive FS.
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if (extension(&path, "wav") || extension(&path, PACKAGE))
            && path.file_stem().is_some_and(|s| s.eq_ignore_ascii_case(stem)) { return Ok(true); }
    }
    Ok(false)
}

pub(super) type Writer = hound::WavWriter<BufWriter<File>>;

/// The exclusively-created hidden directory also reserves the display name
/// against concurrent saves/reamps. Drop unlinks only files we created.
pub(super) struct PendingTake {
    stage: PathBuf,
    target: Location,
    wrote_processed: bool,
    wrote_di: bool,
}

impl PendingTake {
    pub(super) fn reserve(dir: &Path, name: &str, paired: bool, numbered: bool) -> Result<Self, String> {
        if !valid_name(name) {
            return Err(tr("Use a safe file name without a path", "Use um nome de arquivo seguro, sem caminho").into());
        }
        fs::create_dir_all(dir).map_err(|e| file_error(dir, e))?;
        let root = library_root(dir).map_err(|e| file_error(dir, e))?;
        let dir = root.as_ref();
        for n in 1..=u32::MAX {
            let stem = if n == 1 { name.to_owned() } else { format!("{name}-{n}") };
            let wav = dir.join(format!("{stem}.wav"));
            let package = dir.join(format!("{stem}.{PACKAGE}"));
            let stage = dir.join(format!(".{}.gva-part", stem.to_ascii_lowercase()));
            match fs::create_dir(&stage) {
                Ok(()) => {
                    let reservation = Self {
                        stage,
                        target: Location { outer: if paired { package } else { wav }, paired },
                        wrote_processed: false, wrote_di: false,
                    };
                    if !occupied_name(dir, stem.as_ref()).map_err(|e| file_error(dir, e))? {
                        return Ok(reservation);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(file_error(&stage, e)),
            }
            if !numbered { break; }
        }
        Err(trf!("Recording name already in use: {name}", "Nome de gravação já em uso: {name}"))
    }

    pub(super) fn playable(&self) -> PathBuf { self.target.playable() }

    pub(super) fn writer(&mut self, dry: bool, spec: hound::WavSpec) -> Result<Writer, String> {
        let path = self.stage.join(if dry { DI } else { PROCESSED });
        let file = File::create_new(&path).map_err(|e| file_error(&path, e))?;
        if dry { self.wrote_di = true; } else { self.wrote_processed = true; }
        hound::WavWriter::new(BufWriter::new(file), spec).map_err(|e| file_error(&path, e))
    }

    /// The stage was exclusively created by this reservation. Let the loop
    /// snapshot writer create its WAV there, out of view of the take list.
    pub(super) fn write_loop(&mut self, session: &crate::shared::pedals::LooperSession, bits: u16) -> Result<(), String> {
        session.export_with(bits, |spec| self.writer(false, spec))
    }

    fn check_available(&self) -> Result<(), String> {
        let dir = parent_dir(&self.stage);
        let stem = self.target.outer.file_stem().expect("reserved take name");
        if occupied_name(dir, stem).map_err(|e| file_error(dir, e))? {
            return Err(trf!("Recording name already in use: {}", "Nome de gravação já em uso: {}", stem.to_string_lossy()));
        }
        Ok(())
    }

    fn link(&self, processed: &Path, di: &Path) -> Result<(), String> {
        self.check_available()?;
        self.target.publish(processed, di).map_err(|e| file_error(&self.target.outer, e))
    }

    /// POSIX can move the two finalized stems in one rename. Claim the empty
    /// destination first: plain `rename` could silently replace a user's empty
    /// directory. Neither an existing file nor a nonempty directory is replaced.
    #[cfg(unix)]
    fn publish_pair(mut self) -> Result<PathBuf, String> {
        self.check_available()?;
        only_stems(&self.stage)?;
        let target = &self.target.outer;
        fs::create_dir(target).map_err(|e| file_error(target, e))?;
        if let Err(e) = fs::rename(&self.stage, target) {
            let _ = fs::remove_dir(target); // empty reservation only
            return Err(file_error(target, e));
        }
        self.stage.clear(); // its former name can be reserved by another writer now
        Ok(self.playable())
    }

    /// Call only after all writers have finalized successfully.
    pub(super) fn publish(self) -> Result<PathBuf, String> {
        #[cfg(unix)]
        if self.target.paired { return self.publish_pair(); }
        self.link(&self.stage.join(PROCESSED), &self.stage.join(DI))?;
        Ok(self.playable())
    }
}

impl Drop for PendingTake {
    fn drop(&mut self) {
        // Don't follow a replacement symlink to somebody else's stems.
        if self.stage.as_os_str().is_empty() || !fs::symlink_metadata(&self.stage).is_ok_and(|m| m.is_dir()) { return; }
        if self.wrote_di { let _ = fs::remove_file(self.stage.join(DI)); }
        if self.wrote_processed { let _ = fs::remove_file(self.stage.join(PROCESSED)); }
        let _ = fs::remove_dir(&self.stage);
    }
}

/// Link a new name before removing the original. Even a collision after
/// validation cannot truncate or replace the other take.
pub fn rename_take(recording: &Recording, name: &str) -> Result<(), String> {
    let source = Location::checked(recording)?;
    let dir = parent_dir(&source.outer);
    let reservation = PendingTake::reserve(dir, name, source.paired, false)?;
    let target = &reservation.target;
    reservation.link(&recording.path, &source.outer.join(DI))?;
    // Keep the new links available for rollback if unlinking the old pair fails.
    if let Err(e) = remove_with_backup(&source, target) {
        // If restoring the source failed too, keep the complete new copy.
        if source.recording().is_some() { let _ = remove_with_backup(target, &source); }
        return Err(file_error(&source.outer, e));
    }
    Ok(())
}

/// Only unlink the two known stems. Restore links from `backup` if a later
/// unlink fails (e.g. a foreign file appeared and the directory is not empty).
fn remove_with_backup(source: &Location, backup: &Location) -> io::Result<()> {
    if !source.paired { return fs::remove_file(&source.outer); }
    let processed = source.playable();
    let dry = source.outer.join(DI);
    fs::remove_file(&processed)?;
    if let Err(e) = fs::remove_file(&dry) {
        fs::hard_link(backup.playable(), &processed)?;
        return Err(e);
    }
    if let Err(e) = fs::remove_dir(&source.outer) {
        fs::hard_link(backup.outer.join(DI), &dry)?;
        fs::hard_link(backup.playable(), &processed)?;
        return Err(e);
    }
    Ok(())
}

/// Refuse foreign/symlinked contents before deleting anything; never recurse.
pub fn delete_take(recording: &Recording) -> Result<(), String> {
    let source = Location::checked(recording)?;
    if !source.paired { return fs::remove_file(&source.outer).map_err(|e| file_error(&source.outer, e)); }
    // Keep both stems until the package has actually been removed. This
    // non-library sibling is claimed exclusively (never reused).
    let backup = source.outer.with_extension("gvatake.deleting");
    let backup = Location { outer: backup, paired: true };
    backup.publish(&recording.path, &source.outer.join(DI)).map_err(|e| file_error(&backup.outer, e))?;
    let result = remove_with_backup(&source, &backup);
    if result.is_ok() || source.recording().is_some() {
        // Both files have been deleted as requested or are safe in the source.
        fs::remove_file(backup.playable()).and_then(|_| fs::remove_file(backup.outer.join(DI)))
            .and_then(|_| fs::remove_dir(&backup.outer)).map_err(|e| file_error(&backup.outer, e))?;
    }
    result.map_err(|e| file_error(&source.outer, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::recorder::tests::{TestDir, pcm, write_pcm};

    fn pair(dir: &Path) -> Recording {
        let package = dir.join("pair.gvatake");
        fs::create_dir(&package).unwrap();
        write_pcm(&package.join(DI), 8000, &[i16::MIN, 1]);
        write_pcm(&package.join(PROCESSED), 8000, &[i16::MAX, -2]);
        list_recordings(dir).into_iter().find(|r| r.dry_path.is_some()).unwrap()
    }

    #[test]
    fn rename_and_delete_pairs_and_legacy_wavs_without_crossing_names() {
        let dir = TestDir::new();
        write_pcm(&dir.0.join("old.WAV"), 44_100, &[77]);
        let original = pair(&dir.0);
        assert_eq!(original.name(), "pair");
        assert!(rename_take(&original, "old").is_err()); // shared name, including .WAV
        rename_take(&original, "Riff versão.2").unwrap();
        assert!(!original.path.parent().unwrap().exists());
        let mut takes = list_recordings(&dir.0);
        let renamed = takes.remove(takes.iter().position(|r| r.dry_path.is_some()).unwrap());
        assert_eq!(renamed.name(), "Riff versão.2");
        assert_eq!(pcm(&renamed.path).1, [i16::MAX, -2]);
        assert_eq!(pcm(renamed.dry_path.as_ref().unwrap()).1, [i16::MIN, 1]);
        let old = takes.pop().unwrap();
        assert!(rename_take(&old, "Riff versão.2").is_err());
        rename_take(&old, "archive").unwrap();
        assert!(!old.path.exists());
        delete_take(&renamed).unwrap();
        let listed = list_recordings(&dir.0);
        let [archive] = &listed[..] else { panic!("expected one WAV") };
        assert_eq!(archive.name(), "archive");
        assert_eq!(archive.path, dir.0.join("archive.wav"));
        assert_eq!(pcm(&archive.path).1, [77]);
        delete_take(archive).unwrap();
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    }

    #[test]
    fn failed_loop_export_does_not_claim_an_existing_staged_file() {
        use crate::{backend::pedals::pedal::PedalChain, shared::pedals::{LooperCommand, LooperParams, PedalDescription, PedalInstance}};
        let dir = TestDir::new();
        let mut p = LooperParams { max_loop_seconds: 0.002, timing: (1000, 120.0, 4), ..Default::default() };
        p.press_transport(LooperCommand::Record).unwrap();
        let session = p.session.clone().unwrap();
        let mut chain = PedalChain::from_live_description(vec![PedalInstance::new(PedalDescription::Looper(p))]);
        chain.process_block(&mut [10, -10]);
        let mut pending = PendingTake::reserve(&dir.0, "loop", false, false).unwrap();
        let other = pending.stage.join(PROCESSED);
        fs::write(&other, b"another file").unwrap();
        assert!(pending.write_loop(&session, 24).is_err());
        drop(pending);
        assert_eq!(fs::read(other).unwrap(), b"another file");
        assert!(!dir.0.join("loop.wav").exists());
    }

    #[test]
    fn an_aliased_library_root_still_yields_renameable_takes() {
        let dir = TestDir::new();
        let sub = dir.0.join("sub");
        fs::create_dir(&sub).unwrap();
        let root = sub.join("..");
        let _ = pair(&root);
        let take = list_recordings(&root).pop().unwrap();
        rename_take(&take, "Verse 2").unwrap();
        assert_eq!(list_recordings(&root)[0].name(), "Verse 2");
    }

    #[test]
    fn unsafe_names_foreign_contents_and_forged_recordings_fail_without_changes() {
        let dir = TestDir::new();
        let take = pair(&dir.0);
        let package = take.path.parent().unwrap();
        for name in ["", " ", ".", "..", "../escape", "/escape", "sub/file", r"..\escape", "C:stream", ".hidden", "bad\nname", "NUL.txt", "COM1", "name."] {
            assert!(rename_take(&take, name).is_err(), "{name:?}");
        }
        let foreign = package.join("notes.txt");
        fs::write(&foreign, b"keep this").unwrap();
        assert!(delete_take(&take).is_err());
        assert!(rename_take(&take, "other").is_err());
        assert_eq!(fs::read(&foreign).unwrap(), b"keep this");
        fs::remove_file(foreign).unwrap();
        let dry = take.dry_path.as_ref().unwrap();
        let legacy = dir.0.join("outside.wav");
        write_pcm(&legacy, 8000, &[12, 13]);
        for invalid in [
            Recording { dry_path: Some(legacy.clone()), ..take.clone() },
            Recording { dry_path: None, ..take.clone() },
            Recording { path: dry.clone(), dry_path: None, ..take.clone() },
            Recording { path: package.join("../outside.wav"), dry_path: None, ..take.clone() },
        ] {
            assert!(delete_take(&invalid).is_err());
            assert!(rename_take(&invalid, "other").is_err());
        }
        assert_eq!(pcm(dry).1, [i16::MIN, 1]);
        assert_eq!(pcm(&take.path).1, [i16::MAX, -2]);
        assert_eq!(pcm(&legacy).1, [12, 13]);
        // A partial or mismatched pair must not become a standalone WAV.
        write_pcm(dry, 16_000, &[1, 2]);
        assert_eq!(list_recordings(&dir.0).len(), 1);
        assert!(delete_take(&take).is_err());
        write_pcm(dry, 8000, &[1]);
        assert_eq!(list_recordings(&dir.0).len(), 1);
        fs::remove_file(dry).unwrap();
        assert!(rename_take(&take, "other").is_err());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_staging_directory_cannot_publish_or_unlink_foreign_stems() {
        use std::os::unix::fs::symlink;
        let dir = TestDir::new();
        let foreign = dir.0.join("foreign");
        fs::create_dir(&foreign).unwrap();
        let other = foreign.join(PROCESSED);
        write_pcm(&other, 8000, &[14]);
        let mut pending = PendingTake::reserve(&dir.0, "export", false, false).unwrap();
        pending.writer(false, pcm(&other).0).unwrap().finalize().unwrap();
        fs::rename(&pending.stage, dir.0.join("moved-stage")).unwrap();
        symlink(&foreign, &pending.stage).unwrap();
        assert!(pending.publish().is_err());
        assert_eq!(pcm(&other).1, [14]);
        assert!(!dir.0.join("export.wav").exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_neither_followed_nor_replaced() {
        use std::os::unix::fs::symlink;
        let dir = TestDir::new();
        let take = pair(&dir.0);
        let root = dir.0.join("mine.wav");
        write_pcm(&root, 8000, &[99, 100]);
        let dangling = dir.0.join("reserved.wav");
        symlink(dir.0.join("missing"), &dangling).unwrap();
        assert!(rename_take(&take, "reserved").is_err());
        assert!(fs::symlink_metadata(&dangling).unwrap().is_symlink());
        let alias = dir.0.join("alias.gvatake");
        symlink(take.path.parent().unwrap(), &alias).unwrap();
        let alias_take = Recording { path: alias.join(PROCESSED), dry_path: Some(alias.join(DI)), duration_secs: 0.0 };
        assert!(delete_take(&alias_take).is_err());
        let dry = take.dry_path.as_ref().unwrap();
        fs::remove_file(dry).unwrap();
        symlink(&root, dry).unwrap();
        assert!(delete_take(&take).is_err());
        assert!(rename_take(&take, "safe").is_err());
        let listed = list_recordings(&dir.0);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].path, root);
        assert_eq!(pcm(&root).1, [99, 100]);
    }
}
