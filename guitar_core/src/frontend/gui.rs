//! The app shell: a top bar (preset switcher, level meters, master volume,
//! mute, recorder, metronome), page navigation (a rail on the left on wide
//! windows, a bottom bar on narrow ones such as phones) and the pages.
//!
//! `AudioApp` owns the UI-side copy of the pedal chain; every change is sent
//! whole to the audio thread through `pedal_tx` (see `backend::capture`).

mod midi_control;
use midi_control::MidiRig;
mod setup;
use crate::frontend::ui::onboarding::Onboarding;

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam::channel::{Receiver, Sender};
use eframe::egui::{self, Key, Modifiers, RichText, vec2};

use crate::{
    backend::{
        capture::AudioSetup,
        controls::{AudioControls, RecordSource, db_to_gain},
        midi::MidiInputManager,
        pedals::{cabinet, nam},
        recorder::{Recorder, recordings_dir},
    },
    frontend::{
        devices::DeviceManager,
        lib::latency::LatencyProbe,
        lib::tunings::Tuning,
        style::{self, AppliedStyle, Palette},
        ui::analyzer::AnalyzerPage,
        ui::metronome::MetronomePanel,
        ui::pedalboard::PedalboardPage,
        ui::pedals::looper_cycle,
        ui::presets::{
            LoadedPreset, PresetFileEvent, PresetKind, PresetPanel, kind_badge, load_preset_ref, preset_order,
            preset_ref_name, step_preset,
        },
        ui::settings_page::{SettingsPage, shortcuts_grid},
        ui::spotify::{SpotifyAction, SpotifyPanel},
        ui::tab_player::{TabPlayerPanel, TabToneChoice},
        ui::tone3000::{LoadedTone, Tone3000Panel, ToneTarget},
        ui::tuner::{TAB_TUNING, TunerPanel},
        ui::widgets::{MeterState, level_meter},
    },
    shared::{
        pedals::{CabinetParams, NamParams, PedalDescription, PedalInstance},
        preset,
        i18n::{self, LanguagePref, tr},
        settings::{AppSettings, PresetRef, save_settings},
    },
    trf,
};

/// Guitar samples kept for the tuner, analyzer and oscilloscope (~85 ms).
const SAMPLE_WINDOW: usize = 4096;

/// Page width from which the tuner and the metronome sit side by side.
const TUNER_SIDE_BY_SIDE_WIDTH: f32 = 1000.0;

/// Capacity of the `audio_rx` channel the entry points create. The audio
/// thread drops samples when it's full, so it holds about a second: tab
/// practice mode needs a gap-free signal, and a UI frame can be late.
pub const VISUALIZER_CHANNEL_SAMPLES: usize = 48_000;

/// The pages of the app, in navigation order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Pedalboard,
    Presets,
    Tuner,
    Tabs,
    Spotify,
    Analyzer,
    Settings,
}

impl Page {
    pub const ALL: [Page; 7] =
        [Page::Pedalboard, Page::Presets, Page::Tuner, Page::Tabs, Page::Spotify, Page::Analyzer, Page::Settings];

    pub fn icon(self) -> &'static str {
        match self {
            Page::Pedalboard => "🎸",
            Page::Presets => "📚",
            Page::Tuner => "🎵",
            Page::Tabs => "🎼",
            Page::Spotify => "🎧",
            Page::Analyzer => "📈",
            Page::Settings => "⚙",
        }
    }

    /// The page's name in the settings file (`UiPrefs::last_page`); never
    /// translated.
    pub fn key(self) -> &'static str {
        match self {
            Page::Pedalboard => "Pedals",
            Page::Presets => "Presets",
            Page::Tuner => "Tuner",
            Page::Tabs => "Tabs",
            Page::Spotify => "Spotify",
            Page::Analyzer => "Analyzer",
            Page::Settings => "Settings",
        }
    }

    pub fn from_key(key: &str) -> Option<Page> {
        Page::ALL.into_iter().find(|p| p.key() == key)
    }

    /// The name shown in the navigation, in the UI language.
    pub fn label(self) -> &'static str {
        match self {
            Page::Pedalboard => tr("Pedals", "Pedais"),
            Page::Presets => "Presets",
            Page::Tuner => tr("Tuner", "Afinador"),
            Page::Tabs => "Tabs",
            Page::Spotify => "Spotify",
            Page::Analyzer => tr("Analyzer", "Analisador"),
            Page::Settings => tr("Settings", "Ajustes"),
        }
    }
}

/// One navigation entry: the page's icon above its name, both centered.
/// `bottom` is the phone bottom bar (accent text and a line on top for the
/// current page); otherwise the rail (an accent-filled tile).
fn nav_item(ui: &mut egui::Ui, page: Page, selected: bool, size: egui::Vec2, bottom: bool) -> egui::Response {
    let palette = Palette::of(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, page.label()));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let color = match (selected, bottom) {
            (true, false) => palette.on_accent,
            (true, true) => palette.accent,
            (false, _) if response.hovered() => palette.text,
            (false, false) => palette.text,
            (false, true) => palette.text_dim,
        };
        if selected && !bottom {
            painter.rect_filled(rect, egui::CornerRadius::same(6), palette.accent);
        } else if response.hovered() && !bottom {
            painter.rect_filled(rect, egui::CornerRadius::same(6), ui.visuals().widgets.hovered.weak_bg_fill);
        }
        if selected && bottom {
            let line = egui::Rect::from_min_size(rect.center_top() - vec2(14.0, 0.0), vec2(28.0, 3.0));
            painter.rect_filled(line, egui::CornerRadius::same(1), palette.accent);
        }
        let (icon_size, label_size) = if bottom { (18.0, 10.5) } else { (20.0, 12.0) };
        let middle = rect.center().y;
        painter.text(
            egui::pos2(rect.center().x, middle - label_size * 0.45),
            egui::Align2::CENTER_BOTTOM,
            page.icon(),
            egui::FontId::proportional(icon_size),
            color,
        );
        painter.text(
            egui::pos2(rect.center().x, middle + label_size * 0.35),
            egui::Align2::CENTER_TOP,
            page.label(),
            egui::FontId::proportional(label_size),
            color,
        );
        style::focus_ring(ui, &response, if selected && !bottom { palette.on_accent } else { palette.accent });
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(page.label())
}

/// Prepares file-backed pedals before publishing a UI chain, including a
/// restored preset. Unchanged paths (including invalid ones) are cache hits.
fn preload_pedal_files(chain: &[PedalInstance]) -> Option<String> {
    let mut models = Vec::new();
    let mut irs = Vec::new();
    for pedal in chain {
        match &pedal.description {
            PedalDescription::Nam(params) => models.extend(params.model_path.as_deref()),
            PedalDescription::Cabinet(params) => irs.extend(params.ir_path.as_deref()),
            _ => {}
        }
    }
    for path in &models {
        let _ = nam::preload(path);
    }
    nam::retain_only(&models);
    cabinet::preload(&irs)
}

/// Puts a tone downloaded from TONE3000 into the pedal that asked for it.
/// If that pedal was deleted or replaced meanwhile, appends a new pedal
/// instead so the download isn't lost.
fn apply_loaded_tone(chain: &mut Vec<PedalInstance>, loaded: LoadedTone) -> Result<(), String> {
    match loaded.target {
        // The download worker already reloaded this path; normally a cache hit.
        ToneTarget::Nam => {
            nam::preload(&loaded.path)?;
        }
        ToneTarget::Ir => {
            let path = std::path::Path::new(&loaded.path);
            cabinet::select_ir(path).map_err(|e| e.message(path))?;
        }
    }
    let target_pedal = chain.get_mut(loaded.pedal_index).map(|p| &mut p.description);
    match (target_pedal, loaded.target) {
        (Some(PedalDescription::Nam(params)), ToneTarget::Nam) => {
            params.model_path = Some(loaded.path);
            params.source = Some(loaded.source);
        }
        (Some(PedalDescription::Cabinet(params)), ToneTarget::Ir) => {
            params.ir_path = Some(loaded.path);
            params.source = Some(loaded.source);
        }
        (_, ToneTarget::Nam) => chain.push(PedalInstance::new(PedalDescription::Nam(NamParams {
            model_path: Some(loaded.path),
            source: Some(loaded.source),
            ..Default::default()
        }))),
        (_, ToneTarget::Ir) => chain.push(PedalInstance::new(PedalDescription::Cabinet(CabinetParams {
            ir_path: Some(loaded.path),
            source: Some(loaded.source),
            ..Default::default()
        }))),
    }
    Ok(())
}

/// The preset the chain was last loaded from, to show its name and whether
/// the chain was edited since.
struct CurrentPreset {
    preset_ref: PresetRef,
    name: String,
    pedals: Vec<PedalInstance>,
    kind: PresetKind,
}

