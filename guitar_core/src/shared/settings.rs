//! Small persisted-across-restarts app config (Phase 3.4 of ROADMAP.md).
//!
//! Window size/position is handled separately by eframe's own "persistence"
//! feature (see `guitar_desktop::main`), so this only covers the state that's
//! specific to this app: last-used input/output device and the last-loaded
//! preset, so a restart drops the user back roughly where they left off.

pub(crate) mod setup_save;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::transcribe::fingering_net::Fingering;
use crate::transcribe::guitar_crnn::GuitarModel;

/// Identifies which preset was last loaded, so it can be reloaded on the next
/// launch. User presets are referenced by their file path (works even if
/// renamed by editing the file, though a rename via the UI changes the path);
/// factory presets have no file on disk, so they're referenced by name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PresetRef {
    User(PathBuf),
    Factory(String),
}

/// Per-tab backing-track choice and manual sync, so reopening a tab brings
/// its audio back already aligned.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TabSyncSettings {
    pub audio_path: Option<PathBuf>,
    /// The user removed the tab's audio: don't bring back the embedded or
    /// transcribed recording either.
    pub no_audio: bool,
    /// Backing-track time (seconds) at which bar 1 starts.
    pub offset_secs: f64,
    /// Recording tempo divided by the tab's notated tempo.
    pub tempo_ratio: f64,
}

impl Default for TabSyncSettings {
    fn default() -> Self {
        Self { audio_path: None, no_audio: false, offset_secs: 0.0, tempo_ratio: 1.0 }
    }
}

/// Tab-player practice mode knobs (see `frontend::lib::practice`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PracticePrefs {
    /// Added to the measured audio round-trip latency, for interfaces whose
    /// real latency is higher than what the driver reports.
    pub extra_latency_ms: f32,
    /// How early/late a note may be picked and still count.
    pub tolerance_ms: f32,
    /// 0 = lenient, 1 = strict.
    pub strictness: f32,
    /// Check the articulation of annotated single notes instead of just their frets.
    #[serde(default)]
    pub check_techniques: bool,
    #[serde(default)]
    pub input: PracticeInputPrefs,
}

/// Instrument-specific scoring is on by default. Echo reduction is only
/// useful with speakers and a microphone, so a DI user's input is untouched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PracticeInputPrefs {
    pub bass_register: bool,
    pub drum_hits: bool,
    pub reduce_bleed: bool,
}

impl Default for PracticeInputPrefs {
    fn default() -> Self {
        Self { bass_register: true, drum_hits: true, reduce_bleed: false }
    }
}

impl Default for PracticePrefs {
    fn default() -> Self {
        Self { extra_latency_ms: 0.0, tolerance_ms: 120.0, strictness: 0.5, check_techniques: false, input: PracticeInputPrefs::default() }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemePref {
    #[default]
    Dark,
    Light,
    /// Follow the operating system.
    System,
}

/// What the Tabs page draws for the selected track.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StaffView {
    #[default]
    Tab,
    /// Standard notation only.
    Notation,
    /// Standard notation above the tab.
    Both,
}

impl StaffView {
    pub fn notation(self) -> bool {
        matches!(self, StaffView::Notation | StaffView::Both)
    }

