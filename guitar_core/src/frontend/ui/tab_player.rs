//! "Tabs" page: open a Guitar Pro file, see its tablature with a playback
//! cursor, and play it with the SoundFont synth (per-track mute/solo) and/or
//! an original recording synchronized to the score.
//!
//! File parsing, audio decoding and SoundFont loading run on background
//! threads; results are polled once per frame.
//!
//! Practice mode (`frontend::lib::practice`) listens to the guitar input
//! while the song plays and colors each note of the selected track green
//! (played right) or red (wrong or missing).
//!
//! The "Timbre" row suggests a pedal chain for the selected track (see
//! `shared::tab::tone`); applying it is returned to the app from [`TabPlayerPanel::ui`].

mod file_tone;
pub use file_tone::TabToneChoice;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam::channel::{bounded, Receiver};
use eframe::egui::{self, Color32, Key, RichText, Ui};
use rustysynth::SoundFont;

use crate::frontend::lib::tunings::{Tuning, label as tuning_label};
use crate::frontend::style::{self, Palette};
use crate::frontend::ui::soundfont::{self, CardAction};
use crate::frontend::ui::tab_start::{drop_zone, push_recent, TabStartPage};
use crate::frontend::ui::tab_edit::{Outcome as EditOutcome, TabEditor};
use crate::frontend::ui::tab_view::TabOverlay;

use crate::backend::audio_file::{self, DecodedAudio, AUDIO_EXTENSIONS};
use crate::backend::song_player::SongPlayer;
use crate::frontend::lib::practice::{bass, drums, LoopClock, PracticeSession, PracticeSettings};
use crate::frontend::ui::tab_view::{tab_view, CursorPos, TabLayout};
use crate::frontend::ui::transcribe::TranscribePanel;
use crate::shared::config::GLOBAL_CONFIG;
use crate::shared::i18n::tr;
use crate::trf;
use crate::shared::preset::{self, Preset};
use crate::shared::settings::{save_settings, AppSettings, PracticePrefs, PresetRef, StaffView, TabSyncSettings};
use crate::shared::tab::tone::{guess_tone, preset_fits_song, preset_fits_track};
use crate::shared::tab::import::{load_score_file, SUPPORTED_EXTENSIONS};
use crate::shared::tab::repository;
use crate::shared::tab::model::Score;
use crate::shared::tab::timeline::{SyncMap, Timeline};

mod timing;
#[cfg(test)]
mod timing_tests;

/// How often to look for a SoundFont again while the Tabs page says
/// there's none (a listing of a few folders, see `ui::soundfont`).
const SOUNDFONT_RECHECK: Duration = Duration::from_secs(4);
/// How long a message that isn't an error stays in the info row.
const MESSAGE_SECS: Duration = Duration::from_secs(8);

pub(super) struct LoadedTab {
    path: PathBuf,
    score: Arc<Score>,
    timeline: Arc<Timeline>,
}

impl LoadedTab {
    pub(super) fn read(path: PathBuf) -> Result<Self, String> {
        let score = load_score_file(&path)?;
        let timeline = Timeline::build(&score);
        Ok(Self { path, score: Arc::new(score), timeline: Arc::new(timeline) })
    }
}

#[derive(Clone, Debug, PartialEq)]
enum BackingSource {
    File(PathBuf),
    /// Audio embedded in a Guitar Pro 8 file.
    Embedded,
}

struct Backing {
    source: BackingSource,
    duration_secs: f64,
}

pub(crate) type Pending<T> = Option<Receiver<Result<T, String>>>;

type AudioResult = Result<Arc<DecodedAudio>, String>;

/// Separating an open tab's tracks again (`transcribe::separate_tab_tracks`).
struct SeparateJob {
    tab: PathBuf,
    result: Receiver<Result<repository::TabMetadata, String>>,
    /// Thousandths done.
    progress: Arc<std::sync::atomic::AtomicU32>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

pub(crate) fn spawn<T: Send + 'static>(job: impl FnOnce() -> Result<T, String> + Send + 'static) -> Receiver<Result<T, String>> {
    let (tx, rx) = bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send(job());
    });
    rx
}

pub(crate) fn poll<T>(pending: &mut Pending<T>) -> Option<Result<T, String>> {
    let result = received(pending.as_ref()?)?;
    *pending = None;
    Some(result)
}

fn received<T>(rx: &Receiver<Result<T, String>>) -> Option<Result<T, String>> {
    match rx.try_recv() {
        Ok(result) => Some(result),
        Err(crossbeam::channel::TryRecvError::Empty) => None,
        Err(crossbeam::channel::TryRecvError::Disconnected) => Some(Err(tr(
            "File loading stopped unexpectedly. Try opening it again.",
            "O carregamento do arquivo parou inesperadamente. Tente abri-lo de novo.",
        ).into())),
    }
}