struct Toast {
    text: String,
    error: bool,
    until: Instant,
}

impl Toast {
    fn new(text: String, error: bool) -> Self {
        Self { text, error, until: Instant::now() + Duration::from_secs(3) }
    }
}

pub struct AudioApp {
    pub audio_rx: Receiver<i16>,
    /// Reused UI-side staging for the isolated pre-pedal practice tap.
    dry_practice: Vec<f32>,
    pub pedal_tx: Sender<Vec<PedalInstance>>,
    /// When samples last reached the live tuner/analyzer window.
    last_samples: Option<Instant>,
    buffer: VecDeque<f64>,
    pedal_chain: Vec<PedalInstance>,
    devices: DeviceManager,
    controls: Arc<AudioControls>,
    recorder: Recorder,
    midi: MidiInputManager,
    midi_rig: MidiRig,
    preset_panel: PresetPanel,
    metronome_panel: MetronomePanel,
    tone3000_panel: Tone3000Panel,
    tuner: TunerPanel,
    analyzer: AnalyzerPage,
    pedalboard: PedalboardPage,
    settings_page: SettingsPage,
    onboarding: Onboarding,
    tab_panel: TabPlayerPanel,
    spotify_panel: SpotifyPanel,
    page: Page,
    current_preset: Option<CurrentPreset>,
    user_muted: bool,
    in_meter: MeterState,
    out_meter: MeterState,
    toast: Option<Toast>,
    show_shortcuts: bool,
    applied_style: Option<AppliedStyle>,
    /// Language choice last applied with `i18n::set_language`.
    applied_language: LanguagePref,
    /// Analysis samples drained since launch (see `lib::latency`).
    received_total: u64,
    latency_probe: LatencyProbe,
    /// Warned about input clipping (once per launch).
    warned_clipping: bool,
    /// Window title last sent, so it's only updated on change.
    title: String,
    /// Page last persisted.
    saved_page: Option<Page>,
    /// Settings changed by a slider or field being dragged/typed: saved once
    /// they've been still for a moment instead of on every frame.
    save_due: Option<Instant>,
    settings: AppSettings,
}

impl AudioApp {
    /// Both app entry points restore the same devices and buffer. Keep the host's
    /// diagnostic in the UI, not only in a terminal the player may never see.
    pub fn start(settings: AppSettings) -> Self {
        Self::start_with(settings, crate::backend::capture::start_audio_processing_with_devices)
    }

    fn start_with(
        settings: AppSettings,
        open: impl FnOnce(Sender<i16>, Option<&str>, Option<&str>, u32) -> Result<AudioSetup, Box<dyn std::error::Error>>,
    ) -> Self {
        i18n::set_language(settings.ui.language.resolve());
        let (tx, rx) = crossbeam::channel::bounded(VISUALIZER_CHANNEL_SAMPLES);
        let frames = settings.audio_buffer_frames();
        match open(tx.clone(), settings.input_device.as_deref(), settings.output_device.as_deref(), frames) {
            Ok(setup) => Self::new(rx, setup, settings),
            Err(reason) => {
                let mut app = Self::new(rx, AudioSetup::without_audio(tx), settings);
                app.devices.error = Some(trf!(
                    "Couldn't start audio: {reason}. Check the devices in Audio settings and press Retry.",
                    "Não foi possível iniciar o áudio: {reason}. Confira os dispositivos nos ajustes de áudio e clique em Tentar de novo."
                ));
                app
            }
        }
    }

    pub fn new(audio_rx: Receiver<i16>, mut setup: AudioSetup, settings: AppSettings) -> Self {
        i18n::set_language(settings.ui.language.resolve());
        let devices = DeviceManager::new(&mut setup, &settings);
        let controls = setup.controls.clone();
        controls.set_input_gain(db_to_gain(settings.ui.input_gain_db));
        controls.set_output_volume(db_to_gain(settings.ui.output_volume_db));
        controls.set_analysis_dry(settings.ui.analysis_dry);

        // Restore the last-loaded preset, if any -- best-effort, silently
        // starting with an empty chain if it's gone missing.
        let current_preset = settings.last_preset.as_ref().and_then(|r| {
            load_preset_ref(r).map(|p| CurrentPreset {
                preset_ref: r.clone(),
                kind: PresetKind::of(r, &p),
                name: p.name,
                pedals: p.pedals,
            })
        });
        let initial_pedal_chain = current_preset.as_ref().map(|c| c.pedals.clone()).unwrap_or_default();
        let ir_warning = if !initial_pedal_chain.is_empty() {
            let warning = preload_pedal_files(&initial_pedal_chain);
            devices.send_chain(&setup.pedal_tx, &initial_pedal_chain);
            warning
        } else {
            None
        };

        let mut metronome_panel =
            MetronomePanel::new(setup.metronome_running.clone(), setup.metronome_bpm.clone(), controls.clone());
        metronome_panel.apply_prefs(&settings.ui);

        let mut midi = MidiInputManager::new();
        if let Some(port) = &settings.ui.midi.input_port {
            let _ = midi.connect(port);
        }

        let mut preset_panel = PresetPanel::new();
        if let Some(current) = &current_preset {
            preset_panel.prefill_from(&current.preset_ref);
        }

        Self {
            audio_rx,
            dry_practice: Vec::new(),
            pedal_tx: setup.pedal_tx.clone(),
            buffer: VecDeque::with_capacity(SAMPLE_WINDOW),
            pedal_chain: initial_pedal_chain,
            recorder: Recorder::new(setup.record_rx.clone(), controls.clone()),
            controls,
            midi,
            midi_rig: MidiRig::default(),
            preset_panel,
            metronome_panel,
            tone3000_panel: Tone3000Panel::new(),
            tuner: TunerPanel::new(),
            analyzer: AnalyzerPage::new(),
            pedalboard: PedalboardPage::default(),
            settings_page: SettingsPage::new(setup.song_player.clone()),
            onboarding: Onboarding::new(&settings),
            tab_panel: TabPlayerPanel::new(setup.song_player.clone(), &settings),
            spotify_panel: SpotifyPanel::new(),
            page: settings
                .ui
                .last_page
                .as_deref()
                .and_then(Page::from_key)
                .unwrap_or(if settings.last_tab.is_some() { Page::Tabs } else { Page::Pedalboard }),
            current_preset,
            user_muted: false,
            in_meter: MeterState::default(),
            out_meter: MeterState::default(),
            toast: ir_warning.map(|warning| Toast::new(warning, true)),
            show_shortcuts: false,
            applied_style: None,
            applied_language: settings.ui.language,
            last_samples: None,
            received_total: 0,
            latency_probe: LatencyProbe::new(crate::shared::config::GLOBAL_CONFIG.sample_rate as f64),
            warned_clipping: false,
            title: String::new(),
            saved_page: None,
            save_due: None,
            devices,
            settings,
        }
    }

    /// Shows `page` (e.g. to open the app on a given page).
    pub fn set_page(&mut self, page: Page) {
        self.page = page;
    }

    /// Hides the "no audio device" banner, for offscreen renders that drive
    /// the audio themselves (`backend::capture::OfflineOutput`).
    pub fn clear_device_error(&mut self) {
        self.devices.error = None;
    }

    /// Opens a seeded Spotify scene for offscreen snapshots.
    pub fn show_spotify_snapshot(&mut self, scene: &str) {
        self.spotify_panel.seed_snapshot(scene, self.settings.tab_library_dir.as_deref());
        self.page = Page::Spotify;
    }

    /// Opens the Tabs page's transcription form, as the Spotify page does
    /// (for offscreen renders, where the file dialog can't open).
    pub fn show_transcription_form(&mut self, title: &str, artist: &str) {
        self.tab_panel.start_transcription_for(title.into(), artist.into(), None, None);
        self.page = Page::Tabs;
    }

    /// Saves the settings soon (debounced, for continuous controls).
    fn save_soon(&mut self) {
        self.save_due = Some(Instant::now() + Duration::from_millis(600));
    }

    fn flush_pending_settings(&mut self) {
        if self.save_due.is_some_and(|due| Instant::now() >= due) {
            self.save_due = None;
            save_settings(&self.settings);
        }
    }

    fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.toast = Some(Toast::new(text.into(), error));
    }

    /// Replaces the chain with a preset, as an undoable edit.
    fn load_preset(&mut self, loaded: LoadedPreset) {
        self.midi_before_preset();
        self.pedal_chain = loaded.pedals.clone();
        self.sync_midi_effects();
        self.preset_panel.prefill_from(&loaded.preset_ref);
        self.toast(format!("Preset: {}", loaded.name), false);
        self.settings.last_preset = Some(loaded.preset_ref.clone());
        save_settings(&self.settings);
        self.current_preset = Some(CurrentPreset {
            preset_ref: loaded.preset_ref,
            name: loaded.name,
            pedals: loaded.pedals,
            kind: loaded.kind,
        });
    }

    /// A file rig is an undoable live edit, never a preset to overwrite on Ctrl+S.
    fn apply_tab_tone(&mut self, choice: TabToneChoice) {
        match choice {
            TabToneChoice::Preset(preset_ref) => self.load_preset_ref(preset_ref),
            TabToneChoice::File(preset) => {
                self.preset_panel.prefill_save_form(&preset, PresetKind::Own);
                self.pedal_chain = preset.pedals;
                self.current_preset = None;
                self.settings.last_preset = None;
                self.save_soon();
            }
        }
    }

    fn load_preset_ref(&mut self, preset_ref: PresetRef) {
        match load_preset_ref(&preset_ref) {
            Some(p) => self.load_preset(LoadedPreset::new(p, preset_ref)),
            None => self.toast(trf!("Preset not found: {}", "Preset não encontrado: {}", preset_ref_name(&preset_ref)), true),
        }
    }

    fn step_preset(&mut self, step: isize) {
        let order = preset_order(&self.settings.ui, self.preset_panel.user_presets());
        if let Some(next) = step_preset(&order, self.current_preset.as_ref().map(|c| &c.preset_ref), step) {
            self.load_preset_ref(next);
        }
    }

    /// Keeps the current preset pointing at the right file after the
    /// Presets page saved, renamed or deleted one.
    fn on_preset_file_event(&mut self, event: PresetFileEvent) {
        match event {
            PresetFileEvent::Saved(path, name) => {
                self.current_preset = Some(CurrentPreset {
                    preset_ref: PresetRef::User(path),
                    name,
                    pedals: self.pedal_chain.clone(),
                    kind: PresetKind::Own,
                });
            }
            PresetFileEvent::Renamed { from, to, name } => {
                if let Some(current) = &mut self.current_preset
                    && current.preset_ref == PresetRef::User(from)
                {
                    current.preset_ref = PresetRef::User(to);
                    current.name = name;
                }
            }
            PresetFileEvent::Deleted(path) => {
                if self.current_preset.as_ref().is_some_and(|c| c.preset_ref == PresetRef::User(path.clone())) {
                    self.current_preset = None;
                }
            }
        }
        self.settings.last_preset = self.current_preset.as_ref().map(|c| c.preset_ref.clone());
    }

    fn preset_dirty(&self) -> bool {
        self.current_preset.as_ref().is_some_and(|c| c.pedals != self.pedal_chain)
    }

    /// Ctrl+S: overwrite the loaded preset when it's one of the user's own,
    /// else (factory, estimated tone, none) ask for a name for a new one.
    fn save_current_preset(&mut self) {
        if let Some(CurrentPreset { preset_ref: PresetRef::User(path), kind: PresetKind::Own, .. }) = &self.current_preset {
            let path = path.clone();
            match preset::load_from_file(&path) {
                Ok(mut existing) => {
                    existing.pedals = self.pedal_chain.clone();
                    match preset::save_to_file(&existing, &path) {
                        Ok(()) => {
                            if let Some(current) = &mut self.current_preset {
                                current.pedals = self.pedal_chain.clone();
                            }
                            self.preset_panel.refresh();
                            self.toast(trf!("Saved \"{}\"", "\"{}\" salvo", existing.name), false);
                        }
                        Err(e) => self.toast(trf!("Save failed: {e}", "Falha ao salvar: {e}"), true),
                    }
                }
                Err(e) => self.toast(trf!("Save failed: {e}", "Falha ao salvar: {e}"), true),
            }
        } else {
            self.page = Page::Presets;
            self.preset_panel.open_save_form();
            self.toast(tr("Name the preset and press Save", "Dê um nome ao preset e clique em Salvar"), false);
        }
    }

    fn set_muted(&mut self, muted: bool) {
        self.user_muted = muted;
        self.toast(if muted { tr("Output muted (M)", "Saída muda (M)") } else { tr("Output on", "Saída ligada") }, false);
    }

    fn apply_levels(&self) {
        self.controls.set_input_gain(db_to_gain(self.settings.ui.input_gain_db));
        self.controls.set_output_volume(db_to_gain(self.settings.ui.output_volume_db));
    }

    /// True if an interrupted take has a recovery notice to show on this frame.
    fn poll_devices(&mut self) -> bool {
        if self.devices.poll() && let Some(Err(error)) = self.recorder.interrupt_device() {
            self.toast(error, true);
            self.settings_page.invalidate_recordings();
            return true;
        }
        false
    }

    fn toggle_recording(&mut self) {
        if self.recorder.is_recording() {
            let overflow = self.recorder.overflowed();
            match self.recorder.stop() {
                Some(Ok(path)) => {
                    let name = path.strip_prefix(recordings_dir().unwrap_or_default()).unwrap_or(&path).display();
                    if overflow {
                        self.toast(trf!("Buffer full. Saved audio up to the dropout: {name}", "Buffer cheio. Áudio salvo até a falha: {name}"), true);
                    } else {
                        self.toast(trf!("Saved {name} · Settings > Recordings", "Gravação salva: {name} · Ajustes > Gravações"), false);
                    }
                }
                Some(Err(e)) => self.toast(trf!("Recording failed: {e}", "Falha na gravação: {e}"), true),
                None => {}
            }
            self.settings_page.invalidate_recordings();
            return;
        }
        if self.settings_page.recordings.busy() {
            self.toast(tr("Wait for the take library to finish before recording.", "Aguarde a tarefa da biblioteca terminar antes de gravar."), true);
            return;
        }
        if !self.devices.status().is_running() {
            self.toast(tr("Audio isn't running: nothing to record", "O áudio está parado: não há o que gravar"), true);
            return;
        }
        let Some(dir) = recordings_dir() else {
            self.toast(tr("No folder to save recordings in", "Não há pasta para salvar as gravações"), true);
            return;
        };
        let source = if self.settings.ui.record_mix { RecordSource::Mix } else { RecordSource::Guitar };
        self.settings_page.recordings.stop_preview(); // don't print a pending library audition into the mix
        match self.recorder.start(&dir, source, self.devices.output_rate()) {
            Ok(_) => self.toast(tr("Recording… (Ctrl+R or ⏹ to stop)", "Gravando… (Ctrl+R ou ⏹ para parar)"), false),
            Err(e) => self.toast(e, true),
        }
    }

    /// Files dropped on the window outside the Tabs page (which handles its
    /// own): presets load, `.nam` captures become NAM pedals, `.wav` files
    /// cabinet IRs. Returns whether the chain changed.
    fn handle_dropped_files(&mut self, ctx: &egui::Context) -> bool {
        if self.page == Page::Tabs {
            return false;
        }
        let dropped: Vec<std::path::PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        let mut changed = false;
        for path in dropped {
            let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
            let before = self.pedal_chain.clone();
            match ext.as_str() {
                "json" => match preset::load_from_file(&path) {
                    Ok(p) => {
                        self.load_preset(LoadedPreset::new(p, PresetRef::User(path)));
                        changed = true;
                    }
                    Err(e) => self.toast(trf!("Not a preset: {e}", "Não é um preset: {e}"), true),
                },
                "nam" => {
                    let mut params = NamParams::default();
                    match nam::replace_model(&mut params, &path) {
                        Ok(()) => {
                            self.pedal_chain.push(PedalInstance::new(PedalDescription::Nam(params)));
                            self.toast(tr("Added a NAM Model pedal", "Pedal NAM Model adicionado"), false);
                        }
                        Err(error) => self.toast(error, true),
                    }
                }
                "wav" => match cabinet::select_ir(&path) {
                    Ok(file) => {
                        self.pedal_chain.push(PedalInstance::new(PedalDescription::Cabinet(CabinetParams {
                            ir_path: Some(file.to_owned()),
                            ..Default::default()
                        })));
                        self.toast(tr("Added a Cabinet pedal with this IR", "Pedal Cabinet adicionado com esta IR"), false);
                    }
                    Err(error) => self.toast(error.message(&path), true),
                },
                _ => self.toast(
                    tr(
                        "Drop a preset (.json), a NAM capture (.nam) or an IR (.wav) here; tabs go on the Tabs page",
                        "Solte aqui um preset (.json), uma captura NAM (.nam) ou um IR (.wav); tabs vão na página Tabs",
                    ),
                    true,
                ),
            }
            changed |= self.pedal_chain != before;
        }
        changed
    }

    fn toggle_looper(&mut self) -> bool {
        for pedal in &mut self.pedal_chain {
            if let PedalDescription::Looper(params) = &mut pedal.description {
                use crate::shared::pedals::LooperCommand as Cmd;
                let status = params.current_session().map(|s| s.status()).unwrap_or_default();
                // A stopped loop resumes; a footswitch must not silently replace
                // the player's layers. Fixed-bar recording can auto-enter Play.
                let next = match status.command {
                    _ if status.armed => Cmd::Stop, // cancel before the downbeat
                    Cmd::Stop if status.layers > 0 => Cmd::Play,
                    Cmd::Play if !status.can_overdub() => Cmd::Stop,
                    other => looper_cycle(other),
                };
                params.timing = (self.devices.output_rate(), self.settings.ui.metronome_bpm, self.settings.ui.metronome_beats_per_bar);
                if let Err(e) = params.press_transport(next) {
                    self.toast(e, true);
                    return false;
                }
                pedal.enabled = true;
                return true;
            }
        }
        self.toast(tr("Add a Looper pedal first", "Adicione um pedal Looper antes"), true);
        false
    }

    fn toggle_pedal(&mut self, index: usize) -> bool {
        let Some(pedal) = self.pedal_chain.get_mut(index) else { return false };
        pedal.enabled = !pedal.enabled;
        let text = format!("{} {}", pedal.description.name(), if pedal.enabled { tr("on", "ligado") } else { tr("bypassed", "em bypass") });
        self.toast(text, false);
        true
    }

    /// Global keyboard shortcuts (see `settings_page::SHORTCUTS`). Returns
    /// whether the chain changed.
    fn handle_shortcuts(&mut self, ctx: &egui::Context) -> bool {
        let mut changed = false;
        let tab_editing = self.page == Page::Tabs && self.tab_panel.editing();
        let shift_cmd = Modifiers::COMMAND | Modifiers::SHIFT;
        if !tab_editing && ctx.input_mut(|i| i.consume_key(shift_cmd, Key::Z) || i.consume_key(Modifiers::COMMAND, Key::Y)) {
            changed |= self.pedalboard.redo(&mut self.pedal_chain);
        }
        if !tab_editing && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z)) {
            changed |= self.pedalboard.undo(&mut self.pedal_chain);
        }
        if !tab_editing && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S)) {
            self.save_current_preset();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::R)) {
            self.toggle_recording();
        }
        let page_keys = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7];
        for (page, key) in Page::ALL.iter().zip(page_keys) {
            if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, key)) {
                self.page = *page;
            }
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F1)) {
            self.show_shortcuts = !self.show_shortcuts;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::PageDown)) {
            self.step_preset(1);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::PageUp)) {
            self.step_preset(-1);
        }
        // In the tab editor, digits are fret input, not pedal switches.
        if tab_editing || ctx.wants_keyboard_input() {
            return changed;
        }
        let digit_keys =
            [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
        for (i, key) in digit_keys.into_iter().enumerate() {
            if ctx.input_mut(|inp| inp.consume_key(Modifiers::NONE, key)) {
                changed |= self.toggle_pedal(i);
            }
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::M)) {
            self.set_muted(!self.user_muted);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::T)) {
            self.metronome_panel.tap(&mut self.settings.ui);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::K)) {
            self.metronome_panel.toggle();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::L)) {
            changed |= self.toggle_looper();
        }
        changed
    }

    fn top_bar(&mut self, ui: &mut egui::Ui, narrow: bool) {
        let palette = Palette::of(ui.ctx());
        ui.horizontal_wrapped(|ui| {
            let touch = ui.ctx().screen_rect().width() < style::NARROW_WIDTH;
            ui.spacing_mut().item_spacing.x = if touch { 2.0 } else { 6.0 };
            self.preset_switcher(ui, narrow, &palette);
            if !touch { ui.separator(); }

            // Meters share a scale and a label gutter. Stacking also leaves
            // room for transport controls without a second row at rail widths.
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let width = if narrow { 70.0 } else { 126.0 };
                level_meter(ui, &self.in_meter, vec2(width, 15.0), "IN");
                level_meter(ui, &self.out_meter, vec2(width, 15.0), "OUT");
            });

            self.mute_button(ui, &palette);
            if narrow {
                // A running recording stays in sight; everything else is in the menu.
                if self.recorder.is_recording() {
                    self.record_button(ui, &palette);
                }
                if self.metronome_panel.running()
                    && self.metronome_panel.compact_indicator(ui, true).clicked()
                {
                    self.metronome_panel.toggle();
                }
                self.top_bar_menu(ui, &palette);
                return;
            }

            self.volume_slider(ui, &palette);
            ui.separator();
            self.record_button(ui, &palette);
            if self
                .metronome_panel
                .compact_indicator(ui, false)
                .on_hover_text(tr("Metronome: click to start/stop (K; T taps the tempo)", "Metrônomo: clique para ligar/desligar (K; T marca o tempo)"))
                .clicked()
            {
                self.metronome_panel.toggle();
            }
            ui.separator();
            self.audio_status_label(ui, &palette);
            if ui.small_button("?").on_hover_text(tr("Keyboard shortcuts (F1)", "Atalhos de teclado (F1)")).clicked() {
                self.show_shortcuts = true;
            }
        });
    }

    /// ◀ preset ▶ (and 💾 when a user preset was edited).
    fn preset_switcher(&mut self, ui: &mut egui::Ui, narrow: bool, palette: &Palette) {
        if style::icon_button(ui, egui::Button::new("◀"), tr("Previous preset (PageUp)", "Preset anterior (PageUp)")).clicked() {
            self.step_preset(-1);
        }
        let dirty = self.preset_dirty();
        let name = self.current_preset.as_ref().map(|c| c.name.clone()).unwrap_or_else(|| tr("No preset", "Sem preset").into());
        let label = RichText::new(format!("{name}{}", if dirty { " •" } else { "" })).strong();
        let label = if self.current_preset.is_some() { label.color(palette.accent) } else { label.color(palette.text_dim) };
        let kind = self.current_preset.as_ref().map_or(PresetKind::Own, |c| c.kind);
        let mut hover = if dirty {
            tr("Edited since loaded (Ctrl+S saves it)", "Alterado desde que foi carregado (Ctrl+S salva)").to_string()
        } else {
            tr("Open the Presets page", "Abrir a página de presets").to_string()
        };
        // Phones have no room for the badge: the hover names the kind.
        if narrow && let Some(badge) = kind.badge_text() {
            hover = format!("{hover} · {badge}");
        }
        if self.current_preset.is_some() {
            hover = format!("{name}\n{hover}");
        }
        let width = if ui.ctx().screen_rect().width() < style::NARROW_WIDTH {
            // Four 48 pt icon targets, the stacked meter, and five 2 pt gaps
            // (on phones 💾 lives in the "…" menu, or the bar takes two rows).
            (ui.max_rect().width() - 4.0 * style::TOUCH_TARGET - 70.0 - 10.0).clamp(62.0, 160.0)
        } else { 160.0 };
        let size = vec2(width, ui.spacing().interact_size.y);
        if ui.add_sized(size, egui::Button::new(label).truncate()).on_hover_text(hover).clicked() {
            self.page = Page::Presets;
        }
        if !narrow {
            kind_badge(ui, kind);
        }
        if style::icon_button(ui, egui::Button::new("▶"), tr("Next preset (PageDown)", "Próximo preset (PageDown)")).clicked() {
            self.step_preset(1);
        }
        let save_hover = if kind == PresetKind::Own {
            tr("Save changes to this preset (Ctrl+S)", "Salvar as alterações neste preset (Ctrl+S)")
        } else {
            tr("Save the edited chain as a new preset of yours (Ctrl+S)", "Salvar a cadeia alterada como um novo preset seu (Ctrl+S)")
        };
        if dirty && !narrow && style::icon_button(ui, egui::Button::new("💾"), save_hover).clicked() {
            self.save_current_preset();
        }
    }

    fn mute_button(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        let muted = self.controls.muted();
        let mute_text = if muted { RichText::new("🔇").color(palette.danger) } else { RichText::new("🔊") };
        let hover = if muted { tr("Muted: click to unmute (M)", "Mudo: clique para reativar (M)") } else { tr("Mute (M)", "Silenciar (M)") };
        if style::icon_button(ui, egui::Button::new(mute_text).selected(muted), hover).clicked() {
            self.set_muted(!self.user_muted);
        }
    }

    /// Master volume slider with its value next to it.
    fn volume_slider(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let mut db = self.settings.ui.output_volume_db;
            let slider = ui.add_sized(vec2(100.0, 18.0), egui::Slider::new(&mut db, -60.0..=12.0).show_value(false));
            if slider.changed() {
                self.settings.ui.output_volume_db = db;
                self.apply_levels();
            }
            if slider.changed() || slider.drag_stopped() {
                self.save_soon();
            }
            if slider.double_clicked() {
                self.settings.ui.output_volume_db = 0.0;
                self.apply_levels();
                save_settings(&self.settings);
            }
            slider.on_hover_text(tr("Master volume (double-click: 0 dB)", "Volume geral (clique duplo: 0 dB)"));
            let db = self.settings.ui.output_volume_db;
            let value = format!("{db:+.0} dB");
            ui.add_sized(vec2(44.0, 18.0), egui::Label::new(RichText::new(value).small().color(palette.text_dim)));
        });
    }

    fn record_button(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        let rec_text = match self.recorder.elapsed_secs() {
            Some(secs) => RichText::new(format!("⏹ {}:{:02}", secs as u64 / 60, secs as u64 % 60)).color(palette.danger),
            None => RichText::new("⏺"),
        };
        let source = if self.settings.ui.record_mix {
            tr("Mix: one WAV with guitar, click and song.", "Mix: um WAV com guitarra, clique e música.")
        } else {
            tr("Guitar: DI + processed tracks, without click or song.", "Guitarra: faixas DI + processada, sem clique nem música.")
        };
        let action = if self.recorder.is_recording() { tr("Stop recording", "Parar gravação") } else { tr("Record", "Gravar") };
        let rec = ui
            .add(egui::Button::new(rec_text).selected(self.recorder.is_recording()))
            .on_hover_text(trf!(
                "{action} (Ctrl+R). {source}\nRight-click for the take library and source.",
                "{action} (Ctrl+R). {source}\nClique com o botão direito para ver a biblioteca e a fonte."
            ));
        rec.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, self.recorder.is_recording(), action));
        if rec.clicked() {
            self.toggle_recording();
        }
        rec.context_menu(|ui| self.record_options(ui));
    }

    /// What to record, and the recordings folder.
    fn record_options(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(!self.recorder.is_recording(), |ui| {
            let guitar = ui.radio_value(&mut self.settings.ui.record_mix, false, tr("Guitar: DI + processed", "Guitarra: DI + processada"));
            let mix = ui.radio_value(&mut self.settings.ui.record_mix, true, tr("Mix: guitar, click and song", "Mix: guitarra, clique e música"));
            if guitar.changed() || mix.changed() {
                save_settings(&self.settings);
            }
        });
        if ui.button(tr("Take library", "Biblioteca de gravações")).clicked() {
            self.page = Page::Settings;
            self.settings_page.show_recordings();
            ui.close();
        }
        #[cfg(not(target_os = "android"))]
        if recordings_dir().is_some() && ui.button(tr("📂 Open recordings folder", "📂 Abrir a pasta de gravações")).clicked() {
            self.settings_page.recordings.open_folder();
            ui.close();
        }
    }

    /// "42.7 ms · DSP 3%" while audio runs, else what's wrong.
    fn audio_status_label(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        let status = self.devices.status();
        match status.short_label() {
            Some(text) => {
                let color = if status == crate::frontend::devices::AudioStatus::Starting { palette.text_dim } else { palette.danger };
                let label = ui.add(egui::Label::new(RichText::new(text).small().color(color)).sense(egui::Sense::click()));
                if label.on_hover_text(tr("Open the audio settings", "Abrir os ajustes de áudio")).clicked() {
                    self.page = Page::Settings;
                }
            }
            None => {
                let (buffer_ms, _, cpu) = self.devices.load();
                let color = if cpu > 80.0 { palette.danger } else if cpu > 50.0 { palette.warn } else { palette.text_dim };
                ui.label(RichText::new(format!("{buffer_ms:.1} ms · DSP {cpu:.0}%")).small().color(color)).on_hover_text(tr(
                    "Round-trip buffer latency, and how much of each audio callback the pedals use",
                    "Latência de ida e volta dos buffers, e quanto de cada ciclo de áudio os pedais usam",
                ));
            }
        }
    }

    /// Phones: the "…" menu with what doesn't fit the top bar.
    fn top_bar_menu(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        let mut button = egui::Button::new(RichText::new("…").strong());
        if ui.ctx().screen_rect().width() < style::NARROW_WIDTH {
            button = button.min_size(egui::Vec2::splat(style::TOUCH_TARGET));
        }
        let (more, _) = egui::containers::menu::MenuButton::from_button(button).ui(ui, |ui| {
            ui.set_min_width(240.0);
            if self.preset_dirty() {
                if ui.button(tr("💾 Save the preset (Ctrl+S)", "💾 Salvar o preset (Ctrl+S)")).clicked() {
                    self.save_current_preset();
                    ui.close();
                }
                ui.separator();
            }
            let rec = if self.recorder.is_recording() { tr("⏹ Stop recording", "⏹ Parar a gravação") } else { tr("⏺ Record", "⏺ Gravar") };
            if ui.button(rec).clicked() {
                self.toggle_recording();
                ui.close();
            }
            self.record_options(ui);
            ui.separator();
            let metronome = if self.metronome_panel.running() {
                trf!("♩ Stop the metronome ({:.0} BPM)", "♩ Parar o metrônomo ({:.0} BPM)", self.settings.ui.metronome_bpm)
            } else {
                trf!("♩ Start the metronome ({:.0} BPM)", "♩ Ligar o metrônomo ({:.0} BPM)", self.settings.ui.metronome_bpm)
            };
            if ui.button(metronome).clicked() {
                self.metronome_panel.toggle();
                ui.close();
            }
            ui.separator();
            ui.label(RichText::new(tr("Master volume", "Volume geral")).small().color(palette.text_dim));
            self.volume_slider(ui, palette);
            ui.separator();
            self.audio_status_label(ui, palette);
            if ui.button(tr("Keyboard shortcuts (F1)", "Atalhos de teclado (F1)")).clicked() {
                self.show_shortcuts = true;
                ui.close();
            }
        });
        let label = tr("Master controls", "Controles gerais");
        more.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, more.enabled(), label));
        more.on_hover_text(label);
    }

    fn nav_rail(&mut self, ui: &mut egui::Ui) {
        ui.add_space(style::space::S);
        ui.spacing_mut().item_spacing.y = style::space::XS;
        for page in Page::ALL {
            if nav_item(ui, page, self.page == page, vec2(ui.available_width(), 58.0), false).clicked() {
                self.page = page;
            }
        }
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width() / Page::ALL.len() as f32;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for page in Page::ALL {
                if nav_item(ui, page, self.page == page, vec2(width, style::TOUCH_TARGET + 8.0), true).clicked() {
                    self.page = page;
                }
            }
        });
    }

    fn page_title(&self, ui: &mut egui::Ui) {
        let title = match self.page {
            Page::Pedalboard => tr("Pedalboard", "Pedaleira"),
            Page::Presets => "Presets",
            Page::Tuner => tr("Tuner & metronome", "Afinador e metrônomo"),
            Page::Tabs => "Tabs",
            Page::Spotify => "Spotify",
            Page::Analyzer => tr("Analyzer", "Analisador"),
            Page::Settings => tr("Settings", "Ajustes"),
        };
        ui.label(RichText::new(title).size(style::text::HEADING + 2.0).strong());
        ui.add_space(style::space::XS);
    }

    /// Records the frame's chain edits for undo and sends the chain to the
    /// audio thread if anything changed it.
    fn finish_frame(&mut self, frame_start_chain: &[PedalInstance], chain_changed: bool) {
        self.pedalboard.end_frame(frame_start_chain, &self.pedal_chain);
        if chain_changed || self.pedal_chain != frame_start_chain {
            if let Some(error) = preload_pedal_files(&self.pedal_chain) {
                self.toast(error, true);
            }
            self.devices.send_chain(&self.pedal_tx, &self.pedal_chain);
        }
    }

    /// Drain the live display window independently of whether a page is visible.
    /// Two maximum-size callback periods without input mean the trace is stale.
    fn drain_analysis(&mut self, now: Instant) -> Vec<f32> {
        if self.last_samples.is_some_and(|last| now.duration_since(last) >= Duration::from_millis(200)) {
            self.buffer.clear();
            self.last_samples = None;
        }
        let mut fresh = Vec::with_capacity(self.audio_rx.len());
        while let Ok(sample) = self.audio_rx.try_recv() {
            if self.buffer.len() >= SAMPLE_WINDOW {
                self.buffer.pop_front();
            }
            let normalized = sample as f64 / i16::MAX as f64;
            self.buffer.push_back(normalized);
            fresh.push(normalized as f32);
        }
        if !fresh.is_empty() {
            self.last_samples = Some(now);
        }
        fresh
    }

    /// Draws the current page. Returns whether the chain changed.
    fn central(&mut self, ui: &mut egui::Ui, fresh: bool) -> bool {
        let mut chain_changed = false;
        if self.page != Page::Settings {
            self.settings_page.recordings.leave(); // revoke auditions before another page can use the player
        }
        if self.page != Page::Tabs && self.page != Page::Spotify {
            self.page_title(ui);
        }
        match self.page {
            Page::Pedalboard => {
                // This clock is latched only on Record; tempo changes don't
                // stretch a sealed loop or mark the preset as edited.
                for pedal in &mut self.pedal_chain {
                    if let PedalDescription::Looper(p) = &mut pedal.description {
                        p.timing = (self.devices.output_rate(), self.settings.ui.metronome_bpm, self.settings.ui.metronome_beats_per_bar);
                    }
                }
                use crate::frontend::ui::loop_station;
                loop_station::set_pcm24(ui.ctx(), self.settings.ui.loop_pcm24);
                let out = self.pedalboard.ui(ui, &mut self.pedal_chain);
                let pcm24 = loop_station::pcm24(ui.ctx());
                if self.settings.ui.loop_pcm24 != pcm24 { self.settings.ui.loop_pcm24 = pcm24; self.save_soon(); }
                chain_changed |= out.chain_changed;
                if let Some((index, request)) = out.tone3000 {
                    self.tone3000_panel.handle_request(index, request);
                }
            }
            Page::Presets => {
                let current = self.current_preset.as_ref().map(|c| c.preset_ref.clone());
                let (loaded, mut prefs_changed) =
                    self.preset_panel.ui(ui, &self.pedal_chain, current.as_ref(), &mut self.settings.ui);
                for event in self.preset_panel.take_file_events() {
                    self.on_preset_file_event(event);
                    prefs_changed = true;
                }
                if prefs_changed {
                    save_settings(&self.settings);
                }
                if let Some(loaded) = loaded {
                    self.load_preset(loaded);
                    chain_changed = true;
                }
            }
            Page::Tuner => {
                let tab_tuning = self.tab_panel.selected_tuning().and_then(|t| Tuning::from_tab(&t));
                egui::ScrollArea::vertical().id_salt("tuner_scroll").auto_shrink([false, false]).show(ui, |ui| {
                    let palette = Palette::of(ui.ctx());
                    let mut save = false;
                    let mut tuner_card = |ui: &mut egui::Ui, app: &mut Self| {
                        style::card_frame(&palette).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            // The tuner holds its own reading. A repaint without any
                            // samples is not another pitched block or time spent in tune.
                            let empty = VecDeque::new();
                            let buffer = if fresh { &app.buffer } else { &empty };
                            save |= app.tuner.ui(ui, buffer, &mut app.settings.ui, tab_tuning.clone());
                        });
                    };
                    let metronome_card = |ui: &mut egui::Ui, app: &mut Self| {
                        let mut out = (false, false);
                        style::card_frame(&palette).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            style::section_title(ui, tr("Metronome", "Metrônomo"));
                            out = app.metronome_panel.ui(ui, &mut app.pedal_chain, &mut app.settings.ui);
                        });
                        out
                    };
                    // Side by side when both fit, so the metronome isn't below the fold.
                    let (pedals, prefs) = if ui.available_width() >= TUNER_SIDE_BY_SIDE_WIDTH {
                        let mut out = (false, false);
                        ui.columns(2, |columns| {
                            tuner_card(&mut columns[0], self);
                            out = metronome_card(&mut columns[1], self);
                        });
                        out
                    } else {
                        tuner_card(ui, self);
                        ui.add_space(style::space::M);
                        metronome_card(ui, self)
                    };
                    chain_changed |= pedals;
                    if save || prefs {
                        self.save_soon();
                    }
                });
            }
            Page::Tabs => {
                let loaded = self.tab_panel.ui(ui, &mut self.settings);
                if let Some(notice) = self.tab_panel.take_notice() {
                    self.toast(notice, false);
                }
                if let Some(choice) = loaded {
                    self.apply_tab_tone(choice);
                    chain_changed = true;
                }
                if self.tab_panel.take_tuner_request() {
                    self.settings.ui.tuner_tuning = TAB_TUNING.to_string();
                    save_settings(&self.settings);
                    self.page = Page::Tuner;
                }
            }
            Page::Spotify => match self.spotify_panel.ui(ui, &mut self.settings) {
                Some(SpotifyAction::OpenTab(path)) => {
                    self.tab_panel.open_tab(path);
                    self.page = Page::Tabs;
                }
                Some(SpotifyAction::Transcribe { title, artist, track_id, duration_secs }) => {
                    self.tab_panel.start_transcription_for(title, artist, Some(track_id), duration_secs);
                    self.page = Page::Tabs;
                }
                Some(SpotifyAction::TranscribeAll(items)) => {
                    match self.tab_panel.start_batch_transcription(items, &self.settings) {
                        Ok(()) => self.page = Page::Tabs,
                        Err(e) => self.toast(e, true),
                    }
                }
                None => {}
            },
            Page::Analyzer => {
                if self.analyzer.ui(ui, &self.buffer, &mut self.settings.ui.analysis_dry) {
                    self.controls.set_analysis_dry(self.settings.ui.analysis_dry);
                    save_settings(&self.settings);
                }
            }
            Page::Settings => {
                let muted = self.controls.muted();
                let out = self.settings_page.ui(
                    ui,
                    &mut self.devices,
                    &self.pedal_chain,
                    &mut self.settings,
                    &mut self.midi,
                    &self.latency_probe,
                    muted,
                    self.recorder.is_recording(),
                );
                if out.open_onboarding { self.open_sound_check(); }
                if out.levels_changed {
                    self.apply_levels();
                }
                if out.analysis_changed {
                    self.controls.set_analysis_dry(self.settings.ui.analysis_dry);
                }
                if out.start_latency_probe {
                    // Only the pulse should be heard.
                    if self.metronome_panel.running() {
                        self.metronome_panel.toggle();
                    }
                    self.devices.pause_song();
                    self.latency_probe.start(self.received_total);
                }
                if out.save {
                    self.tab_panel.set_practice_prefs(&self.settings.practice);
                    self.save_soon();
                }
                if out.cancel_latency_probe {
                    self.latency_probe.cancel();
                }
                if let Some(extra) = out.use_extra_latency_ms {
                    self.settings.practice.extra_latency_ms = extra.round();
                    self.tab_panel.set_practice_prefs(&self.settings.practice);
                    save_settings(&self.settings);
                    self.toast(trf!("Practice extra latency set to {:+.0} ms", "Latência extra da prática: {:+.0} ms", extra), false);
                }
            }
        }
        chain_changed
    }
}