    pub fn tab(self) -> bool {
        matches!(self, StaffView::Tab | StaffView::Both)
    }
}

/// Look and feel, master levels, tuner, metronome and controller settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    pub theme: ThemePref,
    /// UI language (`shared::i18n`).
    pub language: crate::shared::i18n::LanguagePref,
    /// UI scale (egui zoom factor).
    pub zoom: f32,
    pub output_volume_db: f32,
    pub input_gain_db: f32,
    /// Tuner reference pitch for A4, in Hz.
    pub tuner_reference_hz: f32,
    /// Name of the tuning the tuner shows string targets for
    /// (see `frontend::lib::tunings`).
    pub tuner_tuning: String,
    /// Silence the speakers while the tuner page is open.
    pub mute_while_tuning: bool,
    pub metronome_bpm: f32,
    /// 0 = no accent.
    pub metronome_beats_per_bar: u32,
    pub metronome_volume: f32,
    /// Record everything heard (guitar + metronome + song) instead of the guitar alone.
    pub record_mix: bool,
    /// Default PCM word length when exporting a loop (false = 16, true = 24).
    #[serde(default)]
    pub loop_pcm24: bool,
    /// The tuner, practice mode and analyzer hear the guitar before the
    /// pedals (effects confuse pitch detection).
    pub analysis_dry: bool,
    /// Page shown at launch (`frontend::gui::Page::key`).
    pub last_page: Option<String>,
    /// Presets in performance order, for next/previous switching and MIDI
    /// program changes. Empty = every preset, user ones first.
    pub setlist: Vec<PresetRef>,
    pub midi: crate::shared::midi::MidiPrefs,
    /// Tab, standard notation or both on the Tabs page.
    pub staff_view: StaffView,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme: ThemePref::Dark,
            language: Default::default(),
            zoom: 1.0,
            output_volume_db: 0.0,
            input_gain_db: 0.0,
            tuner_reference_hz: 440.0,
            tuner_tuning: "Standard".into(),
            mute_while_tuning: false,
            metronome_bpm: 120.0,
            metronome_beats_per_bar: 4,
            metronome_volume: 1.0,
            record_mix: false,
            loop_pcm24: false,
            analysis_dry: true,
            last_page: None,
            setlist: Vec::new(),
            midi: Default::default(),
            staff_view: StaffView::Tab,
        }
    }
}

/// Practice-mode history for one tab.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PracticeRecord {
    /// Best note accuracy (0..1) of a full run, per track name.
    pub best_accuracy: BTreeMap<String, f32>,
    /// Number of runs that judged at least one note.
    pub runs: u32,
    /// Unix seconds of the last run.
    pub last_run_unix: u64,
    /// Recent per-track attempts; older runs still contribute to the best score.
    #[serde(default, skip_serializing_if = "super::practice_timing::TimingHistory::is_empty")]
    pub timing: super::practice_timing::TimingHistory,
}

// `serde(default)` keeps settings files written by older versions loadable
// when fields are added (a parse failure would reset every setting).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub last_preset: Option<PresetRef>,
    /// Requested host-callback buffer size in frames (see
    /// `backend::capture::resolve_stream_config`); `None` uses the
    /// `shared::config::GLOBAL_CONFIG` default.
    pub buffer_frames: Option<u32>,
    /// SoundFont (.sf2) used by the tab player's synthesizer.
    pub soundfont_path: Option<PathBuf>,
    /// Last tab opened in the tab player, reopened on launch.
    pub last_tab: Option<PathBuf>,
    /// Tabs opened in the tab player, most recent first (at most 10, see
    /// `frontend::ui::tab_start::push_recent`).
    pub recent_tabs: Vec<PathBuf>,
    /// Keyed by the tab file's path.
    pub tab_sync: BTreeMap<String, TabSyncSettings>,
    pub practice: PracticePrefs,
    pub ui: UiPrefs,
    /// Practice history keyed by the tab file's path.
    pub practice_log: BTreeMap<String, PracticeRecord>,
    /// Folder of Guitar Pro files matched against Spotify tracks by name.
    pub tab_library_dir: Option<PathBuf>,
    /// Tabs the user linked by hand, keyed by Spotify track ID.
    pub spotify_tab_links: BTreeMap<String, PathBuf>,
    /// Where transcriptions are saved; `None` uses
    /// `shared::tab::repository::default_repository_dir`.
    pub tab_repository_dir: Option<PathBuf>,
    /// Guitar CRNN for transcriptions when the electric fine-tune is
    /// installed (see `transcribe::guitar_crnn::GuitarModel`).
    pub transcription_guitar_model: GuitarModel,
    /// Learned fingering when its model is installed, or the Viterbi
    /// (see `transcribe::fingering_net::Fingering`).
    pub transcription_fingering: Fingering,
    /// Also estimate each guitar track's tone and save it as presets
    /// (`tone::save_presets`).
    pub transcription_tone: bool,
    /// The player's guitar, measured from a DI recording of it
    /// (`tone::calibrate`): tone estimates are fitted for it.
    pub tone_guitar: Option<crate::tone::GuitarCalibration>,
    /// The user finished or dismissed setup; don't interrupt subsequent launches.
    #[serde(default)]
    pub onboarding_done: bool,
    /// Last setup step (1–5), including when paused. Zero starts a fresh guide.
    #[serde(default)]
    pub onboarding_step: u8,
    /// Non-first input jacks by host device name, stored zero-based. The default
    /// empty map keeps the historical first-channel behavior for every device.
    #[serde(default)]
    pub input_channels: BTreeMap<String, u16>,
}