fn format_time(secs: f64) -> String {
    let secs = secs.max(0.0) as u64;
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// Width of `text` drawn as a button label.
fn text_width(ui: &Ui, text: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    ui.fonts(|f| f.layout_no_wrap(text.to_owned(), font, Color32::WHITE).size().x)
}

/// In a `horizontal_wrapped` row, starts a new row unless `width` points
/// still fit on this one. egui wraps plain widgets by itself, but not
/// widgets drawn in a child `Ui` (sliders, combo boxes, groups): those run
/// off the right edge instead.
fn keep_together(ui: &mut Ui, width: f32) {
    let row_started = ui.cursor().left() > ui.max_rect().left() + 0.5;
    if row_started && ui.available_size_before_wrap().x < width {
        ui.end_row();
    }
}

/// A vertical separator between groups of a wrapped row. Left out on
/// phones, where rows wrap after almost every group and would end in a
/// dangling line.
fn row_separator(ui: &mut Ui) {
    if ui.ctx().screen_rect().width() >= style::NARROW_WIDTH {
        ui.separator();
    }
}

/// A slider with its label, kept on one row of a wrapped layout.
fn labeled_slider(ui: &mut Ui, slider: egui::Slider, label: &str) -> egui::Response {
    labeled_slider_enabled(ui, true, slider, label)
}

fn labeled_slider_enabled(ui: &mut Ui, enabled: bool, slider: egui::Slider, label: &str) -> egui::Response {
    let spacing = ui.spacing();
    // Rail, value field (about `interact_size.x` plus padding) and label.
    let width = spacing.slider_width + spacing.interact_size.x + 2.0 * spacing.button_padding.x + 2.0 * spacing.item_spacing.x + text_width(ui, label);
    keep_together(ui, width);
    ui.add_enabled(enabled, slider.text(label))
}

/// A small button for the info row; full size on touch screens.
fn chip(ui: &mut Ui, text: impl Into<egui::WidgetText>) -> egui::Response {
    if ui.ctx().screen_rect().width() < style::NARROW_WIDTH { ui.button(text) } else { ui.small_button(text) }
}

/// A compact card for the Loop, Practice and Tracks panels.
fn panel_card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let palette = Palette::of(ui.ctx());
    ui.add_space(style::space::S);
    style::card_frame(&palette)
        .inner_margin(egui::Margin::same(style::space::S as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| extensions.contains(&e.to_ascii_lowercase().as_str()))
}

fn tab_key(path: &Path) -> String {
    path.display().to_string()
}

pub struct TabPlayerPanel {
    player: SongPlayer,
    tab: Option<LoadedTab>,
    editor: Option<TabEditor>,
    is_edited_copy: bool,
    loading_tab: Pending<LoadedTab>,
    loading_soundfont: Pending<(PathBuf, Arc<SoundFont>)>,
    /// Keep the requested source while decoding so incompatible stems stay silent.
    loading_backing: Option<(BackingSource, Receiver<AudioResult>)>,
    soundfont_name: Option<String>,
    /// Text, whether it's an error, and when it was set (others fade out).
    message: Option<(String, bool, Instant)>,
    selected_track: usize,
    /// Built for `(track, width, view)`.
    layout: Option<(usize, f32, StaffView, TabLayout)>,
    /// Tab, standard notation or both (`UiPrefs::staff_view`).
    staff_view: StaffView,
    follow_cursor: bool,
    speed: f32,
    synth_gain: f32,
    backing_gain: f32,
    muted: Vec<bool>,
    soloed: Vec<bool>,
    /// Play the practiced track in the synth anyway (practice mode silences
    /// it: a microphone would pick it up as the guitar).
    hear_practiced: bool,
    /// What the player was last told about each track: synth, recording.
    sent_tracks: (Vec<bool>, Vec<bool>),
    /// Each track's instrument isolated from the recording (transcribed
    /// tabs, `TrackInfo::audio`).
    track_files: Vec<Option<PathBuf>>,
    /// Hear the isolated recording instead of the synth, per track.
    use_track_audio: Vec<bool>,
    /// Isolated recordings handed to the player, per track.
    track_audio_ready: Vec<bool>,
    loading_track_audio: Vec<(usize, Receiver<AudioResult>)>,
    /// The tab is a transcription whose recording is still there (its
    /// tracks can be separated again).
    separable: bool,
    /// "Separate the tracks" running: result, progress (0..1000), cancel.
    separating: Option<SeparateJob>,
    /// The transcription's bar sync, also when its recording is gone.
    transcription_sync: Option<SyncMap>,
    backing: Option<Backing>,
    use_backing: bool,
    /// Manual sync (used for user-loaded audio files).
    sync_offset: f64,
    tempo_ratio: f64,
    /// Sync from the file itself (Guitar Pro 8 embedded audio).
    file_sync: Option<SyncMap>,
    show_mixer: bool,
    practice_on: bool,
    /// Built for `(tab path, track index)`; rebuilt when either changes.
    practice: Option<(PathBuf, usize, PracticeSession)>,
    practice_prefs: PracticePrefs,
    mic_input: super::practice_inputs::PracticeMic,
    /// Device-only physical round trip. The UI must not subtract the current
    /// manual offset again, or convert the measured speaker delay to score time.
    driver_latency_secs: f32,
    /// `guess_tone` for `(track)` of the open tab.
    tone_guess: Option<(usize, Option<crate::shared::tab::tone::ToneGuess>)>,
    /// User presets whose song/artist metadata names the open tab's song.
    song_presets: Vec<(Preset, PathBuf)>,
    loading_song_presets: Pending<Vec<(Preset, PathBuf)>>,
    transcriber: TranscribePanel,
    /// Audio file and bar-accurate sync from a transcribed tab's sidecar.
    sidecar_sync: Option<(PathBuf, SyncMap)>,
    practice_loop: PracticeLoop,
    /// Count-in before playback, in bars (0 = off).
    count_in_bars: u32,
    show_heatmap: bool,
    /// The user asked to tune to this tab (see [`TabPlayerPanel::take_tuner_request`]).
    tuner_requested: bool,
    /// Playing state last frame, to notice the end of a run.
    was_playing: bool,
    /// Apply the cross-tab detail budget once to restored settings.
    timing_history_checked: bool,
    /// What the page shows while no tab is open.
    start: TabStartPage,
    /// Looking for a SoundFont on a worker thread (`ui::soundfont`).
    soundfont_search: Pending<Option<PathBuf>>,
    last_soundfont_search: Option<Instant>,
    /// The SoundFont being loaded was found by the search, not picked.
    auto_soundfont: Option<PathBuf>,
    /// Found SoundFonts that failed to load, not to be picked again.
    rejected_soundfonts: Vec<PathBuf>,
    /// For the app's toast (see [`TabPlayerPanel::take_notice`]).
    notice: Option<String>,
    #[cfg(target_os = "android")]
    path_input: String,
}

/// A-B loop over bars plus the speed trainer.
#[derive(Clone, Debug, PartialEq)]
struct PracticeLoop {
    on: bool,
    /// First and last bar, 0-based, inclusive.
    bars: (usize, usize),
    /// `bars` was set for this tab (kept when the loop is turned off and on).
    chosen: bool,
    trainer: bool,
    /// Speed the trainer starts at, then raises by `step` after each good
    /// pass until `target`.
    start_speed: f32,
    step: f32,
    target_speed: f32,
    /// Accuracy a pass needs (with practice mode on) to speed up.
    pass_accuracy: f32,
    /// `PlayerStatus::loop_passes` already handled.
    passes_seen: u32,
    good_passes: u32,
    /// Exact score interval sent to the audio transport (includes repeats).
    range: Option<(f64, f64)>,
}

impl Default for PracticeLoop {
    fn default() -> Self {
        Self {
            on: false,
            bars: (0, 0),
            chosen: false,
            trainer: false,
            start_speed: 0.6,
            step: 0.05,
            target_speed: 1.0,
            pass_accuracy: 0.9,
            passes_seen: 0,
            good_passes: 0,
            range: None,
        }
    }
}

/// Score-time range covering bars `first..=last`: the occurrence of `first`
/// nearest to `near_secs`, through the first occurrence of `last` after it.
fn loop_secs(timeline: &Timeline, (first, last): (usize, usize), near_secs: f64) -> Option<(f64, f64)> {
    let (first, last) = (first.min(last), first.max(last));
    let start = timeline.closest_occurrence(first, near_secs)?;
    let start_occ = &timeline.occurrences[start];
    let end = timeline.occurrences[start..].iter().find(|o| o.bar == last)?;
    Some((start_occ.start_secs, end.end_secs))
}

/// Bars sorted from least to most accurate (only bars with judged notes).
fn hardest_bars(results: &std::collections::BTreeMap<usize, (u32, u32)>, min_notes: u32) -> Vec<(usize, f32)> {
    let mut bars: Vec<(usize, f32)> = results
        .iter()
        .filter(|(_, (_, judged))| *judged >= min_notes)
        .map(|(&bar, &(hit, judged))| (bar, hit as f32 / judged as f32))
        .collect();
    bars.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    bars
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// User presets made for this song (or artist), read on a worker thread.
fn find_song_presets(title: String, artist: String) -> Result<Vec<(Preset, PathBuf)>, String> {
    let Some(dir) = preset::user_preset_dir() else { return Ok(Vec::new()) };
    Ok(preset::list_presets(&dir)
        .into_iter()
        .filter_map(|listing| {
            let loaded = preset::load_from_file(&listing.path).ok()?;
            preset_fits_song(&loaded, &title, &artist).then_some((loaded, listing.path))
        })
        .collect())
}

impl TabPlayerPanel {
    pub fn new(player: SongPlayer, settings: &AppSettings) -> Self {
        let mut panel = Self {
            player: player.clone(),
            tab: None,
            editor: None,
            is_edited_copy: false,
            loading_tab: None,
            loading_soundfont: None,
            loading_backing: None,
            soundfont_name: None,
            message: None,
            selected_track: 0,
            layout: None,
            staff_view: settings.ui.staff_view,
            follow_cursor: true,
            speed: 1.0,
            synth_gain: 1.0,
            backing_gain: 1.0,
            muted: Vec::new(),
            soloed: Vec::new(),
            hear_practiced: false,
            sent_tracks: (Vec::new(), Vec::new()),
            track_files: Vec::new(),
            use_track_audio: Vec::new(),
            track_audio_ready: Vec::new(),
            loading_track_audio: Vec::new(),
            separable: false,
            separating: None,
            transcription_sync: None,
            backing: None,
            use_backing: true,
            sync_offset: 0.0,
            tempo_ratio: 1.0,
            file_sync: None,
            show_mixer: true,
            practice_on: false,
            practice: None,
            practice_prefs: settings.practice.clone(),
            mic_input: Default::default(),
            driver_latency_secs: 0.0,
            song_presets: Vec::new(),
            tone_guess: None,
            loading_song_presets: None,
            transcriber: TranscribePanel::new(player.clone()),
            sidecar_sync: None,
            practice_loop: PracticeLoop::default(),
            count_in_bars: 0,
            show_heatmap: true,
            tuner_requested: false,
            was_playing: false,
            timing_history_checked: false,
            start: TabStartPage::default(),
            soundfont_search: None,
            last_soundfont_search: None,
            auto_soundfont: None,
            rejected_soundfonts: Vec::new(),
            notice: None,
            #[cfg(target_os = "android")]
            path_input: String::new(),
        };
        match settings.soundfont_path.clone().filter(|p| p.is_file()) {
            Some(path) => panel.load_soundfont(path, false),
            None => panel.start_soundfont_search(),
        }
        if let Some(path) = settings.last_tab.clone().filter(|p| p.is_file()) {
            panel.load_tab(path);
        }
        panel
    }

    fn set_message(&mut self, text: impl Into<String>, is_error: bool) {
        self.message = Some((text.into(), is_error, Instant::now()));
    }

    /// Opens a tab file (e.g. one picked on the Spotify page).
    pub fn open_tab(&mut self, path: PathBuf) {
        self.load_tab(path);
    }

    /// Tuning of the open tab's selected track (string 1 = highest first),
    /// for the tuner's "tune to the tab" target.
    pub fn selected_tuning(&self) -> Option<Vec<u8>> {
        let track = self.tab.as_ref()?.score.tracks.get(self.selected_track)?;
        (!track.percussion && !track.tuning.is_empty()).then(|| track.tuning.clone())
    }

    /// Replaces the practice knobs (e.g. after a latency measurement).
    pub fn set_practice_prefs(&mut self, prefs: &PracticePrefs) {
        let drums_changed = self.practice_prefs.input.drum_hits != prefs.input.drum_hits;
        self.practice_prefs = prefs.clone();
        // A change on Settings must update the synth mute even while the Tabs
        // page (which normally syncs the track mixer) is not being drawn.
        if drums_changed && self.practice_on {
            self.ensure_practice();
            self.sync_tracks();
        }
    }

    /// A message for the app's toast, once (e.g. which SoundFont was found).
    pub fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    /// `true` once after the user pressed "tune to this tab".
    pub fn take_tuner_request(&mut self) -> bool {
        std::mem::take(&mut self.tuner_requested)
    }

    /// Applies the loop range to the player (or clears it).
    fn apply_loop(&mut self) {
        let Some(tab) = &self.tab else { return };
        let range = if self.practice_loop.on {
            loop_secs(&tab.timeline, self.practice_loop.bars, self.player.status().score_secs())
        } else {
            None
        };
        if range != self.practice_loop.range && let (Some(_), Some((_, _, session))) = (range, &mut self.practice) {
            let (first, last) = self.practice_loop.bars;
            session.clear_marks_in(first..=last);
        }
        self.practice_loop.range = range;
        self.player.set_loop(range);
    }

    /// Loops `first..=last` (0-based bars).
    fn loop_bars(&mut self, first: usize, last: usize) {
        self.practice_loop.on = true;
        self.practice_loop.bars = (first.min(last), first.max(last));
        self.practice_loop.passes_seen = self.player.status().loop_passes();
        self.practice_loop.good_passes = 0;
        self.practice_loop.chosen = true;
        self.apply_loop();
    }

    /// Seconds between count-in clicks: one beat of the bar at the cursor,
    /// as heard (synth speed or the recording's tempo).
    fn count_in_beat_secs(&self) -> f64 {
        let Some(tab) = &self.tab else { return 0.5 };
        let status = self.player.status();
        let Some(occ) = tab.timeline.occurrence_at(status.score_secs()).map(|i| &tab.timeline.occurrences[i]) else {
            return 0.5;
        };
        let numerator = tab.score.bars.get(occ.bar).map(|b| b.numerator.max(1) as f64).unwrap_or(4.0);
        let beat = (occ.end_secs - occ.start_secs) / numerator;
        if self.recording_clock() {
            let sync = self.active_sync();
            (sync.score_to_audio(occ.start_secs + beat) - sync.score_to_audio(occ.start_secs)).abs()
        } else {
            beat / self.speed.max(0.05) as f64
        }
    }

    fn count_in_beats(&self) -> u32 {
        let Some(tab) = &self.tab else { return 0 };
        let bar = tab.timeline.occurrence_at(self.player.status().score_secs()).map(|i| tab.timeline.occurrences[i].bar);
        let numerator = bar.and_then(|b| tab.score.bars.get(b)).map(|b| b.numerator.max(1)).unwrap_or(4);
        numerator * self.count_in_bars
    }

    /// Handles finished loop passes: the speed trainer and per-pass marks.
    fn on_loop_passes(&mut self) {
        let passes = self.player.status().loop_passes();
        let scored = self.practice_on && self.practice.as_ref().is_some_and(|(_, _, s)| s.beat_count() > 0);
        if scored {
            // A slow frame can span more than one wrap. Each pass carries
            // its own count, independent of the latest marks on the tab.
            while let Some((pass, accuracy)) = self.practice.as_mut().and_then(|(_, _, s)| s.take_finished_pass()) {
                self.practice_loop.passes_seen = pass;
                if accuracy.is_some() { self.apply_pass_score(accuracy); }
            }
        } else if passes != self.practice_loop.passes_seen {
            self.practice_loop.passes_seen = passes;
            self.apply_pass_score(None);
        }
    }

    fn apply_pass_score(&mut self, accuracy: Option<f32>) {
        let backing_on = self.recording_clock();
        let good = accuracy.is_none_or(|a| a >= self.practice_loop.pass_accuracy);
        if good {
            self.practice_loop.good_passes += 1;
        }
        if self.practice_loop.trainer && !backing_on && good && self.speed < self.practice_loop.target_speed {
            self.speed = (self.speed + self.practice_loop.step).min(self.practice_loop.target_speed);
            self.player.set_speed(self.speed as f64);
            self.set_message(trf!("Speed trainer: {:.0}%", "Treino de velocidade: {:.0}%", self.speed * 100.0), false);
        } else if let Some(a) = accuracy
            && !good
        {
            self.set_message(trf!("Pass at {:.0}%: repeat at this speed.", "Passada com {:.0}%: repita nesta velocidade.", a * 100.0), false);
        }
    }

    /// Drains exactly this session's run, including single-note runs. Use its
    /// track and path, not a newly selected track with the same name.
    /// Practice `(targets judged, targets hit)` so far. In a drum run one attack
    /// can cover several chart notes: count hit groups, as the card shows.
    #[cfg(test)]
    fn practice_counts(&self) -> (u32, u32) {
        self.practice.as_ref().map_or((0, 0), |(_, _, session)| {
            let stats = session.stats();
            if session.is_drums() { (stats.beats_judged, stats.beats_hit) } else { (stats.notes_judged, stats.notes_hit) }
        })
    }

    pub(crate) fn record_run(&mut self, settings: &mut AppSettings) {
        let Some((path, index, session)) = &mut self.practice else { return };
        let Some(track) = self.tab.as_ref().filter(|tab| tab.path == *path).and_then(|tab| tab.score.tracks.get(*index)) else { return };
        if let Err(e) = timing::store_run(settings, path, *index, &track.name, session.take_run_timing()) {
            let message = trf!("Practice history is in memory only: couldn't save settings ({e}).",
                               "O histórico da prática está só na memória: não foi possível salvar as configurações ({e}).");
            self.notice = Some(message.clone()); // Also survives closing/replacing the tab.
            self.set_message(message, true);
        }
    }

    fn select_track(&mut self, index: usize, settings: &mut AppSettings) {
        if index != self.selected_track {
            self.record_run(settings);
            self.selected_track = index;
            self.ensure_practice();
        }
    }

    /// Opens the transcription form, prefilled (e.g. from a Spotify track).
    pub fn start_transcription_for(
        &mut self,
        title: String,
        artist: String,
        spotify_track_id: Option<String>,
        duration_secs: Option<f64>,
    ) {
        self.transcriber.show_form(Some(title), Some(artist), spotify_track_id, duration_secs);
    }
    /// Transcribes a list of songs one after another (Spotify's "Transcribe all").
    pub fn start_batch_transcription(
        &mut self,
        items: Vec<crate::frontend::ui::transcribe_batch::BatchItem>,
        settings: &AppSettings,
    ) -> Result<(), String> {
        self.transcriber.start_batch(items, settings)
    }
    /// Work that must go on whatever page is open: a tab can finish playing
    /// off-page, and its take must be saved before the next playback.
    pub fn poll_batch_transcription(&mut self, settings: &mut AppSettings) {
        if !self.timing_history_checked {
            self.timing_history_checked = true;
            if timing::trim_history(settings, None) {
                save_settings(settings);
            }
        }
        let playing = self.player.status().playing();
        if self.was_playing && !playing {
            self.record_run(settings);
        }
        self.was_playing = playing;
        self.transcriber.poll_batch(settings);
    }

    fn on_transcribed(&mut self, output: crate::transcribe::Output, settings: &mut AppSettings) {
        if let Some(id) = &output.metadata.spotify_track_id {
            settings.spotify_tab_links.insert(id.clone(), output.tab_path.clone());
            save_settings(settings);
        }
        let tracks: Vec<String> = output
            .metadata
            .tracks
            .iter()
            .map(|t| trf!("{} ({} notes, tuning {})", "{} ({} notas, afinação {})", t.name, t.notes, crate::frontend::lib::tunings::display_name(&t.tuning_name)))
            .collect();
        self.set_message(
            trf!(
                "Tab created{}: {} · {:.0} bpm · {}",
                "Tab gerada{}: {} · {:.0} bpm · {}",
                if output.replaced { tr(" again", " de novo") } else { "" },
                tracks.join(", "),
                output.metadata.tempo_bpm,
                output.tab_path.display()
            ),
            false,
        );
        self.load_tab(output.tab_path);
    }

    fn sidecar_sync_for(&self, path: &Path) -> Option<&SyncMap> {
        self.sidecar_sync.as_ref().filter(|(p, _)| p == path).map(|(_, s)| s)
    }

    fn load_tab(&mut self, path: PathBuf) {
        // Also covers requests from Spotify or a file drop. Never replace a
        // draft (or let a stale save result replace a different open tab).
        if let Some(editor) = &mut self.editor {
            editor.refuse_open();
            return;
        }
        self.loading_tab = Some(spawn(move || LoadedTab::read(path)));
    }

    pub(crate) fn editing(&self) -> bool { self.editor.is_some() }

    pub(crate) fn guard_editor_close(&mut self) -> bool {
        self.editor.as_mut().is_some_and(|e| e.guard_close(true))
    }

    fn enter_editor(&mut self, settings: &mut AppSettings) {
        let Some(tab) = &self.tab else { return };
        let status = self.player.status();
        let near = tab.timeline.occurrence_at(status.score_secs()).map_or(0, |i| tab.timeline.occurrences[i].bar);
        match TabEditor::prepare(&tab.path, tab.score.clone(), self.selected_track, near) {
            Ok(editor) => {
                self.player.pause();
                if self.practice_on { self.set_practice(false, settings); }
                self.was_playing = false;
                self.editor = Some(editor);
            }
            Err(e) => self.set_message(e, true),
        }
    }

    fn editor_page(&mut self, ui: &mut Ui, settings: &mut AppSettings) {
        let Some(editor) = &mut self.editor else { return };
        if ui.input(|i| !i.raw.dropped_files.is_empty()) { editor.refuse_open(); }
        let repo = crate::frontend::ui::transcribe::repository_dir(settings);
        match editor.ui(ui, repo.as_deref()) {
            EditOutcome::Stay => (),
            EditOutcome::Unsupported(e) => {
                self.editor = None;
                self.set_message(e, true);
            }
            EditOutcome::Close { quit } => {
                self.editor = None;
                if quit { ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close); }
            }
            EditOutcome::Saved(copy) => {
                let cell = editor.cell;
                self.editor = None;
                if let Some(sync) = self.tab.as_ref().and_then(|t| settings.tab_sync.get(&tab_key(&t.path))).cloned() {
                    settings.tab_sync.insert(tab_key(&copy.path), sync);
                }
                let bar_start = copy.timeline.nth_occurrence_start(cell.bar, 0).unwrap_or(0.0);
                let file = copy.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.on_tab_loaded(copy, settings);
                self.selected_track = cell.track;
                self.player.seek(bar_start);
                let message = trf!("Opened edited copy: {file}", "Cópia editada aberta: {file}");
                self.set_message(message.clone(), false);
                self.notice = Some(message);
            }
        }
    }

    /// Loads a SoundFont; `auto` when the search found it (the user didn't pick it).
    fn load_soundfont(&mut self, path: PathBuf, auto: bool) {
        self.auto_soundfont = auto.then(|| path.clone());
        self.loading_soundfont = Some(spawn(move || {
            let mut file = std::fs::File::open(&path)
                .map_err(|e| trf!("Couldn't open the SoundFont: {e}", "Não foi possível abrir o SoundFont: {e}"))?;
            let sf = SoundFont::new(&mut file).map_err(|e| trf!("Invalid SoundFont: {e:?}", "SoundFont inválido: {e:?}"))?;
            Ok((path, Arc::new(sf)))
        }));
    }

    fn start_soundfont_search(&mut self) {
        self.last_soundfont_search = Some(Instant::now());
        let skip = self.rejected_soundfonts.clone();
        self.soundfont_search = Some(spawn(move || Ok(soundfont::find_soundfont(&skip))));
    }

    /// While a tab is open without a SoundFont, looks again every few
    /// seconds (one may have just been downloaded). Stops once one loads.
    fn keep_looking_for_soundfont(&mut self, ctx: &egui::Context) {
        if self.tab.is_none() || self.soundfont_name.is_some() || self.loading_soundfont.is_some() {
            return;
        }
        if self.soundfont_search.is_none() && self.last_soundfont_search.is_none_or(|t| t.elapsed() >= SOUNDFONT_RECHECK) {
            self.start_soundfont_search();
        }
        ctx.request_repaint_after(if self.soundfont_search.is_some() { Duration::from_millis(200) } else { SOUNDFONT_RECHECK });
    }

    /// Retire tab-scoped work before closing or installing another tab (even the same path).
    fn finish_tab(&mut self, settings: &mut AppSettings) {
        // Playback may already have ended off-page; record_run only logs what is still pending.
        self.record_run(settings);
        self.was_playing = false;
        self.tab = None;
        self.loading_tab = None;
        self.loading_backing = None;
        self.loading_track_audio.clear();
        self.loading_song_presets = None;
        if let Some(job) = self.separating.take() {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.backing = None;
        self.file_sync = None;
        self.sidecar_sync = None;
        self.transcription_sync = None;
        self.separable = false;
        self.track_files.clear();
        self.use_track_audio.clear();
        self.track_audio_ready.clear();
        self.muted.clear();
        self.soloed.clear();
        self.sent_tracks = Default::default();
        self.practice = None;
        self.practice_loop = PracticeLoop::default();
        self.layout = None;
        self.song_presets.clear();
        self.tone_guess = None;
    }

    fn close_tab(&mut self, settings: &mut AppSettings) {
        self.player.clear_song();
        self.finish_tab(settings);
        self.message = None;
        settings.last_tab = None;
        save_settings(settings);
    }

    fn start_loading_backing(&mut self, source: BackingSource, result: Receiver<AudioResult>) {
        self.loading_backing = Some((source, result));
        self.sync_tracks();
    }

    fn load_backing_file(&mut self, path: PathBuf) {
        let source = BackingSource::File(path.clone());
        self.start_loading_backing(source, spawn(move || audio_file::decode_file(&path).map(Arc::new)));
    }

    fn manual_sync(&self) -> SyncMap {
        SyncMap::Linear { offset_secs: self.sync_offset, tempo_ratio: self.tempo_ratio }
    }

    fn active_sync(&self) -> SyncMap {
        match (&self.backing, &self.file_sync) {
            (Some(Backing { source: BackingSource::Embedded, .. }), Some(sync)) => sync.clone(),
            (Some(Backing { source: BackingSource::File(path), .. }), _) => {
                self.sidecar_sync_for(path).cloned().unwrap_or_else(|| self.manual_sync())
            }
            // No recording loaded: the isolated tracks of a transcription
            // still follow its bars.
            (None, _) => self.transcription_sync.clone().unwrap_or_else(|| self.manual_sync()),
            _ => self.manual_sync(),
        }
    }

    /// The track practice mode is checking, when it has notes to check.
    fn practiced_track(&self) -> Option<usize> {
        match &self.practice {
            Some((_, track, session)) if self.practice_on && *track == self.selected_track && session.beat_count() > 0 => {
                Some(*track)
            }
            _ => None,
        }
    }

    /// Which tracks the synth plays: solo wins over mute, and practice mode
    /// silences the practiced track unless `hear_practiced`.
    fn track_enabled(&self) -> Vec<bool> {
        let any_solo = self.soloed.iter().any(|s| *s);
        let practiced = self.practiced_track().filter(|_| !self.hear_practiced);
        self.muted
            .iter()
            .zip(&self.soloed)
            .enumerate()
            .map(|(i, (&m, &s))| Some(i) != practiced && if any_solo { s } else { !m })
            .collect()
    }

    /// Track `i`'s selected isolated recording is available and fits the backing.
    fn wants_track_audio(&self, i: usize) -> bool {
        self.use_track_audio.get(i).copied().unwrap_or(false)
            && self.track_files.get(i).is_some_and(Option::is_some)
            && self.track_audio_fits_backing()
    }

    /// Tells the player about track changes (mixer, solo, practice, synth
    /// or recording).
    fn sync_tracks(&mut self) {
        let enabled = self.track_enabled();
        let synth: Vec<bool> = enabled.iter().enumerate().map(|(i, &on)| on && !self.wants_track_audio(i)).collect();
        let audio: Vec<bool> = enabled
            .iter()
            .enumerate()
            .map(|(i, &on)| on && self.wants_track_audio(i) && self.track_audio_ready.get(i).copied().unwrap_or(false))
            .collect();
        if synth != self.sent_tracks.0 {
            self.player.set_track_enabled(synth.clone());
            self.sent_tracks.0 = synth;
        }
        if audio != self.sent_tracks.1 {
            // The isolated tracks follow the transcription's bar sync.
            self.player.set_sync(self.active_sync());
            self.player.set_track_audio_on(audio.clone());
            self.sent_tracks.1 = audio;
        }
    }

    /// Some of the recording plays (whole or isolated tracks): the clock is
    /// the recording's, so the synth speed doesn't apply.
    fn recording_clock(&self) -> bool {
        (self.use_backing && self.backing.is_some()) || self.sent_tracks.1.iter().any(|on| *on)
    }

    /// Which tracks of `meta` have their isolated recording saved.
    fn set_track_files(&mut self, tab_path: &Path, timeline: &Timeline, meta: Option<&repository::TabMetadata>, count: usize) {
        self.track_files = (0..count)
            .map(|i| meta.and_then(|m| m.tracks.get(i)).and_then(|t| repository::track_audio_path(tab_path, t)))
            .collect();
        self.transcription_sync = meta.and_then(|m| m.sync_map(timeline));
    }

    /// Decodes track `i`'s isolated recording (once) for the player.
    fn load_track_audio(&mut self, i: usize) {
        let loading = self.loading_track_audio.iter().any(|(t, _)| *t == i);
        if self.track_audio_ready.get(i).copied().unwrap_or(true) || loading {
            return;
        }
        let Some(Some(path)) = self.track_files.get(i).cloned() else { return };
        self.loading_track_audio.push((i, spawn(move || audio_file::decode_file(&path).map(Arc::new))));
    }

    /// Neither the playing nor the incoming backing may belong to a different recording.
    fn track_audio_fits_backing(&self) -> bool {
        let fits = |source: &BackingSource| matches!(source, BackingSource::File(path) if self.sidecar_sync_for(path).is_some());
        self.backing.as_ref().is_none_or(|b| fits(&b.source))
            && self.loading_backing.as_ref().is_none_or(|(source, _)| fits(source))
    }

    fn start_separating(&mut self) {
        let Some(tab) = &self.tab else { return };
        let path = tab.path.clone();
        let progress = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (p, c, job_path) = (progress.clone(), cancel.clone(), path.clone());
        let result = spawn(move || {
            crate::transcribe::separate_tab_tracks(
                &job_path,
                &mut |f| p.store((f.clamp(0.0, 1.0) * 1000.0) as u32, std::sync::atomic::Ordering::Relaxed),
                &c,
            )
        });
        self.separating = Some(SeparateJob { tab: path, result, progress, cancel });
    }

    fn poll_track_jobs(&mut self) {
        let mut finished = Vec::new();
        self.loading_track_audio.retain(|(i, rx)| {
            if let Some(result) = received(rx) {
                finished.push((*i, result));
                false
            } else {
                true
            }
        });
        for (i, result) in finished {
            match result {
                Ok(audio) => {
                    self.player.set_track_audio(i, Some(audio));
                    if let Some(ready) = self.track_audio_ready.get_mut(i) {
                        *ready = true;
                    }
                }
                Err(e) => {
                    if let Some(on) = self.use_track_audio.get_mut(i) {
                        *on = false;
                    }
                    self.set_message(e, true);
                }
            }
        }
        let Some(job) = &self.separating else { return };
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(crossbeam::channel::TryRecvError::Empty) => return,
            Err(_) => Err(tr("the separation stopped", "a separação parou").into()),
        };
        let tab = job.tab.clone();
        self.separating = None;
        match result {
            Ok(meta) if self.tab.as_ref().is_some_and(|t| t.path == tab) => {
                let count = self.use_track_audio.len();
                let timeline = self.tab.as_ref().map(|t| t.timeline.clone()).unwrap_or_default();
                self.set_track_files(&tab, &timeline, Some(&meta), count);
                self.track_audio_ready.iter_mut().for_each(|r| *r = false);
                let found = self.track_files.iter().filter(|f| f.is_some()).count();
                if found == 0 {
                    self.set_message(tr("The separation found no track to isolate.", "A separação não isolou nenhuma faixa."), true);
                } else {
                    self.set_message(
                        tr(
                            "Tracks isolated: choose \"original\" on a track to hear it from the recording.",
                            "Faixas isoladas: escolha \"original\" numa faixa para ouvi-la da gravação.",
                        ),
                        false,
                    );
                }
            }
            Ok(_) => {}
            Err(e) if e == "cancelado" => {}
            Err(e) => self.set_message(e, true),
        }
    }

    /// Saves the manual sync/audio choice for the current tab.
    fn persist_tab_sync(&self, settings: &mut AppSettings) {
        let Some(tab) = &self.tab else { return };
        let audio_path = match &self.backing {
            Some(Backing { source: BackingSource::File(p), .. }) => Some(p.clone()),
            _ => None,
        };
        settings.tab_sync.insert(
            tab_key(&tab.path),
            TabSyncSettings {
                audio_path,
                no_audio: self.backing.is_none() && self.loading_backing.is_none(),
                offset_secs: self.sync_offset,
                tempo_ratio: self.tempo_ratio,
            },
        );
        save_settings(settings);
    }

    fn on_tab_loaded(&mut self, tab: LoadedTab, settings: &mut AppSettings) {
        self.finish_tab(settings);
        #[cfg(target_os = "android")]
        self.path_input.clear(); // The GP path is not a SoundFont or recording.
        let score = &tab.score;
        self.player.set_song(tab.timeline.clone(), tab.timeline.channel_setup(score), score.tracks.len());
        self.use_backing = true;
        self.selected_track = score.tracks.iter().position(|t| !t.percussion).unwrap_or(0);
        self.muted = vec![false; score.tracks.len()];
        self.soloed = vec![false; score.tracks.len()];
        self.hear_practiced = false;
        self.sent_tracks = (vec![true; score.tracks.len()], vec![false; score.tracks.len()]);
        self.use_track_audio = vec![false; score.tracks.len()];
        self.track_audio_ready = vec![false; score.tracks.len()];
        let (title, artist) = (score.title.clone(), score.artist.clone());
        self.loading_song_presets = Some(spawn(move || find_song_presets(title, artist)));
        self.file_sync = SyncMap::from_file_points(&score.sync_points, &tab.timeline);

        let saved = settings.tab_sync.get(&tab_key(&tab.path)).cloned().unwrap_or_default();
        self.sync_offset = saved.offset_secs;
        self.tempo_ratio = saved.tempo_ratio;
        // A transcribed tab knows its recording and where every bar starts.
        let meta = repository::load_metadata(&tab.path);
        self.is_edited_copy = meta.as_ref().is_some_and(|m| m.origin == repository::EDITED_ORIGIN);
        self.sidecar_sync = meta.as_ref().and_then(|meta| {
            let audio = meta.source.path.clone().filter(|p| p.is_file())?;
            Some((audio, meta.sync_map(&tab.timeline)?))
        });
        self.separable = self.sidecar_sync.is_some();
        self.set_track_files(&tab.path, &tab.timeline, meta.as_ref(), score.tracks.len());
        // The user's own choice first, then the file's audio, then the
        // transcription's recording.
        if saved.no_audio {
            // Removed by the user.
        } else if let Some(path) = saved.audio_path.filter(|p| p.is_file()) {
            self.load_backing_file(path);
        } else if let Some(bytes) = score.backing_audio.clone() {
            self.start_loading_backing(BackingSource::Embedded, spawn(move || audio_file::decode_bytes(bytes).map(Arc::new)));
        } else if let Some((path, _)) = self.sidecar_sync.clone() {
            self.load_backing_file(path);
        }

        let title = if score.title.trim().is_empty() {
            tab.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        } else if score.artist.is_empty() {
            score.title.clone()
        } else {
            format!("{} - {}", score.artist, score.title)
        };
        self.set_message(trf!("Opened: {title}", "Aberto: {title}"), false);
        settings.last_tab = Some(tab.path.clone());
        push_recent(&mut settings.recent_tabs, &tab.path);
        save_settings(settings);
        self.tab = Some(tab);
    }

    fn poll_background(&mut self, settings: &mut AppSettings) {
        match poll(&mut self.loading_tab) {
            Some(Ok(tab)) => self.on_tab_loaded(tab, settings),
            Some(Err(e)) => self.set_message(e, true),
            None => {}
        }
        self.poll_track_jobs();
        if let Some(Ok(Some(path))) = poll(&mut self.soundfont_search)
            && self.soundfont_name.is_none()
            && self.loading_soundfont.is_none()
        {
            self.load_soundfont(path, true);
        }
        match poll(&mut self.loading_soundfont) {
            Some(Ok((path, sf))) => {
                self.player.set_soundfont(sf);
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if self.auto_soundfont.take().is_some() {
                    let text = trf!("SoundFont found: {name}", "SoundFont encontrado: {name}");
                    self.set_message(text.clone(), false);
                    self.notice = Some(text);
                }
                self.soundfont_name = Some(name);
                if settings.soundfont_path.as_ref() != Some(&path) {
                    settings.soundfont_path = Some(path);
                    save_settings(settings);
                }
            }
            Some(Err(e)) => match self.auto_soundfont.take() {
                Some(path) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.set_message(trf!("Skipped the SoundFont {name}: {e}", "SoundFont {name} ignorado: {e}"), true);
                    self.rejected_soundfonts.push(path);
                }
                None => self.set_message(e, true),
            },
            None => {}
        }
        if let Some(Ok(found)) = poll(&mut self.loading_song_presets) {
            self.song_presets = found;
        }
        let Some((source, rx)) = &self.loading_backing else { return };
        let Some(result) = received(rx) else { return };
        let source = source.clone();
        self.loading_backing = None;
        match result {
            Ok(audio) => {
                self.backing = Some(Backing { source, duration_secs: audio.duration_secs() });
                let sync = self.active_sync();
                self.player.set_backing(Some(audio), sync);
                self.player.set_use_backing(self.use_backing);
                self.persist_tab_sync(settings);
            }
            Err(e) => self.set_message(e, true),
        }
        self.sync_tracks();
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        for path in dropped {
            if has_extension(&path, SUPPORTED_EXTENSIONS) {
                self.load_tab(path);
            } else if has_extension(&path, AUDIO_EXTENSIONS) {
                if self.tab.is_some() {
                    self.load_backing_file(path);
                }
            } else if has_extension(&path, &["sf2"]) {
                self.load_soundfont(path, false);
            }
        }
    }

    /// The stream round trip, user correction and tolerance are all wall
    /// seconds. Speed stretches the score, not the player's latency.
    fn practice_settings(&self, audio_latency_secs: f64) -> PracticeSettings {
        let prefs = &self.practice_prefs;
        PracticeSettings {
            latency_secs: audio_latency_secs + prefs.extra_latency_ms as f64 / 1000.0,
            tolerance_secs: prefs.tolerance_ms as f64 / 1000.0,
            strictness: prefs.strictness as f64,
        }
    }

    /// Makes sure the practice session matches the open tab and track.
    fn ensure_practice(&mut self) {
        if !self.practice_on {
            self.practice = None;
            return;
        }
        let Some(tab) = &self.tab else { return };
        let Some(track) = tab.score.tracks.get(self.selected_track) else { return };
        let rate = match self.player.status().output_rate() {
            0 => GLOBAL_CONFIG.sample_rate as f64,
            rate => rate as f64,
        };
        let drum_mode = track.percussion && self.practice_prefs.input.drum_hits;
        let bass_mode = self.practice_prefs.input.bass_register && bass::is_bass_track(track);
        if let Some((path, index, session)) = &mut self.practice
            && *path == tab.path && *index == self.selected_track && session.is_drums() == drum_mode
            && session.sample_rate() == rate && session.techniques.enabled() == self.practice_prefs.check_techniques
        {
            session.bass = bass_mode;
            return;
        }
        let settings = self.practice_settings(0.0);
        let mut session = if drum_mode {
            PracticeSession::new_drums(drums::expected_hits(track, &tab.timeline), rate, settings)
        } else {
            PracticeSession::for_track(track, &tab.timeline, rate, settings, self.practice_prefs.check_techniques)
        };
        session.bass = bass_mode;
        self.practice = Some((tab.path.clone(), self.selected_track, session));
    }

    pub(crate) fn checking_techniques(&self) -> bool {
        self.practice_on && self.practice_prefs.check_techniques
    }

    /// Single analysis stream (e.g. for callers supplying their own DI).
    pub fn feed_input(&mut self, samples: &[f32], audio_latency_secs: f32) {
        self.feed_practice_input(samples, samples, false, audio_latency_secs);
    }

    /// `analysis` follows the analyzer preference; `guitar` is always dry for
    /// technique grading. A real capture gap re-anchors without grading it.
    pub(crate) fn feed_practice_input(&mut self, analysis: &[f32], guitar: &[f32], gap: bool, audio_latency_secs: f32) {
        self.driver_latency_secs = audio_latency_secs;
        let rate = match self.player.status().output_rate() {
            0 => GLOBAL_CONFIG.sample_rate as u32,
            rate => rate,
        };
        self.transcriber.feed_input(analysis, rate);
        if !self.practice_on {
            self.mic_input.disarm(&self.player);
            // Loop passes count on every page, not just while Tabs is shown.
            self.on_loop_passes();
            return;
        }
        self.ensure_practice();
        let settings = self.practice_settings(audio_latency_secs as f64);
        let status = self.player.status();
        let (score_secs, passes) = status.practice_position();
        let playing = status.playing() && !status.counting_in();
        let speed = if self.recording_clock() { 1.0 } else { f64::from(self.speed) };
        let looping = self.practice_loop.range.map(|(start, end)| LoopClock { start, end, passes });
        if let Some((_, _, session)) = &mut self.practice {
            session.settings = settings;
            session.set_transport(speed, looping);
            session.set_drum_speed(speed);
            // `guitar` is the dry stream for technique grading; a capture gap re-anchors without
            // grading. With speakers + mic, the bleed canceller cleans it before scoring.
            let cancel = self.practice_prefs.input.reduce_bleed && session.beat_count() > 0;
            self.mic_input.feed(session, &self.player, guitar, cancel, speed, score_secs, playing && !gap);
        } else {
            self.mic_input.disarm(&self.player);
        }
        // After feeding, so a pass is scored once its last notes are judged.
        self.on_loop_passes();
    }

    fn set_practice(&mut self, on: bool, settings: &mut AppSettings) {
        if !on {
            self.record_run(settings);
        }
        self.practice_on = on;
        if !on {
            self.mic_input.disarm(&self.player);
            self.practice = None;
            self.sync_tracks();
            return;
        }
        self.hear_practiced = false;
        self.ensure_practice();
        if self.practiced_track().is_some() {
            self.set_message(
                tr(
                    "Practice mode: the track you practice is silent in the synth (tick it in 🔉 Tracks to hear it).",
                    "Modo prática: a faixa praticada fica muda no sintetizador (marque-a em 🔉 Faixas para ouvi-la).",
                ),
                false,
            );
        }
        self.sync_tracks();
    }

    fn toggle_play(&mut self, settings: &mut AppSettings) {
        let playing = self.player.status().playing();
        if playing {
            self.player.pause();
        }
        // Also drain on restart: playback may have ended since this frame's poll.
        self.record_run(settings);
        if !playing {
            if self.count_in_bars > 0 {
                self.player.play_with_count_in(self.count_in_beats(), self.count_in_beat_secs());
            } else {
                self.player.play();
            }
        }
        self.was_playing = self.player.status().playing();
    }

    /// Draws the page. Returns a pedal chain to load when the user applies
    /// a tone suggestion. A file rig is applied directly, not looked up as a preset.
    pub fn ui(&mut self, ui: &mut Ui, settings: &mut AppSettings) -> Option<TabToneChoice> {
        self.poll_background(settings);
        if self.editing() {
            self.editor_page(ui, settings);
            return None;
        }
        self.handle_dropped_files(ui.ctx());
        self.keep_looking_for_soundfont(ui.ctx());

        // A plain Space press; held-down repeats would toggle on and off.
        let space = ui.input(|i| {
            i.events.iter().any(|e| {
                matches!(e, egui::Event::Key { key: Key::Space, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none())
            })
        });
        if self.tab.is_some() && !ui.ctx().wants_keyboard_input() && space {
            self.toggle_play(settings);
        }

        self.transcriber.set_query_on_page(self.tab.is_none());
        if self.tab.is_none() {
            self.start.poll(ui.ctx(), settings);
            let mut open = None;
            egui::ScrollArea::vertical().id_salt("tab_start_scroll").auto_shrink([false, false]).show(ui, |ui| {
                ui.horizontal(|ui| {
                    style::section_title(ui, "Tabs");
                    if self.loading_tab.is_some() {
                        ui.spinner();
                    }
                });
                self.transcriber.search_bar(ui);
                self.start_actions(ui);
                drop_zone(ui);
                self.info_row(ui);
                let query = self.transcriber.query().to_string();
                open = self.start.matches_ui(ui, &query, self.transcriber.can_search_youtube());
                ui.add_space(style::space::S);
                self.transcriber_ui(ui, settings);
                if query.trim().is_empty() {
                    ui.add_space(style::space::S);
                    open = open.take().or(self.start.lists_ui(ui, settings));
                }
            });
            if let Some(path) = open {
                self.load_tab(path);
            }
            return None;
        }
        // The controls scroll on their own so the tab keeps most of the
        // height, also on a phone with every panel open.
        let max_controls = (ui.available_height() * 0.6).max(160.0);
        let mut tone = None;
        egui::ScrollArea::vertical()
            .id_salt("tab_controls_scroll")
            .max_height(max_controls)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                self.file_row(ui, settings);
                // On compact layouts several rows of tone/tuning suggestions
                // used to push the transport below the fold. Keep errors first.
                let transport_first = ui.available_width() < style::NARROW_WIDTH
                    && !self.message.as_ref().is_some_and(|(_, error, _)| *error);
                if transport_first { self.transport_row(ui, settings); }
                tone = self.info_row(ui);
                self.transcriber_ui(ui, settings);
                ui.add_space(style::space::XS);
                if !transport_first { self.transport_row(ui, settings); }
                if settings.ui.staff_view != self.staff_view {
                    settings.ui.staff_view = self.staff_view;
                    save_settings(settings);
                }
                #[cfg(target_os = "android")]
                if self.show_mixer || self.soundfont_name.is_none() {
                    ui.label(tr("SoundFont (.sf2) or recording path:", "Caminho do SoundFont (.sf2) ou da gravação:"));
                    ui.text_edit_singleline(&mut self.path_input);
                }
                if self.soundfont_name.is_none() && self.loading_soundfont.is_none() {
                    ui.add_space(style::space::S);
                    match soundfont::missing_soundfont_card(ui, self.soundfont_search.is_some()) {
                        CardAction::Pick(path) => self.load_soundfont(path, false),
                        #[cfg(target_os = "android")]
                        CardAction::UsePathField => {
                            let path = self.path_input.trim();
                            if path.is_empty() {
                                self.set_message(tr("Enter the SoundFont path first.", "Digite o caminho do SoundFont primeiro."), true);
                            } else {
                                self.load_soundfont(PathBuf::from(path), false);
                            }
                        }
                        _ => {}
                    }
                }
                // What you hear first: it's the card people look for.
                if self.show_mixer {
                    panel_card(ui, |ui| {
                        self.mixer(ui, settings);
                        ui.separator();
                        self.backing_section(ui, settings);
                    });
                }
                if self.practice_loop.on {
                    panel_card(ui, |ui| self.loop_row(ui));
                }
                if self.practice_on {
                    panel_card(ui, |ui| self.practice_row(ui, settings));
                }
            });
        ui.add_space(style::space::XS);
        ui.separator();
        self.tab_area(ui);
        // Track or practice changes made anywhere on the page this frame.
        self.sync_tracks();
        tone
    }

    /// The transcription form or progress, and what it finished.
    fn transcriber_ui(&mut self, ui: &mut Ui, settings: &mut AppSettings) {
        if let Some(output) = self.transcriber.ui(ui, settings) {
            self.on_transcribed(output, settings);
        }
        if let Some(path) = self.transcriber.take_open_request() {
            self.load_tab(path);
        }
    }

    /// One wrapped row of small items under the header: the last message,
    /// tone suggestions and the track's tuning. Returns a tone to apply.
    fn info_row(&mut self, ui: &mut Ui) -> Option<TabToneChoice> {
        if self.message.is_none() && self.tab.is_none() {
            return None;
        }
        let palette = Palette::of(ui.ctx());
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            let mut items = 0;
            if let Some((_, false, at)) = &self.message {
                let left = MESSAGE_SECS.saturating_sub(at.elapsed());
                if left.is_zero() {
                    self.message = None;
                } else {
                    ui.ctx().request_repaint_after(left);
                }
            }
            if let Some((text, is_error, _)) = &self.message {
                let color = if *is_error { palette.danger } else { palette.text_dim };
                ui.label(RichText::new(text).small().color(color));
                items += 1;
            }
            if self.tab.is_some() {
                chosen = self.tone_chips(ui, &mut items);
                self.tuning_chips(ui, &mut items);
            }
        });
        if chosen.is_some() {
            self.set_message(tr("Tone applied to the pedal chain.", "Timbre aplicado à cadeia de pedais."), false);
        }
        chosen
    }

    /// Tone suggestions for the selected track, as chips in the info row.
    fn tone_chips(&mut self, ui: &mut Ui, items: &mut usize) -> Option<TabToneChoice> {
        // `guess_tone` reads every note of the track: once per track.
        if self.tone_guess.as_ref().is_none_or(|(t, _)| *t != self.selected_track) {
            let guess = self.tab.as_ref().and_then(|tab| tab.score.tracks.get(self.selected_track)).and_then(guess_tone);
            self.tone_guess = Some((self.selected_track, guess));
        }
        let guess = self.tone_guess.as_ref().and_then(|(_, g)| g.as_ref());
        let tab = self.tab.as_ref()?;
        let track = tab.score.tracks.get(self.selected_track)?;
        let track_name = track.name.as_str();
        // The user's own presets first, then the estimated tones.
        let mut presets: Vec<&(Preset, PathBuf)> =
            self.song_presets.iter().filter(|(p, _)| preset_fits_track(p, track_name)).collect();
        presets.sort_by_key(|(p, _)| p.is_estimated());
        if guess.is_none() && presets.is_empty() && track.file_tone.is_none() {
            return None;
        }
        if *items > 0 {
            row_separator(ui);
        }
        *items += 1;
        let palette = Palette::of(ui.ctx());
        let mut chosen = None;
        // Keep the label with (about) its first chip.
        keep_together(ui, text_width(ui, tr("💡 Tone:", "💡 Timbre:")) + 120.0);
        ui.add(egui::Label::new(RichText::new(tr("💡 Tone:", "💡 Timbre:")).small().color(palette.text_dim)).extend()).on_hover_text(tr(
            "A starting point for the tone. There's no way to copy the recording's exact tone.",
            "Ponto de partida para o timbre. Não há como copiar o timbre exato da gravação.",
        ));
        // The file's rig is an explicit alternative to a saved song preset.
        // Don't offer a GM guess over either source.
        let show_gm = presets.is_empty();
        for (preset, path) in presets {
            let estimated = preset.is_estimated();
            let (label, hover) = if estimated {
                (
                    format!("✨ {}", preset.name),
                    tr(
                        "Tone estimated from the recording (experimental): a starting point, adjust by ear",
                        "Timbre estimado da gravação (experimental): um ponto de partida, ajuste de ouvido",
                    ),
                )
            } else {
                (format!("⭐ {}", preset.name), tr("Your preset saved for this song/artist", "Seu preset salvo para esta música/artista"))
            };
            if chip(ui, label).on_hover_text(hover).clicked() {
                chosen = Some(TabToneChoice::Preset(PresetRef::User(path.clone())));
            }
        }
        if let Some(guess) = guess.filter(|_| show_gm) {
            let response = chip(ui, trf!("Apply \"{}\" (factory)", "Aplicar \"{}\" (fábrica)", guess.factory_preset))
                .on_hover_text(trf!("{}. A factory preset: save your edits as a preset of yours.", "{}. Um preset de fábrica: salve suas mudanças como um preset seu.", guess.reason));
            if response.clicked() {
                chosen = Some(TabToneChoice::Preset(PresetRef::Factory(guess.factory_preset.into())));
            }
        }
        file_tone::chips(ui, &tab.score, track).or(chosen)
    }

    /// The selected track's tuning, with a shortcut to the tuner.
    fn tuning_chips(&mut self, ui: &mut Ui, items: &mut usize) {
        let Some(tuning) = self.selected_tuning().and_then(|t| Tuning::from_tab(&t)) else { return };
        if *items > 0 {
            row_separator(ui);
        }
        *items += 1;
        let palette = Palette::of(ui.ctx());
        let standard = tuning.strings == Tuning::standard().strings;
        let text = if standard {
            tr("🎸 Standard tuning (E A D G B E)", "🎸 Afinação padrão (E A D G B E)").to_string()
        } else {
            trf!("🎸 Tuning: {} ({})", "🎸 Afinação: {} ({})", tuning.display_name(), tuning_label(&tuning.strings))
        };
        let color = if standard { palette.text_dim } else { palette.warn };
        ui.add(egui::Label::new(RichText::new(text).small().color(color)).extend());
        if chip(ui, tr("🎵 Tune", "🎵 Afinar"))
            .on_hover_text(tr("Opens the tuner with this track's strings", "Abre o afinador com as cordas desta faixa"))
            .clicked()
        {
            self.tuner_requested = true;
        }
    }

    /// The rarely used ways in, under the search bar: open a Guitar Pro
    /// file, transcribe an audio file, or drop one on the window.
    fn start_actions(&mut self, ui: &mut Ui) {
        let palette = Palette::of(ui.ctx());
        let narrow = ui.ctx().screen_rect().width() < style::NARROW_WIDTH;
        ui.horizontal_wrapped(|ui| {
            if !narrow { ui.label(RichText::new(tr("Or:", "Ou:")).small().color(palette.text_dim)); }
            #[cfg(not(target_os = "android"))]
            let open_file = if narrow {
                ui.button(tr("📂 Open Guitar Pro…", "📂 Abrir Guitar Pro…"))
            } else {
                ui.small_button(tr("📂 Open a Guitar Pro file...", "📂 Abrir arquivo Guitar Pro..."))
            };
            #[cfg(not(target_os = "android"))]
            if open_file.clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Guitar Pro", SUPPORTED_EXTENSIONS)
                    .pick_file()
            {
                self.load_tab(path);
            }
            #[cfg(target_os = "android")]
            {
                ui.text_edit_singleline(&mut self.path_input);
                if ui.button(tr("Open tab", "Abrir tab")).clicked() {
                    self.load_tab(PathBuf::from(self.path_input.trim()));
                }
            }
            let transcribe = if narrow {
                egui::Button::new(tr("⚡ Transcribe audio…", "⚡ Transcrever áudio…"))
            } else {
                egui::Button::new(tr("⚡ Transcribe an audio file...", "⚡ Transcrever arquivo de áudio...")).small()
            };
            if ui
                .add_enabled(!self.transcriber.is_running(), transcribe)
                .on_hover_text(tr(
                    "Makes a tab from a recording you have (mp3, flac, wav...)",
                    "Gera uma tab a partir de uma gravação que você tem (mp3, flac, wav...)",
                ))
                .clicked()
            {
                self.transcriber.transcribe_file();
            }
            #[cfg(not(target_os = "android"))]
            if ui.ctx().screen_rect().width() >= style::NARROW_WIDTH {
                ui.label(
                RichText::new(tr("· or drop a file on the window", "· ou arraste um arquivo para a janela"))
                    .small()
                    .color(palette.text_dim),
                );
            }
        });
    }

    fn file_row(&mut self, ui: &mut Ui, settings: &mut AppSettings) {
        let palette = Palette::of(ui.ctx());
        let mut close = false;
        let narrow = ui.ctx().screen_rect().width() < style::NARROW_WIDTH;
        let close_hint = tr(
            "Back to your songs and the search (closes this tab; it stays under Recent)",
            "Volta para suas músicas e a busca (fecha esta tab; ela fica em Recentes)",
        );
        if self.tab.is_none() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            close = ui.button(tr("◀ Tabs", "◀ Tabs")).on_hover_text(close_hint).clicked();
            let ready = self.loading_tab.is_none() && self.separating.is_none();
            if ui.add_enabled(ready, egui::Button::new(tr("Edit tab", "Editar tab")))
                .on_hover_text(tr("Correct notes and save a separate GP5 copy", "Corrija as notas e salve uma cópia GP5 separada")).clicked() {
                self.enter_editor(settings);
            }
            if self.is_edited_copy && let Some(tab) = &self.tab {
                style::badge(ui, &crate::shared::tab::edited_copy::edition_label(&tab.path), palette.accent);
            }
            if self.loading_tab.is_some() {
                ui.spinner();
            }
            if let Some(tab) = self.tab.as_ref() {
                let s = &tab.score;
                let title = if s.title.is_empty() { tr("(untitled)", "(sem título)") } else { &s.title };
                if narrow {
                    // Give the song the rest of the Back row, not a row below it.
                    ui.add(egui::Label::new(RichText::new(title).size(style::text::HEADING).strong()).truncate()).on_hover_text(title);
                    return;
                }
                // Whole labels move to the next row instead of breaking
                // mid-text; only a title longer than the page is cut.
                let row = ui.max_rect().width();
                keep_together(ui, (text_width(ui, title) * style::text::HEADING / style::text::BODY).min(row));
                ui.add(egui::Label::new(RichText::new(title).size(style::text::HEADING).strong().color(palette.text)).truncate());
                if !s.artist.is_empty() {
                    let artist = format!("— {}", s.artist);
                    keep_together(ui, text_width(ui, &artist).min(row));
                    ui.add(egui::Label::new(RichText::new(artist).color(palette.text)).truncate());
                }
                ui.add(
                    egui::Label::new(
                        RichText::new(trf!("{:.0} bpm · {} bars", "{:.0} bpm · {} compassos", s.initial_tempo, s.bars.len()))
                            .color(palette.text_dim),
                    )
                    .extend(),
                );
            }
        });
        // Phones: only the artist/tempo line sits below Back and the title.
        if let Some(tab) = self.tab.as_ref().filter(|_| narrow) {
            let s = &tab.score;
            let mut details = trf!("{:.0} bpm · {} bars", "{:.0} bpm · {} compassos", s.initial_tempo, s.bars.len());
            if !s.artist.is_empty() {
                details = format!("{} · {details}", s.artist);
            }
            ui.add(egui::Label::new(RichText::new(details).color(palette.text_dim)).truncate());
        }
        if close {
            self.close_tab(settings);
        }
    }

    fn transport_row(&mut self, ui: &mut Ui, settings: &mut AppSettings) {
        let Some((score, timeline)) = self.tab.as_ref().map(|t| (t.score.clone(), t.timeline.clone())) else {
            return;
        };
        let player = self.player.clone();
        let status = player.status();
        let playing = status.playing();
        let backing_on = self.recording_clock();
        let palette = Palette::of(ui.ctx());
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().slider_width = 90.0;
            let play_label = if playing { tr("⏸ Pause", "⏸ Pausar") } else { tr("▶ Play", "▶ Tocar") };
            let play = ui.add(style::primary_button(play_label, &palette)).on_hover_text(tr("Space", "Espaço"));
            style::focus_ring(ui, &play, palette.on_accent);
            if play.clicked() {
                self.toggle_play(settings);
            }
            if ui.button("⏹").on_hover_text(tr("Stop and go back to the start", "Parar e voltar ao início")).clicked() {
                self.player.stop();
                self.record_run(settings);
                self.was_playing = false;
            }
            ui.monospace(format!(
                "{} / {}",
                format_time(status.score_secs()),
                format_time(timeline.duration_secs)
            ));
            row_separator(ui);

            let tracks = &score.tracks;
            let current = tracks.get(self.selected_track).map(|t| t.name.as_str()).unwrap_or("");
            let track_label = tr("Show:", "Mostrar:");
            let combo_width = (text_width(ui, current) + 2.0 * ui.spacing().icon_width + 2.0 * ui.spacing().button_padding.x).clamp(80.0, 180.0);
            keep_together(ui, text_width(ui, track_label) + ui.spacing().item_spacing.x + combo_width);
            ui.label(track_label).on_hover_text(tr(
                "Track drawn below (and checked by practice mode). Which tracks play is set in 🔉 Tracks.",
                "Faixa desenhada abaixo (e conferida no modo prática). Quais faixas tocam fica em 🔉 Faixas.",
            ));
            let mut selected = self.selected_track;
            egui::ComboBox::from_id_salt("tab_track_select")
                .selected_text(current)
                .width(combo_width)
                .truncate()
                .show_ui(ui, |ui| {
                    for (i, track) in tracks.iter().enumerate() {
                        let name = if track.name.is_empty() { trf!("Track {}", "Faixa {}", i + 1) } else { track.name.clone() };
                        ui.selectable_value(&mut selected, i, name);
                    }
                });
            self.select_track(selected, settings);
            self.staff_view_buttons(ui);

            let speed = labeled_slider_enabled(
                ui,
                !backing_on,
                egui::Slider::new(&mut self.speed, 0.25..=1.5).fixed_decimals(2),
                tr("speed", "velocidade"),
            );
            if backing_on {
                speed.on_disabled_hover_text(tr(
                    "Speed only applies to the synthesized audio.",
                    "A velocidade só vale para o áudio sintetizado.",
                ));
            } else if speed.changed() {
                self.player.set_speed(self.speed as f64);
            }
            ui.checkbox(&mut self.follow_cursor, tr("Follow cursor", "Seguir cursor"));

            let count_in = match self.count_in_bars {
                0 => tr("no count-in", "sem contagem").to_string(),
                1 => tr("count-in: 1 bar", "contagem: 1 compasso").to_string(),
                n => trf!("count-in: {n} bars", "contagem: {n} compassos"),
            };
            let count_in_width = text_width(ui, &count_in) + 2.0 * ui.spacing().icon_width + 2.0 * ui.spacing().button_padding.x;
            keep_together(ui, count_in_width);
            egui::ComboBox::from_id_salt("tab_count_in")
                .selected_text(count_in)
                .width(count_in_width)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.count_in_bars, 0, tr("no count-in", "sem contagem"));
                    ui.selectable_value(&mut self.count_in_bars, 1, tr("1 bar", "1 compasso"));
                    ui.selectable_value(&mut self.count_in_bars, 2, tr("2 bars", "2 compassos"));
                })
                .response
                .on_hover_text(tr("Clicks before playback starts", "Cliques antes de começar a tocar"));
            if status.counting_in() {
                ui.colored_label(palette.accent, tr("counting in...", "contando..."));
            }
            row_separator(ui);

            ui.toggle_value(&mut self.show_mixer, tr("🔉 Tracks", "🔉 Faixas"))
                .on_hover_text(tr(
                    "Which tracks play, volumes, SoundFont and original audio",
                    "Quais faixas tocam, volumes, SoundFont e áudio original",
                ));
            let mut practice = self.practice_on;
            if ui
                .toggle_value(&mut practice, tr("🎯 Practice", "🎯 Prática"))
                .on_hover_text(tr(
                    "Checks, note by note, whether you played the selected track right",
                    "Confere, nota a nota, se você tocou a faixa selecionada corretamente",
                ))
                .changed()
            {
                self.set_practice(practice, settings);
            }
            let mut looping = self.practice_loop.on;
            if ui
                .toggle_value(&mut looping, "🔁 Loop")
                .on_hover_text(tr(
                    "Repeats a section. With the loop on, Shift+click a bar to set its end.",
                    "Repete um trecho. Com o loop ligado, Shift+clique num compasso marca o fim.",
                ))
                .changed()
            {
                if looping && self.practice_loop.chosen && self.practice_loop.bars.1 < score.bars.len() {
                    let (first, last) = self.practice_loop.bars;
                    self.loop_bars(first, last);
                } else if looping {
                    let bar = timeline
                        .occurrence_at(status.score_secs())
                        .map(|i| timeline.occurrences[i].bar)
                        .unwrap_or(0);
                    self.loop_bars(bar, bar);
                } else {
                    self.practice_loop.on = false;
                    self.apply_loop();
                }
            }
        });
    }

    /// Tab / notation / both, as one group of buttons.
    fn staff_view_buttons(&mut self, ui: &mut Ui) {
        let options = [
            (StaffView::Tab, tr("Tab", "Tablatura"), tr("Tablature only", "Só a tablatura")),
            (StaffView::Notation, tr("Notation", "Partitura"), tr("Standard notation only", "Só a partitura")),
            (StaffView::Both, tr("Both", "Ambas"), tr("Standard notation above the tab", "Partitura acima da tablatura")),
        ];
        let spacing = ui.spacing();
        let width: f32 = options
            .iter()
            .map(|(_, label, _)| text_width(ui, label) + 2.0 * spacing.button_padding.x + spacing.item_spacing.x)
            .sum();
        keep_together(ui, width);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (view, label, hint) in options {
                ui.selectable_value(&mut self.staff_view, view, label).on_hover_text(hint);
            }
        });
    }

    /// Loop range and speed trainer.
    fn loop_row(&mut self, ui: &mut Ui) {
        let Some(bar_count) = self.tab.as_ref().map(|t| t.score.bars.len()) else { return };
        let backing_on = self.recording_clock();
        let palette = Palette::of(ui.ctx());
        let mut changed = false;
        let trainer_off_hint = tr(
            "The speed trainer only works with the synthesized audio (turn off the original audio).",
            "O treino de velocidade só funciona com o áudio sintetizado (desligue o áudio original).",
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("🔁 Loop").strong());
            let (mut first, mut last) = (self.practice_loop.bars.0 + 1, self.practice_loop.bars.1 + 1);
            ui.label(tr("bars", "compassos"));
            changed |= ui.add(egui::DragValue::new(&mut first).range(1..=bar_count)).changed();
            ui.label(tr("to", "a"));
            changed |= ui.add(egui::DragValue::new(&mut last).range(1..=bar_count)).changed();
            if changed {
                self.practice_loop.bars = (first.min(last) - 1, first.max(last) - 1);
            }
            ui.label(RichText::new(trf!("· good passes: {}", "· passadas boas: {}", self.practice_loop.good_passes)).color(palette.text_dim))
                .on_hover_text(tr(
                    "Good passes (with practice mode, above the trainer's pass mark)",
                    "Passadas boas (com o modo prática, acima da exigência do treino)",
                ));
            row_separator(ui);
            let trainer = ui
                .add_enabled(!backing_on, egui::Checkbox::new(&mut self.practice_loop.trainer, tr("Speed trainer", "Treino de velocidade")))
                .on_hover_text(tr("Starts slow and speeds up after each good pass", "Começa devagar e acelera a cada passada boa"))
                .on_disabled_hover_text(trainer_off_hint);
            if trainer.changed() && self.practice_loop.trainer {
                self.speed = self.practice_loop.start_speed;
                self.player.set_speed(self.speed as f64);
                self.practice_loop.good_passes = 0;
            }
            if self.practice_loop.trainer {
                let pl = &mut self.practice_loop;
                let enabled = !backing_on;
                ui.add_enabled(enabled, egui::DragValue::new(&mut pl.start_speed).range(0.25..=1.5).speed(0.01).custom_formatter(|v, _| trf!("from {:.0}%", "de {:.0}%", v * 100.0)))
                    .on_disabled_hover_text(trainer_off_hint);
                ui.add_enabled(enabled, egui::DragValue::new(&mut pl.step).range(0.01..=0.25).speed(0.005).custom_formatter(|v, _| format!("+{:.0}%", v * 100.0)))
                    .on_disabled_hover_text(trainer_off_hint);
                ui.add_enabled(enabled, egui::DragValue::new(&mut pl.target_speed).range(0.25..=1.5).speed(0.01).custom_formatter(|v, _| trf!("to {:.0}%", "até {:.0}%", v * 100.0)))
                    .on_disabled_hover_text(trainer_off_hint);
                ui.add_enabled(enabled, egui::DragValue::new(&mut pl.pass_accuracy).range(0.5..=1.0).speed(0.01).custom_formatter(|v, _| trf!("pass at {:.0}%", "passa com {:.0}%", v * 100.0)))
                    .on_hover_text(tr(
                        "With practice mode on, only speeds up if the pass reaches this accuracy",
                        "Com o modo prática ligado, só acelera se a passada tiver esta precisão",
                    ))
                    .on_disabled_hover_text(trainer_off_hint);
                ui.label(RichText::new(trf!("now {:.0}%", "agora {:.0}%", self.speed * 100.0)).strong());
            }
        });
        if changed {
            self.apply_loop();
        }
    }

    fn practice_row(&mut self, ui: &mut Ui, settings: &mut AppSettings) {
        let track = self.tab.as_ref().and_then(|t| t.score.tracks.get(self.selected_track));
        let mut prefs_changed = super::practice_inputs::options(ui, &mut self.practice_prefs.input, track);
        self.ensure_practice();
        let palette = Palette::of(ui.ctx());
        let Some((_, _, session)) = &mut self.practice else { return };
        let (technique_changed, retry) = super::practice_technique::controls(ui, &mut self.practice_prefs.check_techniques, &session.techniques, self.practice_loop.range);
        prefs_changed |= technique_changed;
        let mut reset = false;
        if session.is_drums() && session.beat_count() > 0 {
            super::practice_inputs::drum_feedback(ui, session, &self.player);
        }
        if self.practice_prefs.input.reduce_bleed && session.beat_count() > 0 {
            prefs_changed |= self.mic_input.status(ui, self.player.status().playing(), self.driver_latency_secs, &mut self.practice_prefs.extra_latency_ms);
        }
        ui.horizontal_wrapped(|ui| {
            if session.beat_count() == 0 {
                let drums_off = !self.practice_prefs.input.drum_hits && self.tab.as_ref()
                    .and_then(|t| t.score.tracks.get(self.selected_track)).is_some_and(|t| t.percussion);
                ui.colored_label(if palette.dark { palette.warn } else { palette.accent }, if drums_off {
                    tr("Turn on drum judging to practice this part.", "Ative a avaliação de batidas para praticar esta faixa.")
                } else {
                    tr("This track has no attacks to check.", "Esta faixa não tem ataques para conferir.")
                });
                return;
            }
            let stats = session.stats();
            let accuracy = if session.is_drums() {
                (stats.beats_judged > 0).then(|| stats.beats_hit as f64 / stats.beats_judged as f64)
            } else { stats.note_accuracy() };
            let accuracy = accuracy.map(|a| format!("{:.0}%", a * 100.0)).unwrap_or_else(|| "—".into());
            ui.label(RichText::new(format!("🎯 {accuracy}")).strong()).on_hover_text(if session.is_drums() {
                tr("Matched onsets / expected hits", "Ataques no tempo / batidas esperadas")
            } else { tr("Notes right / notes checked", "Notas certas / notas conferidas") });
            ui.label(if session.is_drums() {
                trf!("hits {}/{} · streak {} (best {})", "batidas {}/{} · sequência {} (melhor {})",
                    stats.beats_hit, stats.beats_judged, stats.streak, stats.best_streak)
            } else {
                trf!("notes {}/{} · beats {}/{} · streak {} (best {})", "notas {}/{} · tempos {}/{} · sequência {} (melhor {})",
                    stats.notes_hit, stats.notes_judged, stats.beats_hit, stats.beats_judged, stats.streak, stats.best_streak)
            });
            reset = ui.button(tr("Reset", "Zerar")).clicked();
            ui.checkbox(&mut self.show_heatmap, tr("hit map", "mapa de acertos"))
                .on_hover_text(tr(
                    "Colors each bar from red (many misses) to green (all right)",
                    "Pinta cada compasso de vermelho (errou muito) a verde (acertou)",
                ));
            row_separator(ui);
            ui.spacing_mut().slider_width = 100.0;
            let prefs = &mut self.practice_prefs;
            let latency_label = tr("extra latency", "latência extra");
            keep_together(ui, ui.spacing().interact_size.x * 1.5 + ui.spacing().item_spacing.x + text_width(ui, latency_label));
            prefs_changed |= ui
                .add(egui::DragValue::new(&mut prefs.extra_latency_ms).range(-200.0..=500.0).suffix(" ms"))
                .on_hover_text(tr(
                    "Extra latency, added to the audio buffer's. Raise it if notes played in time show up as wrong.",
                    "Latência extra, somada à do buffer de áudio. Aumente se notas tocadas no tempo aparecem como erradas.",
                ))
                .changed();
            ui.label(latency_label);
            prefs_changed |= labeled_slider(ui, egui::Slider::new(&mut prefs.tolerance_ms, 30.0..=300.0).suffix(" ms"), tr("tolerance", "tolerância"))
                .on_hover_text(tr("How early or late a pick still earns a point. A nearby pick outside this window can show its time, but stays a miss.",
                                  "Quanto antes ou depois do tempo a palhetada ainda vale um ponto. Fora da janela, um ataque próximo pode mostrar o desvio, mas continua sendo erro."))
                .changed();
            prefs_changed |= labeled_slider(ui, egui::Slider::new(&mut prefs.strictness, 0.0..=1.0).fixed_decimals(2), tr("strictness", "exigência"))
                .on_hover_text(tr(
                    "Lower it if right notes show up red (e.g. lots of distortion or reverb)",
                    "Baixe se notas certas aparecem em vermelho (ex.: muita distorção ou reverb)",
                ))
                .changed();
        });
        if session.beat_count() > 0 {
            if !settings.ui.analysis_dry {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(palette.warn, tr("Listening after the pedals: echoes can count as picks.",
                        "Ouvindo depois dos pedais: ecos podem contar como palhetadas."));
                    if ui.button(tr("Use dry input", "Usar entrada sem efeitos")).clicked() {
                        settings.ui.analysis_dry = true;
                        save_settings(settings);
                    }
                });
            }
            timing::live(ui, session.current_timing(), session.last_pass_timing(), session.settling(), session.pass_comparison());
        }
        if reset {
            self.record_run(settings);
            if let Some((_, _, session)) = &mut self.practice {
                session.reset();
            }
        }
        if prefs_changed {
            settings.practice = self.practice_prefs.clone();
            save_settings(settings);
        }
        if let Some(start) = retry {
            // This is an intentional seek, not a wrap: don't judge the old
            // audio as a loop tail, and don't erase the session totals.
            if let Some((_, _, session)) = &mut self.practice {
                session.feed(&[], start, false);
            }
            self.player.pause();
            self.player.seek(start);
            self.toggle_play(settings);
        }
        self.practice_history_row(ui, settings);
    }

    /// Best result so far and the bars that need work.
    fn practice_history_row(&mut self, ui: &mut Ui, settings: &AppSettings) {
        let Some(tab) = &self.tab else { return };
        let palette = Palette::of(ui.ctx());
        let track_name = tab.score.tracks.get(self.selected_track).map(|t| t.name.clone()).unwrap_or_default();
        let record = settings.practice_log.get(&tab_key(&tab.path));
        let hardest = self
            .practice
            .as_ref()
            .map(|(_, _, s)| hardest_bars(&s.bar_results(), 2))
            .unwrap_or_default();
        let weak: Vec<&(usize, f32)> = hardest.iter().filter(|(_, a)| *a < 0.9).take(4).collect();
        if record.is_none() && weak.is_empty() {
            return;
        }
        let mut loop_bar = None;
        ui.horizontal_wrapped(|ui| {
            if let Some(record) = record {
                let runs = if record.runs == 1 { tr("1 session", "1 sessão").to_owned() }
                    else { trf!("{} sessions", "{} sessões", record.runs) };
                let text = if let Some(best) = record.best_accuracy.get(&track_name) {
                    trf!("History: best {:.0}% · {runs}", "Histórico: melhor {:.0}% · {runs}", best * 100.0)
                } else { trf!("History: {runs}", "Histórico: {runs}") };
                ui.label(RichText::new(text).color(palette.text_dim));
                if !weak.is_empty() {
                    ui.separator();
                }
            }
            if !weak.is_empty() {
                ui.label(tr("Hardest bars:", "Compassos mais difíceis:"));
                for (bar, accuracy) in weak {
                    if chip(ui, format!("{} ({:.0}%)", bar + 1, accuracy * 100.0))
                        .on_hover_text(tr("Loop this bar", "Repetir este compasso em loop"))
                        .clicked()
                    {
                        loop_bar = Some(*bar);
                    }
                }
            }
        });
        if let Some(record) = record {
            loop_bar = timing::history(ui, &tab.path, self.selected_track, &track_name, &record.timing, tab.score.bars.len(), !self.player.status().playing()).or(loop_bar);
        }
        if let Some(bar) = loop_bar {
            self.loop_bars(bar, bar);
        }
    }

    fn mixer(&mut self, ui: &mut Ui, settings: &mut AppSettings) {
        let Some(tab) = &self.tab else { return };
        let palette = Palette::of(ui.ctx());
        let any_solo = self.soloed.iter().any(|s| *s);
        let practiced = self.practiced_track();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tr("Tracks you hear:", "Faixas que tocam:")).strong());
            let all_on = self.muted.iter().all(|m| !*m) && !any_solo && (practiced.is_none() || self.hear_practiced);
            if ui
                .add_enabled(!all_on, egui::Button::new(tr("All", "Todas")).small())
                .on_hover_text(tr("Unmute every track and clear the solos", "Liga todas as faixas e tira os solos"))
                .clicked()
            {
                self.muted.iter_mut().for_each(|m| *m = false);
                self.soloed.iter_mut().for_each(|s| *s = false);
                self.hear_practiced = true;
            }
        });
        let enabled = self.track_enabled();
        let fits_backing = self.track_audio_fits_backing();
        let mut chose_original = false;
        let mut selected = self.selected_track;
        ui.horizontal_wrapped(|ui| {
            let spacing = ui.spacing().clone();
            let show_label = tr("show", "ver");
            let (synth_label, original_label) = (tr("synth", "sintetizado"), tr("original", "original"));
            for (i, track) in tab.score.tracks.iter().enumerate() {
                let name = if track.name.is_empty() { trf!("Track {}", "Faixa {}", i + 1) } else { track.name.clone() };
                // Checkbox + name, Solo and "show" in a group frame (margin 6
                // and stroke 1 per side).
                let has_audio = self.track_files.get(i).is_some_and(Option::is_some);
                let source_width = if has_audio {
                    text_width(ui, synth_label) + text_width(ui, original_label) + 4.0 * spacing.button_padding.x + 3.0 * spacing.item_spacing.x
                } else {
                    0.0
                };
                let width = spacing.icon_width + spacing.icon_spacing + text_width(ui, &name)
                    + text_width(ui, "Solo") + text_width(ui, show_label)
                    + 4.0 * spacing.button_padding.x + 3.0 * spacing.item_spacing.x + 14.0 + source_width;
                keep_together(ui, width);
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        let audible = enabled.get(i).copied().unwrap_or(true);
                        let practicing = practiced == Some(i);
                        let mut hear = !self.muted[i] && (!practicing || self.hear_practiced);
                        let label = if audible { RichText::new(name) } else { RichText::new(name).weak() };
                        let hint = if practicing && !self.hear_practiced {
                            tr(
                                "Silent while you practice it (a microphone would hear it as your guitar). Tick to hear it anyway.",
                                "Muda enquanto você pratica (um microfone a ouviria como sua guitarra). Marque para ouvi-la mesmo assim.",
                            )
                        } else if hear && !audible {
                            tr("Silent because another track is on solo", "Muda porque outra faixa está em solo")
                        } else {
                            tr("Play this track in the synth", "Tocar esta faixa no sintetizador")
                        };
                        if ui.checkbox(&mut hear, label).on_hover_text(hint).changed() {
                            if practicing {
                                self.hear_practiced = hear;
                                if hear {
                                    self.muted[i] = false;
                                }
                            } else {
                                self.muted[i] = !hear;
                            }
                        }
                        if has_audio {
                            ui.separator();
                            let use_original = fits_backing && self.use_track_audio[i];
                            ui.scope(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                if ui.selectable_label(!use_original, synth_label)
                                    .on_hover_text(tr("The synth plays the tab's notes", "O sintetizador toca as notas da tab")).clicked()
                                {
                                    self.use_track_audio[i] = false;
                                }
                                let original = ui.add_enabled(
                                    fits_backing, egui::Button::selectable(use_original, original_label),
                                )
                                    .on_hover_text(tr(
                                        "This instrument isolated from the recording (separated by the transcription)",
                                        "Este instrumento isolado da gravação (separado na transcrição)",
                                    ))
                                    .on_disabled_hover_text(tr(
                                        "The isolated tracks come from the transcription's recording: remove the other audio below to use them",
                                        "As faixas isoladas vêm da gravação da transcrição: remova o outro áudio abaixo para usá-las",
                                    ));
                                if original.clicked() {
                                    self.use_track_audio[i] = true;
                                    chose_original = true;
                                }
                            });
                            let loading = self.loading_track_audio.iter().any(|(t, _)| *t == i);
                            if loading {
                                ui.spinner();
                            }
                        }
                        ui.toggle_value(&mut self.soloed[i], "Solo")
                            .on_hover_text(tr("Hear only the tracks on solo", "Ouvir só as faixas em solo"));
                        if ui
                            .selectable_label(self.selected_track == i, show_label)
                            .on_hover_text(tr("Show this track in the tab", "Mostrar esta faixa na tab"))
                            .clicked()
                        {
                            selected = i;
                        }
                    });
                });
            }
        });
        self.select_track(selected, settings);
        for i in 0..self.use_track_audio.len() {
            if self.wants_track_audio(i) {
                self.load_track_audio(i);
            }
        }
        // Isolated tracks on top of the whole recording would just double
        // them: turn the recording off.
        if chose_original && self.use_backing && self.backing.is_some() {
            self.use_backing = false;
            self.player.set_use_backing(false);
            self.set_message(
                tr(
                    "Whole recording off, so you hear the isolated tracks (turn it back on under Original audio).",
                    "Gravação completa desligada para você ouvir as faixas isoladas (religue em Áudio original).",
                ),
                false,
            );
        }
        self.separation_row(ui);
        let synth_needed = (0..self.use_track_audio.len()).any(|i| !self.wants_track_audio(i));
        if self.soundfont_name.is_none() && synth_needed {
            ui.colored_label(palette.warn, tr(
                "No SoundFont loaded, so the synth plays nothing.",
                "Nenhum SoundFont carregado: o sintetizador não toca nada.",
            ));
        } else if self.use_backing && self.backing.is_some() {
            ui.label(RichText::new(tr(
                "The original audio below plays every instrument; these switches only change the synth on top of it.",
                "O áudio original abaixo toca todos os instrumentos; estas opções só mudam o sintetizador por cima dele.",
            )).weak());
        }
        self.sync_tracks();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().slider_width = 100.0;
            let synth = labeled_slider(ui, egui::Slider::new(&mut self.synth_gain, 0.0..=2.0), tr("synth volume", "volume do sintetizador"));
            if synth.changed() {
                self.player.set_gains(self.synth_gain, self.backing_gain);
            }
            row_separator(ui);
            if self.loading_soundfont.is_some() {
                ui.spinner();
                ui.label(tr("Loading SoundFont...", "Carregando SoundFont..."));
            } else if let Some(name) = &self.soundfont_name {
                ui.label(format!("SoundFont: {name}"));
            }
            #[cfg(not(target_os = "android"))]
            if ui.button(tr("Choose SoundFont...", "Escolher SoundFont...")).clicked()
                && let Some(path) = rfd::FileDialog::new().add_filter("SoundFont", &["sf2"]).pick_file()
            {
                self.load_soundfont(path, false);
            }
            #[cfg(target_os = "android")]
            if ui.add_enabled(!self.path_input.trim().is_empty(), egui::Button::new(tr("Use path as SoundFont", "Usar caminho como SoundFont"))).clicked() {
                self.load_soundfont(PathBuf::from(self.path_input.trim()), false);
            }
        });
    }

    /// Transcribed tabs without isolated tracks: separate them again.
    fn separation_row(&mut self, ui: &mut Ui) {
        if let Some(job) = &self.separating {
            let done = job.progress.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0;
            let cancel = job.cancel.clone();
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.add(egui::ProgressBar::new(done).desired_width(160.0).show_percentage());
                ui.label(tr("Separating the instruments of the recording...", "Separando os instrumentos da gravação..."));
                if ui.button(tr("Cancel", "Cancelar")).clicked() {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            });
            ui.ctx().request_repaint_after(Duration::from_millis(250));
            return;
        }
        if !self.separable || self.track_files.iter().any(Option::is_some) {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tr(
                "To hear a track isolated from the recording, separate it first:",
                "Para ouvir uma faixa isolada da gravação, separe-a antes:",
            )).weak());
            if ui
                .add_enabled(!self.transcriber.is_running(), egui::Button::new(tr("Separate tracks", "Separar faixas")))
                .on_hover_text(tr(
                    "Runs the instrument separation on this tab's recording again (a few minutes) and keeps each track next to the tab",
                    "Separa de novo os instrumentos da gravação desta tab (alguns minutos) e guarda cada faixa ao lado da tab",
                ))
                .on_disabled_hover_text(tr("Wait for the transcription to finish", "Espere a transcrição terminar"))
                .clicked()
            {
                self.start_separating();
            }
        });
    }

    fn backing_section(&mut self, ui: &mut Ui, settings: &mut AppSettings) {
        let Some(timeline) = self.tab.as_ref().map(|t| t.timeline.clone()) else { return };
        let mut sync_changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tr("Original audio:", "Áudio original:")).strong());
            #[cfg(not(target_os = "android"))]
            if ui.button(tr("🎵 Open audio...", "🎵 Abrir áudio...")).clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter(tr("Audio", "Áudio"), AUDIO_EXTENSIONS)
                    .pick_file()
            {
                self.load_backing_file(path);
            }
            #[cfg(target_os = "android")]
            if ui.add_enabled(!self.path_input.trim().is_empty(), egui::Button::new(tr("Use path as audio", "Usar caminho como áudio"))).clicked() {
                self.load_backing_file(PathBuf::from(self.path_input.trim()));
            }
            if self.loading_backing.is_some() {
                ui.spinner();
                ui.label(tr("Decoding...", "Decodificando..."));
            }
            match &self.backing {
                None => {
                    ui.label(RichText::new(tr("none (mp3, ogg, flac, wav, m4a)", "nenhum (mp3, ogg, flac, wav, m4a)")).weak());
                }
                Some(backing) => {
                    let name = match &backing.source {
                        BackingSource::File(p) => p
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        BackingSource::Embedded => tr("embedded in the GP file", "embutido no arquivo GP").to_string(),
                    };
                    ui.label(format!("{name} ({})", format_time(backing.duration_secs)));
                    if ui.checkbox(&mut self.use_backing, tr("play", "tocar")).changed() {
                        self.player.set_use_backing(self.use_backing);
                    }
                    ui.spacing_mut().slider_width = 100.0;
                    let vol = labeled_slider(ui, egui::Slider::new(&mut self.backing_gain, 0.0..=2.0), "volume");
                    if vol.changed() {
                        self.player.set_gains(self.synth_gain, self.backing_gain);
                    }
                    if ui.button(tr("Remove", "Remover")).clicked() {
                        self.loading_backing = None;
                        self.backing = None;
                        self.player.set_backing(None, self.active_sync());
                        sync_changed = true;
                    }
                }
            }
        });

        let isolated_on = self.sent_tracks.1.iter().any(|on| *on) || (0..self.use_track_audio.len()).any(|i| self.wants_track_audio(i));
        if self.backing.is_some() && !self.use_backing && !isolated_on && self.soundfont_name.is_none() && self.loading_soundfont.is_none() {
            ui.colored_label(Palette::of(ui.ctx()).warn, tr(
                "Nothing will play: the recording is off and there's no SoundFont for the synth. Choose a SoundFont above.",
                "Nada vai tocar: a gravação está desligada e não há SoundFont para o sintetizador. Escolha um SoundFont acima.",
            ));
        }
        let embedded_sync =
            matches!(&self.backing, Some(Backing { source: BackingSource::Embedded, .. }))
                && self.file_sync.is_some();
        let transcribed_sync = matches!(&self.backing, Some(Backing { source: BackingSource::File(p), .. }) if self.sidecar_sync_for(p).is_some());
        if transcribed_sync {
            ui.label(RichText::new(tr("Sync: bars detected by the transcription.", "Sincronização: compassos detectados na transcrição.")).weak());
        } else if self.backing.is_some() && embedded_sync {
            ui.label(RichText::new(tr(
                "Sync: the file's own sync points (Guitar Pro 8).",
                "Sincronização: pontos de sincronia do próprio arquivo (Guitar Pro 8).",
            )).weak());
        } else if self.backing.is_some() {
            let player = self.player.clone();
            let status = player.status();
            ui.horizontal_wrapped(|ui| {
                ui.label(tr("Sync:", "Sincronia:"));
                sync_changed |= ui
                    .add(egui::DragValue::new(&mut self.sync_offset).speed(0.01).range(-600.0..=600.0).suffix(" s").fixed_decimals(2))
                    .on_hover_text(tr("Time in the audio where bar 1 starts", "Tempo no áudio em que o compasso 1 começa"))
                    .changed();
                ui.label(tr("audio tempo ×", "tempo do áudio ×"));
                sync_changed |= ui
                    .add(egui::DragValue::new(&mut self.tempo_ratio).speed(0.001).range(0.5..=2.0).fixed_decimals(3))
                    .on_hover_text(tr("Recording tempo divided by the tab's tempo", "Andamento da gravação dividido pelo andamento da tab"))
                    .changed();
                if ui
                    .button(tr("⏮ Play from audio start", "⏮ Ouvir do início do áudio"))
                    .on_hover_text(tr(
                        "Plays the audio from 0:00 so you can mark where bar 1 starts",
                        "Toca o áudio desde 0:00 para marcar onde o compasso 1 começa",
                    ))
                    .clicked()
                {
                    if !status.playing() {
                        self.record_run(settings);
                    }
                    self.player.seek_audio(0.0);
                    self.player.play();
                    self.was_playing = self.player.status().playing();
                }
                if ui
                    .button(tr("Bar 1 starts now", "Compasso 1 começa agora"))
                    .on_hover_text(tr(
                        "Click at the moment bar 1 starts in the recording",
                        "Clique no instante em que o compasso 1 começa na gravação",
                    ))
                    .clicked()
                {
                    self.sync_offset = status.audio_secs();
                    sync_changed = true;
                }
                if ui
                    .button(tr("Fit tempo here", "Ajustar andamento aqui"))
                    .on_hover_text(tr(
                        "With bar 1 already marked: click at the start of a later bar to correct the tempo difference",
                        "Com o compasso 1 já marcado: clique no início de um compasso mais adiante para corrigir a diferença de andamento",
                    ))
                    .clicked()
                {
                    let audio_now = status.audio_secs();
                    let score_now = status.score_secs();
                    // The bar boundary nearest to where the cursor is now.
                    let nearest = timeline
                        .occurrences
                        .iter()
                        .map(|o| o.start_secs)
                        .min_by(|a, b| (a - score_now).abs().total_cmp(&(b - score_now).abs()));
                    let elapsed_audio = audio_now - self.sync_offset;
                    if let Some(bar_start) = nearest
                        && bar_start > 1.0
                        && elapsed_audio > 1.0
                    {
                        self.tempo_ratio = (bar_start / elapsed_audio).clamp(0.5, 2.0);
                        sync_changed = true;
                    }
                }
                if ui.button(tr("Reset", "Zerar")).clicked() {
                    self.sync_offset = 0.0;
                    self.tempo_ratio = 1.0;
                    sync_changed = true;
                }
            });
        }
        if sync_changed {
            self.player.set_sync(self.active_sync());
            self.persist_tab_sync(settings);
        }
    }

    fn tab_area(&mut self, ui: &mut Ui) {
        let Some(tab) = &self.tab else { return };
        let Some(track) = tab.score.tracks.get(self.selected_track) else { return };
        // Rows above (combo boxes can't wrap) may have widened the page past
        // the window: lay the tab out for what's actually visible.
        let visible = ui.clip_rect().right() - ui.cursor().left();
        let width = ui.available_width().min(visible.max(200.0));
        let stale = match &self.layout {
            Some((t, w, view, _)) => *t != self.selected_track || (*w - width).abs() > 1.0 || *view != self.staff_view,
            None => true,
        };
        if stale {
            let layout = TabLayout::build(&tab.score, track, width, self.staff_view);
            self.layout = Some((self.selected_track, width, self.staff_view, layout));
        }
        let Some((_, _, _, layout)) = &self.layout else { return };

        let status = self.player.status();
        let score_secs = status.score_secs();
        let cursor = tab.timeline.occurrence_at(score_secs).map(|i| {
            let occ = &tab.timeline.occurrences[i];
            CursorPos { bar: occ.bar, tick: occ.secs_to_tick(score_secs.max(occ.start_secs)) }
        });
        let follow = self.follow_cursor && status.playing();
        let session = self.practice.as_ref().filter(|(path, index, _)| self.practice_on && path == &tab.path && *index == self.selected_track)
            .map(|(_, _, session)| session);
        let heat = session.filter(|_| self.show_heatmap).map(|s| {
            s.bar_results().into_iter().map(|(bar, (hit, judged))| (bar, hit as f32 / judged.max(1) as f32)).collect()
        });
        let overlay = TabOverlay {
            marks: session.map(PracticeSession::marks),
            timing_marks: session.map(PracticeSession::timing_marks),
            techniques: session.map(|s| &s.techniques.marked),
            bar_heat: heat.as_ref(),
            loop_bars: self.practice_loop.on.then_some(self.practice_loop.bars),
            edit_cell: None,
        };
        let response = tab_view(ui, &tab_key(&tab.path), &tab.score, track, layout, cursor, follow, overlay);
        let shift = ui.input(|i| i.modifiers.shift);
        if let Some(bar) = response.clicked_bar {
            if shift && self.practice_loop.on {
                let first = self.practice_loop.bars.0;
                self.loop_bars(first.min(bar), first.max(bar));
            } else if let Some(occ) = tab.timeline.closest_occurrence(bar, score_secs) {
                self.player.seek(tab.timeline.occurrences[occ].start_secs);
            }
        }
    }
}