impl AudioApp {
    fn draw_frame(&mut self, ctx: &egui::Context) {
        // Whatever changes the chain this frame (pages, presets, MIDI,
        // shortcuts) is found by comparing with this at the end.
        let frame_start_chain = self.pedal_chain.clone();
        // Guitar samples since the last frame.
        let fresh = self.drain_analysis(Instant::now());
        // Tab practice mode needs every sample, not just the display window. Expressive
        // practice alone gets the pre-pedal stream, regardless of the analysis tap setting.
        let expressive = self.tab_panel.checking_techniques();
        let tap = &self.controls.practice_input;
        tap.request(expressive);
        let gap = tap.drain(&mut self.dry_practice);
        if expressive {
            self.tab_panel.feed_practice_input(&fresh, &self.dry_practice, gap, self.devices.configured_latency_secs);
        } else {
            self.tab_panel.feed_input(&fresh, self.devices.configured_latency_secs);
        }
        self.tab_panel.poll_batch_transcription(&mut self.settings);
        self.received_total += fresh.len() as u64;
        self.latency_probe.feed(&fresh, &self.controls);
        self.poll_devices();
        if let Some(result) = crate::frontend::ui::loop_station::poll_export(ctx) {
            match result {
                Ok(path) => {
                    self.settings_page.invalidate_recordings();
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    self.toast(trf!("Saved {name} · Settings > Recordings", "Loop salvo: {name} · Ajustes > Gravações"), false);
                }
                Err(e) => self.toast(e, true),
            }
        }
        if let Some(result) = self.settings_page.recordings.poll_work() {
            match result {
                Ok(message) => self.toast(message, false),
                Err(error) => self.toast(error, true),
            }
        }
        self.poll_sound_check(&fresh);

        // Pages may turn the dry tap on through the settings (the guitar
        // calibration records the guitar before the pedals).
        if self.settings.ui.analysis_dry != self.controls.analysis_dry() {
            self.controls.set_analysis_dry(self.settings.ui.analysis_dry);
        }
        // ...and set the input gain to the guitar's calibrated level.
        let input_gain = db_to_gain(self.settings.ui.input_gain_db)
            .clamp(0.0, crate::backend::controls::MAX_INPUT_GAIN);
        if (input_gain - self.controls.input_gain()).abs() > 1e-4 {
            self.controls.set_input_gain(input_gain);
        }
        if self.settings.ui.language != self.applied_language {
            self.applied_language = self.settings.ui.language;
            i18n::set_language(self.applied_language.resolve());
        }
        let narrow = ctx.screen_rect().width() < style::NARROW_WIDTH;
        style::apply(ctx, &self.settings.ui, narrow, &mut self.applied_style);
        let palette = Palette::of(ctx);

        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        self.in_meter.update(self.controls.take_input_peak(), dt);
        self.out_meter.update(self.controls.take_output_peak(), dt);
        if self.in_meter.clip_secs > 0.0 && !self.warned_clipping {
            self.warned_clipping = true;
            self.toast(
                tr(
                    "The input is clipping: turn the interface gain (or the input gain in Settings) down",
                    "A entrada está saturando: baixe o ganho da interface (ou o ganho de entrada em Ajustes)",
                ),
                true,
            );
        }

        // Don't leave a red recording indicator running after a writer failure.
        if self.recorder.worker_finished() {
            self.toggle_recording();
        }

        if self.onboarding.open {
            self.sound_check(ctx, &frame_start_chain);
            self.flush_pending_settings();
            ctx.request_repaint();
            return;
        }
        let mut chain_changed = self.poll_midi();
        if ctx.input(|i| i.viewport().close_requested()) && self.tab_panel.guard_editor_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.page = Page::Tabs;
        }
        chain_changed |= self.handle_shortcuts(ctx);
        chain_changed |= self.handle_dropped_files(ctx);