impl AppSettings {
    /// The host may report a much larger maximum than a useful real-time buffer.
    /// A hand-edited setting must not request a multi-gigabyte audio callback.
    pub fn audio_buffer_frames(&self) -> u32 {
        use super::config::{BUFFER_SIZE_OPTIONS_FRAMES as FRAMES, GLOBAL_CONFIG};
        self.buffer_frames.unwrap_or(GLOBAL_CONFIG.buffer_size as u32).clamp(FRAMES[0], FRAMES[FRAMES.len() - 1])
    }
}

const SETTINGS_SUBPATH: &str = "guitar_virtual_amp/settings.json";

/// Resolves the per-platform settings file path via `dirs::config_dir()`.
/// Returns `None` on platforms without a resolvable config directory (e.g.
/// Android), same caveat as `preset::user_preset_dir`.
pub fn settings_path() -> Option<PathBuf> {
    // Unit tests drive UI panels that save settings; never let them touch
    // the developer's real settings file.
    if cfg!(test) {
        return None;
    }
    dirs::config_dir()
        .map(|base| base.join(SETTINGS_SUBPATH))
        // Android has no config dir: use the app's private storage, set by
        // the Android entry point through `paths::set_app_data_dir`.
        .or_else(|| crate::shared::paths::app_data_dir().map(|dir| dir.join("settings.json")))
}

#[derive(Clone, Debug)]
pub(crate) enum SettingsWarning {
    NoConfigDir,
    Load(String),
    Save(String),
}

/// Only used after strict deserialization failed. Both structs use serde(default),
/// so a one-field object lets serde validate that field without its siblings.
fn recover_settings(contents: &str) -> AppSettings {
    use serde_json::{Map, Value};

    fn keep_valid<T: serde::de::DeserializeOwned>(fields: &mut Map<String, Value>) {
        fields.retain(|key, value| serde_json::from_value::<T>(serde_json::json!({key: value})).is_ok());
    }

    let Ok(Value::Object(mut fields)) = serde_json::from_str(contents) else {
        return AppSettings::default();
    };
    if let Some(Value::Object(ui)) = fields.get_mut("ui") {
        keep_valid::<UiPrefs>(ui);
    }
    keep_valid::<AppSettings>(&mut fields);
    serde_json::from_value(Value::Object(fields)).unwrap_or_default()
}

struct SettingsFile {
    path: Option<PathBuf>,
    // Only replace a file we successfully loaded or created. Even a first
    // save mustn't overwrite a file that appeared after a missing-file load.
    may_replace: bool,
    warning: Option<SettingsWarning>,
}

impl SettingsFile {
    fn new(path: Option<PathBuf>) -> Self {
        let warning = path.is_none().then_some(SettingsWarning::NoConfigDir);
        Self { path, may_replace: false, warning }
    }

    fn load(&mut self) -> AppSettings {
        let Some(path) = &self.path else { return AppSettings::default() };
        self.may_replace = false;
        self.warning = None;
        let contents = match fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(e) if e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => return AppSettings::default(),
            Err(e) => {
                self.warning = Some(SettingsWarning::Load(format!("{}: {e}", path.display())));
                return AppSettings::default();
            }
        };
        // Serde also accepts positional arrays for structs, including [] with
        // serde(default). Only an object with named settings is safe to replace.
        if !contents.trim_start().starts_with('{') {
            self.warning = Some(SettingsWarning::Load(format!("{}: expected a JSON object", path.display())));
            return AppSettings::default();
        }
        match serde_json::from_str(&contents) {
            Ok(settings) => {
                self.may_replace = true;
                settings
            }
            Err(e) => {
                self.warning = Some(SettingsWarning::Load(format!("{}: {e}", path.display())));
                if e.is_data() { recover_settings(&contents) } else { AppSettings::default() }
            }
        }
    }

    fn save(&mut self, settings: &AppSettings) {
        let Some(path) = &self.path else { return };
        // Includes the unconditional exit save: recovered values are for this
        // session only, never a replacement for the original bytes.
        if matches!(self.warning, Some(SettingsWarning::Load(_))) {
            return;
        }
        match write_settings(path, settings, self.may_replace) {
            Ok(()) => {
                self.may_replace = true;
                self.warning = None;
            }
            Err(e) => {
                let detail = format!("{}: {e}", path.display());
                log::warn!("Could not save settings: {detail}");
                self.warning = Some(SettingsWarning::Save(detail));
            }
        }
    }
}

