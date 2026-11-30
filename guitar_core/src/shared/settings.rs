//! Small persisted-across-restarts app config (Phase 3.4 of ROADMAP.md).
//!
//! Window size/position is handled separately by eframe's own "persistence"
//! feature (see `guitar_desktop::main`), so this only covers the state that's
//! specific to this app: last-used input/output device and the last-loaded
//! preset, so a restart drops the user back roughly where they left off.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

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
}

impl Default for PracticePrefs {
    fn default() -> Self {
        Self { extra_latency_ms: 0.0, tolerance_ms: 120.0, strictness: 0.5 }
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

/// Loads settings from disk, falling back to `AppSettings::default()` if the
/// file doesn't exist yet or fails to parse -- a missing/corrupt settings
/// file should never block the app from starting.
pub fn load_settings() -> AppSettings {
    settings_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|contents| serde_json::from_str(&contents).ok())
        .unwrap_or_default()
}

/// Best-effort save: failures (no writable config dir, I/O error) are
/// silently ignored since losing "remember last device" state isn't worth
/// surfacing an error to the user over.
pub fn save_settings(settings: &AppSettings) {
    let _ = try_save_settings(settings);
}

/// A newly learned live controller mapping should report a failed save, not silently
/// disappear at the next gig. Use the same atomic settings writer as the other panels.
pub(crate) fn try_save_settings(settings: &AppSettings) -> std::io::Result<()> {
    let Some(path) = settings_path() else {
        if cfg!(test) { return Ok(()); } // Never write the developer's settings in a UI test.
        return Err(std::io::Error::other(crate::shared::i18n::tr("No settings folder", "Sem pasta de ajustes")));
    };
    write_settings_at(settings, &path)
}

fn write_settings_at(settings: &AppSettings, path: &std::path::Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() { fs::create_dir_all(parent)?; }
    let json = serde_json::to_vec_pretty(settings).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json)?;
    fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        write_settings_at(&prefs, &path).unwrap();
        let saved = fs::read(&path).unwrap();
        let restored: AppSettings = serde_json::from_slice(&saved).unwrap();
        assert_eq!(restored.ui.midi, prefs.ui.midi);
        // The existing file can't also be the directory of another save.
        assert!(write_settings_at(&prefs, &path.join("settings.json")).is_err());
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
            practice: PracticePrefs { extra_latency_ms: 15.0, tolerance_ms: 80.0, strictness: 0.7 },
            ui: UiPrefs { theme: ThemePref::Light, zoom: 1.25, setlist: vec![PresetRef::Factory("Rock Lead".into())], ..Default::default() },
            practice_log: BTreeMap::from([("/tabs/song.gp5".to_string(), PracticeRecord { runs: 3, ..Default::default() })]),
            tab_library_dir: Some(PathBuf::from("/tabs")),
            spotify_tab_links: BTreeMap::from([("4uLU6hMCjMI75M1A2tKUQC".to_string(), PathBuf::from("/tabs/acdc.gp5"))]),
            tab_repository_dir: Some(PathBuf::from("/repo")),
            transcription_guitar_model: GuitarModel::Electric,
            transcription_fingering: Fingering::Viterbi,
            transcription_tone: true,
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

    #[test]
    fn missing_file_yields_default() {
        // load_settings must never panic even if no settings file exists yet;
        // exercised indirectly since we can't isolate `dirs::config_dir()`
        // per-test, so just confirm the fallback path itself doesn't panic.
        let _ = load_settings();
    }
}