        egui::TopBottomPanel::top("top_bar")
            .frame(egui::Frame::new().fill(palette.panel).inner_margin(egui::Margin::symmetric(if narrow { 4 } else { 10 }, 6)))
            .show(ctx, |ui| {
                // The rail starts at 720, but the full master strip needs more room.
                self.top_bar(ui, ui.available_width() < 980.0);
            });
        // The Settings page shows the error itself, next to the devices.
        if let Some(error) = self.devices.error.clone().filter(|_| self.page != Page::Settings) {
            egui::TopBottomPanel::top("audio_error")
                .frame(
                    egui::Frame::new()
                        .fill(if palette.dark { egui::Color32::from_rgb(70, 28, 28) } else { egui::Color32::from_rgb(250, 222, 222) })
                        .inner_margin(egui::Margin::symmetric(10, 4)),
                )
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let compact = ui.available_width() < 980.0;
                        if compact {
                            // Keep Retry on the same line at the rail breakpoint too.
                            let short = self.devices.status().short_label().unwrap_or(tr("audio problem", "problema no áudio"));
                            ui.colored_label(palette.danger, format!("⚠ {short}"));
                        } else {
                            ui.colored_label(palette.danger, format!("⚠ {error}"));
                        }
                        if ui.add_enabled(!self.recorder.is_recording(), egui::Button::new(tr("Retry", "Tentar de novo"))).clicked() {
                            self.devices.retry(&self.pedal_chain);
                        }
                        let settings = if compact { tr("Settings", "Ajustes") } else { tr("Audio settings", "Ajustes de áudio") };
                        if ui.button(settings).clicked() {
                            self.page = Page::Settings;
                        }
                    });
                });
        }
        if narrow {
            egui::TopBottomPanel::bottom("bottom_nav")
                .frame(egui::Frame::new().fill(palette.panel).inner_margin(egui::Margin::symmetric(0, 2)))
                .show(ctx, |ui| self.bottom_bar(ui));
        } else {
            egui::SidePanel::left("nav_rail")
                .exact_width(92.0)
                .resizable(false)
                .frame(egui::Frame::new().fill(palette.panel).inner_margin(egui::Margin::symmetric(6, 4)))
                .show(ctx, |ui| self.nav_rail(ui));
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette.background).inner_margin(egui::Margin::same(if narrow { 8 } else { 14 })))
            .show(ctx, |ui| {
                chain_changed |= self.central(ui, !fresh.is_empty());
            });

        if let Some(loaded) = self.tone3000_panel.show(ctx) {
            match apply_loaded_tone(&mut self.pedal_chain, loaded) {
                Ok(()) => chain_changed = true,
                Err(error) => self.toast(error, true),
            }
        }

        if self.show_shortcuts {
            let mut open = true;
            let mut setup = false;
            egui::Window::new(tr("Keyboard shortcuts", "Atalhos de teclado"))
                .id(egui::Id::new("shortcuts_window")).open(&mut open).collapsible(false).resizable(false)
                .default_width((ctx.screen_rect().width() - 48.0).clamp(160.0, 560.0))
                .vscroll(true).max_height((ctx.screen_rect().height() - 120.0).max(100.0)).show(ctx, |ui| {
                    setup = ui.button(tr("Sound check…", "Passagem de som…")).clicked();
                    ui.separator();
                    shortcuts_grid(ui);
                });
            self.show_shortcuts = open;
            if setup { self.open_sound_check(); }
        }

        if let Some(toast) = &self.toast {
            if Instant::now() > toast.until {
                self.toast = None;
            } else {
                let bottom = if narrow { -70.0 } else { -16.0 };
                egui::Area::new(egui::Id::new("toast"))
                    .anchor(egui::Align2::RIGHT_BOTTOM, vec2(-16.0, bottom))
                    .interactable(false)
                    .show(ctx, |ui| {
                        egui::Frame::new()
                            .fill(palette.panel)
                            .stroke(egui::Stroke::new(1.0_f32, if toast.error { palette.danger } else { palette.accent }))
                            .corner_radius(egui::CornerRadius::same(6))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.set_max_width((ctx.screen_rect().width() - 64.0).clamp(100.0, 460.0));
                                ui.label(RichText::new(&toast.text).color(if toast.error { palette.danger } else { palette.text }));
                            });
                    });
            }
        }

        let title = match &self.current_preset {
            Some(p) => format!("{}{} · Guitar Virtual Amp", p.name, if self.preset_dirty() { " •" } else { "" }),
            None => "Guitar Virtual Amp".to_string(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        if self.saved_page != Some(self.page) {
            if self.saved_page.is_some() {
                self.settings.ui.last_page = Some(self.page.key().to_string());
                save_settings(&self.settings);
            }
            self.saved_page = Some(self.page);
        }

        // Mute while the tuner is open, if asked.
        let tuning_mute = self.page == Page::Tuner && self.settings.ui.mute_while_tuning;
        self.controls.set_muted(self.user_muted || tuning_mute);

        chain_changed |= crate::frontend::ui::pedals::take_file_reload(ctx);
        self.finish_frame(&frame_start_chain, chain_changed);
        self.flush_pending_settings();

        ctx.request_repaint();
    }

}