fn write_settings(path: &Path, settings: &AppSettings, replace: bool) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut stage = tempfile::NamedTempFile::new_in(dir)?;
    stage.write_all(&serde_json::to_vec_pretty(settings)?)?;
    stage.as_file().sync_all()?;
    let result = if replace { stage.persist(path) } else { stage.persist_noclobber(path) };
    result.map(|_| ()).map_err(|e| e.error)
}

// All callers, including on_exit, use the same load decision for this path.
fn settings_file() -> MutexGuard<'static, SettingsFile> {
    static FILE: LazyLock<Mutex<SettingsFile>> = LazyLock::new(|| Mutex::new(SettingsFile::new(settings_path())));
    FILE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Missing or unreadable settings never prevent startup.
pub fn load_settings() -> AppSettings {
    settings_file().load()
}

/// On failure the Settings page explains why changes are not being saved.
pub fn save_settings(settings: &AppSettings) {
    // The setup wizard coalesces one frame's saves into a single ordered write on a worker.
    if !setup_save::captured() {
        settings_file().save(settings);
    }
}

pub(crate) fn settings_warning() -> Option<SettingsWarning> {
    settings_file().warning.clone()
}

/// For an explicit result the user expects to keep (e.g. a practice take), the caller can report a
/// failed save without losing the in-memory result.
pub(crate) fn save_settings_checked(settings: &AppSettings) -> std::io::Result<()> {
    if cfg!(test) { return Ok(()); } // Never write the user's real settings during tests.
    let mut file = settings_file();
    file.save(settings);
    match &file.warning {
        Some(SettingsWarning::Save(detail)) | Some(SettingsWarning::Load(detail)) => Err(io::Error::other(detail.clone())),
        Some(SettingsWarning::NoConfigDir) => Err(io::Error::new(io::ErrorKind::NotFound, "settings directory unavailable")),
        None => Ok(()),
    }
}

#[cfg(test)]
pub(crate) fn write_settings_to(settings: &AppSettings, path: &Path) -> io::Result<()> {
    write_settings(path, settings, true)
}