#[cfg(test)]
#[path = "practice_input_tests.rs"]
mod practice_input_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_minutes_and_seconds() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(65.9), "1:05");
        assert_eq!(format_time(-3.0), "0:00");
    }

    #[test]
    fn solo_overrides_mute() {
        let mut panel = TabPlayerPanel::new(SongPlayer::new(), &AppSettings::default());
        panel.muted = vec![false, true, false];
        panel.soloed = vec![false, false, false];
        assert_eq!(panel.track_enabled(), vec![true, false, true]);
        panel.soloed = vec![false, true, false];
        assert_eq!(panel.track_enabled(), vec![false, true, false]);
    }

    #[test]
    fn practice_mode_and_tone_row_render_with_a_tab() {
        use crate::shared::tab::model::{MasterBar, ScoreTrack, TabBeat, TabNote, TrackBar};
        let beat = TabBeat {
            duration: 960,
            value: 4,
            notes: vec![TabNote { string: 6, fret: 0, velocity: 100, ..Default::default() }],
            ..Default::default()
        };
        let track = ScoreTrack {
            name: "Distortion Guitar".into(),
            program: 30,
            tuning: vec![64, 59, 55, 50, 45, 40],
            bars: vec![TrackBar { voices: vec![vec![beat]] }],
            ..Default::default()
        };
        let score = Score {
            initial_tempo: 120.0,
            bars: vec![MasterBar { numerator: 4, denominator: 4, ..Default::default() }],
            tracks: vec![track],
            ..Default::default()
        };
        let timeline = Timeline::build(&score);
        let mut panel = TabPlayerPanel::new(SongPlayer::new(), &AppSettings::default());
        panel.tab = Some(LoadedTab { path: PathBuf::from("/t/x.gp5"), score: Arc::new(score), timeline: Arc::new(timeline) });
        panel.muted = vec![false];
        panel.soloed = vec![false];
        panel.set_practice(true, &mut AppSettings::default());
        assert_eq!(panel.track_enabled(), vec![false], "practiced track is silent in the synth");
        panel.feed_input(&[0.0; 800], 0.01);
        assert_eq!(panel.practice.as_ref().map(|p| p.2.beat_count()), Some(1));

        let ctx = egui::Context::default();
        let mut settings = AppSettings::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(panel.ui(ui, &mut settings).is_none());
            });
        });
        panel.set_practice(false, &mut AppSettings::default());
        assert!(panel.practice.is_none());
        assert_eq!(panel.track_enabled(), vec![true], "the track plays again after practice");
    }

    #[test]
    fn practice_mute_follows_the_track_and_respects_the_users_choices() {
        use crate::shared::tab::model::{MasterBar, ScoreTrack, TabBeat, TabNote, TrackBar};
        let beat = TabBeat {
            duration: 960,
            value: 4,
            notes: vec![TabNote { string: 6, fret: 0, velocity: 100, ..Default::default() }],
            ..Default::default()
        };
        let track = |name: &str| ScoreTrack {
            name: name.into(),
            tuning: vec![64, 59, 55, 50, 45, 40],
            bars: vec![TrackBar { voices: vec![vec![beat.clone()]] }],
            ..Default::default()
        };
        let score = Score {
            initial_tempo: 120.0,
            bars: vec![MasterBar { numerator: 4, denominator: 4, ..Default::default() }],
            tracks: vec![track("Lead"), track("Rhythm"), track("Bass")],
            ..Default::default()
        };
        let timeline = Timeline::build(&score);
        let mut panel = TabPlayerPanel::new(SongPlayer::new(), &AppSettings::default());
        panel.tab = Some(LoadedTab { path: PathBuf::from("/t/y.gp5"), score: Arc::new(score), timeline: Arc::new(timeline) });
        // The user muted the bass themselves.
        panel.muted = vec![false, false, true];
        panel.soloed = vec![false; 3];
        panel.selected_track = 0;
        let mut settings = AppSettings::default();
        panel.set_practice(true, &mut settings);
        assert_eq!(panel.track_enabled(), vec![false, true, false]);
        // Practicing another track silences that one instead.
        panel.selected_track = 1;
        panel.feed_input(&[0.0; 800], 0.01);
        assert_eq!(panel.track_enabled(), vec![true, false, false]);
        // Even when it's on solo.
        panel.soloed = vec![false, true, false];
        assert_eq!(panel.track_enabled(), vec![false, false, false]);
        panel.soloed = vec![false; 3];
        // The user can ask to hear it anyway.
        panel.hear_practiced = true;
        assert_eq!(panel.track_enabled(), vec![true, true, false]);
        panel.hear_practiced = false;
        panel.set_practice(false, &mut settings);
        assert_eq!(panel.muted, vec![false, false, true], "the user's own mute stays");
        assert_eq!(panel.track_enabled(), vec![true, true, false]);
        // A percussion track with no attacks still isn't silenced.
        if let Some(tab) = &mut panel.tab {
            let mut score = (*tab.score).clone();
            score.tracks[1].percussion = true;
            score.tracks[1].bars.clear();
            tab.timeline = Arc::new(Timeline::build(&score));
            tab.score = Arc::new(score);
        }
        panel.set_practice(true, &mut settings);
        assert_eq!(panel.track_enabled(), vec![true, true, false]);
    }

    #[test]
    fn transcribed_tabs_open_with_their_recording_in_sync() {
        use crate::shared::tab::model::{MasterBar, ScoreTrack, TabBeat, TabNote, TrackBar};
        use crate::shared::tab::repository::{save, SourceAudio, TabMetadata};
        let dir = std::env::temp_dir().join(format!("gva_tab_sidecar_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("song.wav");
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut writer = hound::WavWriter::create(&wav, spec).unwrap();
        for _ in 0..8000 * 6 {
            writer.write_sample(0i16).unwrap();
        }
        writer.finalize().unwrap();
        let beat = TabBeat {
            duration: 3840,
            value: 1,
            notes: vec![TabNote { string: 6, fret: 0, velocity: 90, ..Default::default() }],
            ..Default::default()
        };
        let score = Score {
            initial_tempo: 120.0,
            bars: vec![MasterBar { numerator: 4, denominator: 4, ..Default::default() }; 2],
            tracks: vec![ScoreTrack {
                tuning: vec![64, 59, 55, 50, 45, 40],
                bars: vec![TrackBar { voices: vec![vec![beat]] }, TrackBar::default()],
                ..Default::default()
            }],
            ..Default::default()
        };
        let meta = TabMetadata {
            title: "Song".into(),
            source: SourceAudio { path: Some(wav.clone()), sha256: "h".into(), ..Default::default() },
            bar_audio_secs: vec![0.5, 2.6, 4.7],
            ..Default::default()
        };
        let tab_path = save(&dir.join("repo"), &score, &meta).unwrap();

        let mut settings = AppSettings::default();
        let mut panel = TabPlayerPanel::new(SongPlayer::new(), &settings);
        panel.open_tab(tab_path);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while (panel.tab.is_none() || panel.backing.is_none()) && std::time::Instant::now() < deadline {
            panel.poll_background(&mut settings);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(panel.backing.is_some(), "recording loaded");
        match panel.active_sync() {
            SyncMap::Points(points) => {
                assert_eq!(points.len(), 3);
                assert!((points[1].0 - 2.0).abs() < 1e-9 && (points[1].1 - 2.6).abs() < 1e-9);
            }
            other => panic!("expected bar sync, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    pub(super) fn four_bar_score() -> Score {
        use crate::shared::tab::model::{MasterBar, ScoreTrack, TabBeat, TabNote, TrackBar};
        let beat = TabBeat {
            duration: 3840,
            value: 1,
            notes: vec![TabNote { string: 5, fret: 2, velocity: 100, ..Default::default() }],
            ..Default::default()
        };
        Score {
            initial_tempo: 120.0,
            bars: vec![MasterBar { numerator: 4, denominator: 4, ..Default::default() }; 4],
            tracks: vec![ScoreTrack {
                name: "Guitar".into(),
                tuning: vec![64, 59, 55, 50, 45, 38],
                bars: vec![TrackBar { voices: vec![vec![beat]] }; 4],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn loaded_tab(path: &str, score: Score) -> LoadedTab {
        let timeline = Arc::new(Timeline::build(&score));
        LoadedTab { path: path.into(), score: Arc::new(score), timeline }
    }

    #[test]
    fn disconnected_loaders_release_the_spinner_and_failed_stems_revert_to_synth() {
        let (tx, rx) = bounded::<Result<u8, String>>(1);
        let mut pending = Some(rx);
        assert!(poll(&mut pending).is_none() && pending.is_some());
        drop(tx);
        assert!(matches!(poll(&mut pending), Some(Err(_))) && pending.is_none());

        let mut panel = TabPlayerPanel::new(SongPlayer::new(), &AppSettings::default());
        let (tx, rx) = bounded(1);
        panel.use_track_audio = vec![true];
        panel.loading_track_audio.push((0, rx));
        drop(tx);
        panel.poll_track_jobs();
        assert!(panel.loading_track_audio.is_empty() && !panel.use_track_audio[0]);
        assert!(panel.message.is_some_and(|(_, error, _)| error));
    }

    #[test]
    fn close_releases_media_and_disconnects_tab_workers() {
        let mut settings = AppSettings::default();
        let player = SongPlayer::new();
        let mut panel = TabPlayerPanel::new(player.clone(), &settings);
        let tab = loaded_tab("closing.gp5", four_bar_score());
        let timeline = Arc::downgrade(&tab.timeline);
        panel.on_tab_loaded(tab, &mut settings);
        let audio = Arc::new(DecodedAudio { samples: vec![0.25; 100], sample_rate: 1000 });
        let weak_audio = Arc::downgrade(&audio);
        player.set_track_audio(0, Some(audio.clone()));
        // Another decoded stem already in the worker's result channel.
        let (stem, rx) = bounded(1);
        stem.send(Ok(audio)).unwrap();
        drop(stem);
        panel.loading_track_audio.push((0, rx));
        let (worker, result) = bounded(1);
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        panel.separating = Some(SeparateJob { tab: "closing.gp5".into(), result, progress: Arc::default(), cancel: cancel.clone() });
        player.play_with_count_in(2, 0.5);

        panel.close_tab(&mut settings);
        assert!(timeline.upgrade().is_none() && weak_audio.upgrade().is_none());
        assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
        assert!(worker.try_send(Err("late separation error".into())).is_err());
        player.play();
        assert!(!player.status().playing() && !player.status().counting_in());
    }

    #[test]
    fn replacing_a_practiced_tab_logs_the_run_against_the_old_tab() {
        let mut settings = AppSettings::default();
        let player = SongPlayer::new();
        player.set_output_rate(8000);
        let mut panel = TabPlayerPanel::new(player.clone(), &settings);
        let mut score = four_bar_score();
        // Two notes per bar meet the history's eight-note minimum in one run.
        for bar in &mut score.tracks[0].bars {
            bar.voices[0][0].notes.push(crate::shared::tab::model::TabNote { string: 4, velocity: 100, ..Default::default() });
        }
        panel.on_tab_loaded(loaded_tab("practice.gp5", score), &mut settings);
        panel.set_practice(true, &mut settings);
        player.play();
        for _ in 0..8 {
            let mut samples = [0.0; 8000];
            player.try_render(&mut samples);
            panel.feed_input(&samples, 0.0);
        }
        player.pause(); // The old run can end before the next Tabs frame observes it.
        panel.on_tab_loaded(loaded_tab("next.gp5", four_bar_score()), &mut settings);
        assert_eq!(settings.practice_log["practice.gp5"].runs, 1);
        assert!(!settings.practice_log.contains_key("next.gp5"));
        assert!(!panel.was_playing && panel.practice.is_none());
    }

    #[test]
    fn incompatible_backing_silences_loaded_and_pending_stems() {
        let mut settings = AppSettings::default();
        let player = SongPlayer::new();
        player.set_output_rate(1000);
        let mut panel = TabPlayerPanel::new(player.clone(), &settings);
        panel.soundfont_search = None;
        let mut score = four_bar_score();
        score.tracks.push(score.tracks[0].clone());
        panel.on_tab_loaded(loaded_tab("stems.gp5", score), &mut settings);
        panel.track_files.fill(Some("stem.flac".into()));
        panel.use_track_audio.fill(true);
        let clip = |v| Arc::new(DecodedAudio { samples: vec![v; 1000], sample_rate: 1000 });
        player.set_track_audio(0, Some(clip(0.25)));
        panel.track_audio_ready[0] = true;
        let (stem, rx) = bounded(1);
        panel.loading_track_audio.push((1, rx));
        panel.sync_tracks();
        player.play();
        let render = || { let mut buf = [0.0; 16]; player.try_render(&mut buf); buf };
        assert_eq!(render(), [0.25; 16]);

        let (mix, rx) = bounded(1);
        panel.start_loading_backing(BackingSource::File("other.wav".into()), rx);
        assert_eq!(render(), [0.0; 16], "silenced at request time");
        stem.send(Ok(clip(0.25))).unwrap();
        panel.poll_track_jobs();
        panel.sync_tracks();
        assert_eq!(render(), [0.0; 16], "a late stem cannot start during decode");
        mix.send(Err("decode failed".into())).unwrap();
        panel.poll_background(&mut settings);
        assert_eq!(render(), [0.5; 16], "the original stems remain usable after failure");
        let (mix, rx) = bounded(1);
        panel.start_loading_backing(BackingSource::File("other.wav".into()), rx);
        mix.send(Ok(clip(0.75))).unwrap();
        panel.poll_background(&mut settings);
        assert_eq!(render(), [0.75; 16], "only the new recording plays");
    }

    #[test]
    fn loop_ranges_cover_whole_bars_and_hardest_bars_sort_by_accuracy() {
        let timeline = Timeline::build(&four_bar_score());
        // 120 bpm 4/4: 2 s per bar.
        assert_eq!(loop_secs(&timeline, (1, 2), 0.0), Some((2.0, 6.0)));
        assert_eq!(loop_secs(&timeline, (2, 1), 0.0), Some((2.0, 6.0)), "order doesn't matter");
        assert_eq!(loop_secs(&timeline, (9, 9), 0.0), None);
        let results = std::collections::BTreeMap::from([(0, (9, 10)), (1, (2, 4)), (2, (1, 1)), (3, (0, 3))]);
        assert_eq!(hardest_bars(&results, 2), vec![(3, 0.0), (1, 0.5), (0, 0.9)]);
    }

    #[test]
    fn loop_and_trainer_drive_the_player() {
        let score = four_bar_score();
        let timeline = Timeline::build(&score);
        let player = SongPlayer::new();
        player.set_output_rate(1000);
        player.set_song(Arc::new(Timeline::build(&score)), Vec::new(), 1);
        let mut panel = TabPlayerPanel::new(player.clone(), &AppSettings::default());
        panel.tab = Some(LoadedTab { path: PathBuf::from("/t/l.gp5"), score: Arc::new(score), timeline: Arc::new(timeline) });
        panel.muted = vec![false];
        panel.soloed = vec![false];
        assert_eq!(panel.selected_tuning().and_then(|t| Tuning::from_tab(&t)).map(|t| t.name), Some("Drop D".into()));
        panel.loop_bars(1, 1);
        assert!((player.status().score_secs() - 2.0).abs() < 1e-9);
        panel.practice_loop.trainer = true;
        panel.speed = 0.6;
        player.set_speed(0.6);
        player.play();
        let mut buf = vec![0.0; 1000];
        for _ in 0..4 {
            player.try_render(&mut buf);
        }
        panel.on_loop_passes();
        assert!(panel.speed > 0.6, "a pass without practice mode counts as good");
        assert_eq!(panel.practice_loop.good_passes, 1);
        panel.count_in_bars = 1;
        assert_eq!(panel.count_in_beats(), 4);
        let beat = panel.count_in_beat_secs();
        assert!((beat - 0.5 / panel.speed as f64).abs() < 1e-6, "{beat}");

        let ctx = egui::Context::default();
        let mut settings = AppSettings::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                panel.ui(ui, &mut settings);
            });
        });
    }

    #[test]
    fn extension_matching_is_case_insensitive() {
        assert!(has_extension(Path::new("/a/Song.GP5"), SUPPORTED_EXTENSIONS));
        assert!(!has_extension(Path::new("/a/song.txt"), SUPPORTED_EXTENSIONS));
    }
}