impl eframe::App for AudioApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_with_setup_saves(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.poll_devices() && let Some(toast) = &self.toast {
            // This window will close before a recording-recovery toast can be seen.
            eprintln!("{}", toast.text);
        }
        if let Some(Err(error)) = self.recorder.stop() {
            // The window is closing, so a toast would never be seen.
            eprintln!("{}", trf!("Recording failed: {error}", "Falha na gravação: {error}"));
        }
        self.tab_panel.record_run(&mut self.settings); // The user may quit without pausing the tab.
        save_settings(&self.settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> AudioApp {
        let (audio_tx, audio_rx) = crossbeam::channel::bounded(VISUALIZER_CHANNEL_SAMPLES);
        AudioApp::new(audio_rx, AudioSetup::without_audio(audio_tx), AppSettings::default())
    }

    #[test]
    fn every_page_renders_without_audio() {
        let mut app = app();
        assert!(app.devices.error.is_some(), "no streams → error banner");
        let ctx = egui::Context::default();
        for page in Page::ALL {
            app.page = page;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.central(ui, false);
                    app.top_bar(ui, false);
                    app.nav_rail(ui);
                    app.bottom_bar(ui);
                });
            });
        }
    }

    #[test]
    fn chain_updates_never_block_without_an_audio_stream() {
        let app = app();
        // Far more updates than the channel holds, and nobody draining it.
        for _ in 0..100 {
            app.devices.send_chain(&app.pedal_tx, &[PedalInstance::new(PedalDescription::Reverb(Default::default()))]);
        }
    }

    #[test]
    fn a_terminal_callback_finishes_the_active_take_before_the_next_render() {
        use crate::backend::{capture::OfflineOutput, stream_fault::FaultSink};
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = crossbeam::channel::bounded(256);
        let mut setup = AudioSetup::without_audio(tx);
        let input = setup.input_tx.clone();
        let mut render = OfflineOutput::new(&setup, vec![]);
        let (sink, faults) = FaultSink::channel();
        setup.input_faults = Some(faults);
        let mut app = AudioApp::new(rx, setup, AppSettings::default());
        app.clear_device_error();
        for kind in [cpal::ErrorKind::Xrun, cpal::ErrorKind::RealtimeDenied, cpal::ErrorKind::DeviceChanged] {
            sink.report(kind.into());
            app.poll_devices();
            assert!(app.devices.error.is_none());
        }
        let intended = app.recorder.start(dir.path(), RecordSource::Guitar, 48_000).unwrap();
        for _ in 0..64 { input.send(12_000).unwrap(); }
        render.render(64);
        sink.report(cpal::Error::with_message(cpal::ErrorKind::DeviceNotAvailable, "fixture disconnected"));
        app.poll_devices(); // This is the same per-frame path as in the live app.
        render.render(64); // Output still runs, supplying silence without its input.
        assert!(!app.recorder.is_recording());
        assert!(app.devices.error.as_ref().is_some_and(|e| e.contains("fixture disconnected")));
        // The take is finalized and listed like any other (the recorder has no
        // partial format); the error toast says it was cut short and where it is.
        let pcm = hound::WavReader::open(&intended).unwrap().into_samples::<i16>().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(pcm, vec![12_000; 64]);
        assert!(app.toast.as_ref().is_some_and(|t| t.error && t.text.contains(intended.to_str().unwrap())));
        assert!(!app.devices.poll(), "do not interrupt the next take for the same callback");
    }

    #[test]
    fn startup_passes_saved_devices_and_surfaces_the_driver_failure() {
        let settings = AppSettings {
            input_device: Some("Selected input".into()), output_device: Some("Selected output".into()),
            buffer_frames: Some(256), ..Default::default()
        };
        let app = AudioApp::start_with(settings, |_tx, input, output, frames| {
            assert_eq!((input, output, frames), (Some("Selected input"), Some("Selected output"), 256));
            Err("fixture driver rejected the format".into())
        });
        let msg = app.devices.error.as_deref().unwrap();
        assert!(msg.contains("fixture driver rejected the format") && msg.contains("Retry"));
        assert_eq!(app.devices.status(), crate::frontend::devices::AudioStatus::Stopped);
    }

    #[test]
    fn empty_polls_do_not_turn_a_stopped_stream_into_fresh_audio() {
        let (tx, rx) = crossbeam::channel::bounded(64);
        let mut app = AudioApp::new(rx, AudioSetup::without_audio(tx.clone()), AppSettings::default());
        for i in 0..32 { tx.send(i).unwrap(); }
        let start = Instant::now();
        assert_eq!(app.drain_analysis(start).len(), 32);
        assert!(app.drain_analysis(start + Duration::from_millis(50)).is_empty());
        assert_eq!(app.buffer.len(), 32, "keep the scope between normal callbacks");
        assert!(app.drain_analysis(start + Duration::from_millis(201)).is_empty());
        assert!(app.buffer.is_empty(), "a stopped input must not appear live forever");
        tx.send(123).unwrap();
        assert_eq!(app.drain_analysis(start + Duration::from_secs(1)).len(), 1);
        assert_eq!(app.buffer.len(), 1, "do not splice audio from an old stream into a new one");
    }

    #[test]
    fn stepping_presets_reaches_the_audio_thread() {
        let mut app = app();
        let start = app.pedal_chain.clone();
        app.step_preset(1);
        app.finish_frame(&start, false);
        assert_eq!(app.devices.take_pending_chain(), Some(app.pedal_chain.clone()));
        let start = app.pedal_chain.clone();
        app.toggle_pedal(0);
        app.finish_frame(&start, false);
        assert!(app.devices.take_pending_chain().is_some(), "MIDI/keyboard toggles too");
        assert!(app.pedalboard.history.can_undo());
    }

    #[test]
    fn rse_applies_to_the_live_chain_as_an_undoable_unsaved_edit() {
        let mut app = app();
        app.step_preset(1);
        let before = app.pedal_chain.clone();
        let pedals = vec![PedalInstance::new(PedalDescription::Amp(Default::default()))];
        app.apply_tab_tone(TabToneChoice::File(preset::Preset {
            name: "File clean".into(), song: Some("Soundcheck".into()), artist: None,
            pedals: pedals.clone(), tags: vec![], author: None,
        }));
        app.finish_frame(&before, true);
        assert_eq!(app.devices.take_pending_chain(), Some(pedals));
        assert!(app.settings.last_preset.is_none() && app.current_preset.is_none());
        app.save_current_preset();
        assert_eq!(app.page, Page::Presets, "Save As, not overwrite");
        assert!(app.pedalboard.undo(&mut app.pedal_chain));
        assert_eq!(app.pedal_chain, before);
    }

    #[test]
    fn saving_renaming_and_deleting_follow_the_current_preset() {
        let mut app = app();
        app.step_preset(1);
        let a = std::path::PathBuf::from("/p/a.json");
        let b = std::path::PathBuf::from("/p/b.json");
        app.pedal_chain.clear();
        app.on_preset_file_event(PresetFileEvent::Saved(a.clone(), "A".into()));
        assert!(!app.preset_dirty());
        assert_eq!(app.settings.last_preset, Some(PresetRef::User(a.clone())));
        app.on_preset_file_event(PresetFileEvent::Renamed { from: a, to: b.clone(), name: "B".into() });
        assert_eq!(app.current_preset.as_ref().map(|c| c.name.as_str()), Some("B"));
        app.on_preset_file_event(PresetFileEvent::Deleted(b));
        assert!(app.current_preset.is_none());
    }

    #[test]
    fn presets_step_and_dirty_state() {
        let mut app = app();
        app.step_preset(1);
        let first = app.current_preset.as_ref().map(|c| c.name.clone()).expect("a factory preset loaded");
        assert!(!app.preset_dirty());
        app.pedal_chain.push(PedalInstance::new(PedalDescription::Reverb(Default::default())));
        assert!(app.preset_dirty());
        let before = app.pedal_chain.clone();
        app.step_preset(-1);
        app.step_preset(1);
        assert_eq!(app.current_preset.as_ref().map(|c| c.name.clone()), Some(first));
        app.pedalboard.end_frame(&before, &app.pedal_chain);
        assert!(app.pedalboard.undo(&mut app.pedal_chain), "preset loads are undoable");
    }

    #[test]
    fn pages_round_trip_through_their_keys() {
        for page in Page::ALL {
            assert_eq!(Page::from_key(page.key()), Some(page));
        }
        assert_eq!(Page::from_key("nope"), None);
        let (audio_tx, audio_rx) = crossbeam::channel::bounded(16);
        let mut settings = AppSettings::default();
        settings.ui.last_page = Some("Tuner".into());
        let app = AudioApp::new(audio_rx, AudioSetup::without_audio(audio_tx), settings);
        assert_eq!(app.page, Page::Tuner);
    }

    #[test]
    fn looper_shortcut_uses_the_meter_and_the_audio_threads_automatic_punch_out() {
        use crate::backend::capture::OfflineOutput;
        use crate::shared::pedals::{LooperCommand as Cmd, LooperParams};
        let (tx, rx) = crossbeam::channel::bounded(128);
        let setup = AudioSetup::without_audio(tx);
        let mut output = OfflineOutput::new(&setup, Vec::new());
        let mut app = AudioApp::new(rx, setup, AppSettings::default());
        app.settings.ui.metronome_bpm = 150.0;
        app.settings.ui.metronome_beats_per_bar = 3;
        let p = LooperParams { bars: 2, ..Default::default() };
        app.pedal_chain = vec![PedalInstance::new(PedalDescription::Looper(p))];
        let before = app.pedal_chain.clone();
        assert!(app.toggle_looper());
        app.finish_frame(&before, true);
        output.render(115_200); // two 3/4 bars at 150 BPM at the actual 48 kHz stream rate
        let PedalDescription::Looper(p) = &app.pedal_chain[0].description else { unreachable!() };
        let session = p.session.clone().unwrap();
        assert_eq!((p.command, session.status().command, session.status().length_samples), (Cmd::Record, Cmd::Play, 115_200));
        assert!(!app.pedalboard.history.can_undo(), "transport is not a preset edit");
        let before = app.pedal_chain.clone();
        assert!(app.toggle_looper());
        app.finish_frame(&before, true);
        output.render(128);
        assert_eq!((session.status().command, session.status().layers), (Cmd::Overdub, 2));
    }

    #[test]
    fn looper_shortcut_cycles_the_first_looper() {
        use crate::shared::pedals::{LooperCommand, LooperParams};
        let mut app = app();
        assert!(!app.toggle_looper());
        app.pedal_chain = vec![PedalInstance::new(PedalDescription::Looper(LooperParams::default()))];
        assert!(app.toggle_looper());
        assert!(matches!(
            &app.pedal_chain[0].description,
            PedalDescription::Looper(LooperParams { command: LooperCommand::Record, .. })
        ));
    }
}