/// A user-initiated save (e.g. remembering a local tab) can surface an I/O failure.
pub(crate) fn try_save_settings(settings: &AppSettings) -> std::io::Result<()> {
    save_settings_checked(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_buffer_requests_stay_in_the_app_range() {
        for (stored, frames) in [(None, 1024), (Some(0), 32), (Some(256), 256), (Some(u32::MAX), 4096)] {
            assert_eq!(AppSettings { buffer_frames: stored, ..Default::default() }.audio_buffer_frames(), frames);
        }
    }

    #[test]
    fn midi_profile_is_written_to_disk_and_write_errors_do_not_replace_the_settings_file() {
        use crate::shared::midi::{MidiAction, MidiTrigger};
        let tmp = std::env::temp_dir().join(format!("gva-midi-prefs-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&tmp).unwrap();
        let path = tmp.join("settings.json");
        let mut prefs = AppSettings::default();
        prefs.ui.midi.input_port = Some("Test board".into());
        prefs.ui.midi.profile_mut().bind(MidiTrigger::Note { channel: 3, note: 64 }, MidiAction::TapTempo);
        write_settings_to(&prefs, &path).unwrap();
        let saved = fs::read(&path).unwrap();
        let restored: AppSettings = serde_json::from_slice(&saved).unwrap();
        assert_eq!(restored.ui.midi, prefs.ui.midi);
        // The existing file can't also be the directory of another save.
        assert!(write_settings_to(&prefs, &path.join("settings.json")).is_err());
        assert_eq!(fs::read(&path).unwrap(), saved);
        fs::remove_file(path).unwrap();
        fs::remove_dir(tmp).unwrap();
    }

    #[test]
    fn round_trips_through_json() {
        let settings = AppSettings {
            input_device: Some("Mic".to_string()),
            output_device: Some("Speakers".to_string()),
            last_preset: Some(PresetRef::Factory("Clean Jazz".to_string())),
            buffer_frames: Some(256),
            soundfont_path: Some(PathBuf::from("/sf/FluidR3_GM.sf2")),
            last_tab: Some(PathBuf::from("/tabs/song.gp5")),
            recent_tabs: vec![PathBuf::from("/tabs/song.gp5"), PathBuf::from("/tabs/other.gp")],
            tab_sync: BTreeMap::from([(
                "/tabs/song.gp5".to_string(),
                TabSyncSettings {
                    audio_path: Some(PathBuf::from("/music/song.mp3")),
                    no_audio: false,
                    offset_secs: 1.25,
                    tempo_ratio: 1.01,
                },
            )]),
            practice: PracticePrefs {
                extra_latency_ms: 15.0, tolerance_ms: 80.0, strictness: 0.7, check_techniques: true,
                input: PracticeInputPrefs { bass_register: false, drum_hits: false, reduce_bleed: true },
            },
            ui: UiPrefs { theme: ThemePref::Light, zoom: 1.25, setlist: vec![PresetRef::Factory("Rock Lead".into())], ..Default::default() },
            practice_log: BTreeMap::from([("/tabs/song.gp5".to_string(), PracticeRecord { runs: 3, ..Default::default() })]),
            tab_library_dir: Some(PathBuf::from("/tabs")),
            spotify_tab_links: BTreeMap::from([("4uLU6hMCjMI75M1A2tKUQC".to_string(), PathBuf::from("/tabs/acdc.gp5"))]),
            tab_repository_dir: Some(PathBuf::from("/repo")),
            transcription_guitar_model: GuitarModel::Electric,
            transcription_fingering: Fingering::Viterbi,
            transcription_tone: true,
            onboarding_done: true,
            onboarding_step: 4,
            input_channels: BTreeMap::from([("Mic".into(), 1)]),
            tone_guitar: Some(crate::tone::GuitarCalibration {
                colour: crate::tone::GuitarColour { db: vec![1.5, -2.0], hz: vec![500.0, 2000.0] },
                seconds: 62.0,
                notes: 140,
                level: Some(0.006),
            }),
        };
        let json = serde_json::to_string(&settings).expect("serialize");
        let restored: AppSettings = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(settings, restored);
    }

    #[test]
    fn practice_timing_checked_save_writes_results_or_returns_an_error() {
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("gva_timing_settings_{}_{unique}", std::process::id()));
        let path = dir.join("settings.json");
        let mut s = AppSettings::default();
        s.practice_log.insert("tab".into(), PracticeRecord { runs: 3, ..Default::default() });
        write_settings_to(&s, &path).unwrap();
        // A regular file cannot be a parent directory. The previous save
        // remains readable and the user can be told the new one failed.
        assert!(write_settings_to(&s, &path.join("another.json")).is_err());
        assert_eq!(serde_json::from_slice::<AppSettings>(&fs::read(&path).unwrap()).unwrap(), s);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn looper_export_depth_persists_without_changing_old_recording_preferences() {
        let legacy: UiPrefs = serde_json::from_str(r#"{"record_mix":true}"#).unwrap();
        assert!(legacy.record_mix && !legacy.loop_pcm24);
        let prefs = UiPrefs { loop_pcm24: true, ..legacy };
        let saved = serde_json::to_string(&prefs).unwrap();
        assert_eq!(serde_json::from_str::<UiPrefs>(&saved).unwrap(), prefs);
    }

    #[test]
    fn settings_from_older_versions_still_load() {
        // Written before the tab-player fields existed.
        let json = r#"{"input_device":"Mic","output_device":null,"last_preset":null,"buffer_frames":128}"#;
        let restored: AppSettings = serde_json::from_str(json).expect("deserialize");
        assert_eq!(restored.input_device.as_deref(), Some("Mic"));
        assert_eq!(restored.buffer_frames, Some(128));
        assert!(restored.tab_sync.is_empty());
        assert!(restored.recent_tabs.is_empty());
        assert_eq!(restored.practice, PracticePrefs::default());
        assert_eq!(restored.transcription_guitar_model, GuitarModel::Gaps);
        assert_eq!(restored.transcription_fingering, Fingering::Learned);
        assert!(!restored.transcription_tone);
        // A tab_sync entry from before `no_audio` keeps the rest of the file.
        let json = r#"{"input_device":"Mic","tab_sync":{"/t.gp5":{"audio_path":"/a.mp3","offset_secs":1.5,"tempo_ratio":1.0}}}"#;
        let restored: AppSettings = serde_json::from_str(json).expect("deserialize");
        assert_eq!(restored.input_device.as_deref(), Some("Mic"));
        let sync = &restored.tab_sync["/t.gp5"];
        assert_eq!((sync.offset_secs, sync.no_audio), (1.5, false));
    }

    fn temp_settings() -> (tempfile::TempDir, PathBuf, SettingsFile) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let file = SettingsFile::new(Some(path.clone()));
        (dir, path, file)
    }

    #[test]
    fn missing_file_is_normal_and_first_save_creates_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config/settings.json");
        let mut file = SettingsFile::new(Some(path.clone()));
        let mut settings = file.load();
        assert_eq!(settings, AppSettings::default());
        assert!(file.warning.is_none());
        assert!(!path.exists());

        settings.buffer_frames = Some(256);
        file.save(&settings);
        assert!(file.warning.is_none());
        assert_eq!(SettingsFile::new(Some(path)).load(), settings);
    }

    #[test]
    fn saves_loaded_file_without_touching_existing_scratch() {
        let (dir, path, mut file) = temp_settings();
        fs::write(&path, br#"{"buffer_frames":128}"#).unwrap();
        let scratch = dir.path().join("settings.json.tmp");
        fs::write(&scratch, b"someone else's work").unwrap();

        let mut settings = file.load();
        assert_eq!(settings.buffer_frames, Some(128));
        settings.input_device = Some("Mic".into());
        file.save(&settings);
        assert!(file.warning.is_none());
        assert_eq!(file.load(), settings);
        assert_eq!(fs::read(scratch).unwrap(), b"someone else's work");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn invalid_fields_spare_other_preferences_and_block_exit_save() {
        let (_dir, path, mut file) = temp_settings();
        let bytes = br#"{
            "ui": { "theme": "FutureTheme", "language": "Portuguese",
                    "midi": {"input_port": "Footswitch", "bindings": [
                        {"trigger": {"ProgramChange": {"channel": 1}}, "action": "SetlistSlot"}]},
                    "setlist": [{"Factory": "Lead"}] },
            "transcription_fingering": "FutureFingering",
            "practice_log": {"song": {"runs": 7}}
        }
        "#;
        fs::write(&path, bytes).unwrap();
        let mut settings = file.load();
        assert!(matches!(&file.warning, Some(SettingsWarning::Load(detail)) if detail.contains("FutureTheme")));
        assert_eq!(settings.ui.theme, ThemePref::default());
        assert_eq!(settings.transcription_fingering, Fingering::default());
        assert_eq!(settings.ui.language, crate::shared::i18n::LanguagePref::Portuguese);
        assert_eq!(settings.ui.midi.input_port.as_deref(), Some("Footswitch"));
        assert_eq!(settings.ui.midi.base.bindings[0].action, crate::shared::midi::MidiAction::SetlistSlot);
        assert_eq!(settings.ui.setlist, vec![PresetRef::Factory("Lead".into())]);
        assert_eq!(settings.practice_log["song"].runs, 7);

        settings.buffer_frames = Some(512);
        file.save(&settings);
        assert!(matches!(file.warning, Some(SettingsWarning::Load(_))));
        assert_eq!(fs::read(path).unwrap().as_slice(), bytes);
    }

    #[test]
    fn corrupt_file_is_preserved_byte_for_byte() {
        let (_dir, path, mut file) = temp_settings();
        let cases: &[&[u8]] = &[b"{\"unknown\":\"\xff\"}\n", b"{\"ui\":", b"[]\r\n"];
        for &bytes in cases {
            fs::write(&path, bytes).unwrap();
            let settings = file.load();
            assert_eq!(settings, AppSettings::default());
            file.save(&settings);
            assert!(matches!(file.warning, Some(SettingsWarning::Load(_))));
            assert_eq!(fs::read(&path).unwrap().as_slice(), bytes);
        }
    }

    #[test]
    fn read_error_blocks_writes_until_a_fresh_load() {
        let (dir, path, mut file) = temp_settings();
        fs::create_dir(&path).unwrap(); // A directory isn't a readable settings file, even as root.
        let settings = file.load();
        assert_eq!(settings, AppSettings::default());
        assert!(matches!(&file.warning, Some(SettingsWarning::Load(detail)) if detail.contains("settings.json")));
        fs::rename(&path, dir.path().join("moved-aside")).unwrap();
        file.save(&settings);
        assert!(!path.exists(), "a stale session must not save after a load error");
        file.load();
        assert!(file.warning.is_none());
        file.save(&settings);
        assert!(path.is_file());
    }

    #[test]
    fn first_save_conflict_preserves_new_occupant_and_allows_retry() {
        let (dir, path, mut file) = temp_settings();
        let mut settings = file.load();
        settings.buffer_frames = Some(512);
        fs::write(&path, b"file created after load").unwrap();
        file.save(&settings);
        assert!(matches!(&file.warning, Some(SettingsWarning::Save(detail)) if detail.contains("settings.json")));
        assert_eq!(fs::read(&path).unwrap(), b"file created after load");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no leaked staging file");
        fs::rename(&path, dir.path().join("keep")).unwrap();
        file.save(&settings);
        assert!(file.warning.is_none());
        assert_eq!(file.load(), settings);
    }

    #[test]
    fn unavailable_config_dir_is_nonfatal_and_reported() {
        let mut file = SettingsFile::new(None);
        let settings = file.load();
        assert_eq!(settings, AppSettings::default());
        file.save(&settings);
        assert!(matches!(file.warning, Some(SettingsWarning::NoConfigDir)));
    }

    #[test]
    fn onboarding_migrates_without_losing_a_returning_players_devices_or_tone() {
        let old = r#"{"input_device":"Interface","buffer_frames":128,"last_preset":{"Factory":"Blues Crunch"},"ui":{"input_gain_db":-3.5}}"#;
        let settings: AppSettings = serde_json::from_str(old).unwrap();
        assert!(!settings.onboarding_done);
        assert_eq!(settings.onboarding_step, 0);
        assert!(settings.input_channels.is_empty());
        assert_eq!(settings.input_device.as_deref(), Some("Interface"));
        assert_eq!(settings.buffer_frames, Some(128));
        assert_eq!(settings.last_preset, Some(PresetRef::Factory("Blues Crunch".into())));
        assert_eq!(settings.ui.input_gain_db, -3.5);
    }

    #[test]
    fn practice_input_defaults_do_not_reset_older_latency_calibration() {
        let legacy = r#"{"practice":{"extra_latency_ms":31,"tolerance_ms":75,"strictness":0.8}}"#;
        let restored: AppSettings = serde_json::from_str(legacy).expect("old practice settings");
        assert_eq!(restored.practice.extra_latency_ms, 31.0);
        assert_eq!(restored.practice.tolerance_ms, 75.0);
        assert!(restored.practice.input.bass_register && restored.practice.input.drum_hits);
        assert!(!restored.practice.input.reduce_bleed, "DI users keep the original signal");
    }

    #[test]
    fn missing_file_yields_default() {
        // load_settings must never panic even if no settings file exists yet;
        // exercised indirectly since we can't isolate `dirs::config_dir()`
        // per-test, so just confirm the fallback path itself doesn't panic.
        let _ = load_settings();
    }
}
