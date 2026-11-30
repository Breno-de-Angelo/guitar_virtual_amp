//! Audio device selection, buffer size and stream rebuilds, done on
//! background threads so the UI never blocks on device negotiation.
//! Results come back through one-shot channels polled every frame.

use std::sync::{Arc, atomic::Ordering};

use cpal::traits::HostTrait;
use crossbeam::channel::{Receiver, Sender, bounded};
use eframe::egui::{self, RichText, Ui};

use crate::backend::capture::{
    AudioSetup, INPUT_BACKLOG_SAMPLES, OutputShared, OutputStream, OutputTelemetrySnapshot,
    InputRoute, StreamIssues, open_input_with_period, switch_output_device,
};
use crate::frontend::style::{self, Palette};
use crate::shared::i18n::tr;
use crate::trf;
use crate::shared::config::{BUFFER_SIZE_OPTIONS_FRAMES, GLOBAL_CONFIG};
use crate::shared::pedals::PedalInstance;
use crate::shared::settings::{AppSettings, save_settings};

type StreamResult<T = cpal::Stream> = Result<T, String>;

/// An exited worker is a completed failure, not a permanently busy device.
fn finished<T>(job: &mut Option<Receiver<T>>) -> Option<StreamResult<T>> {
    let result = match job.as_ref()?.try_recv() {
        Ok(value) => Ok(value),
        Err(crossbeam::channel::TryRecvError::Empty) => return None,
        Err(crossbeam::channel::TryRecvError::Disconnected) => {
            Err(tr("Audio restart failed. Press Retry.", "Falha ao reiniciar o áudio. Tente de novo.").into())
        }
    };
    *job = None;
    Some(result)
}

struct RebuiltStreams {
    input: StreamResult,
    output: StreamResult<OutputStream>,
    /// (request, input period + output period) if both streams opened.
    buffer_estimate: Option<(u32, f32)>,
    /// Retry also refreshes the menus and falls back to the system defaults.
    menus: Option<[(Vec<String>, String); 2]>,
}

fn is_valid_device(name: &str, input: bool) -> bool {
    let lower = name.to_lowercase();
    let blocked = [
        "discard",
        "rate converter",
        "speex",
        "upmix",
        "downmix",
        "plugin",
        "jack",
        "open sound system",
        "oss",
    ];
    // HDMI is output only.
    !(blocked.iter().any(|b| lower.contains(b)) || (input && lower.contains("hdmi")))
}

/// Device names the host offers, filtered and sorted.
pub fn list_devices(input: bool) -> Vec<String> {
    let host = cpal::default_host();
    let devices = if input { host.input_devices() } else { host.output_devices() };
    let mut list: Vec<String> = devices
        .map(|devs| devs.into_iter().map(|d| d.to_string()).filter(|n| is_valid_device(n, input)).collect())
        .unwrap_or_default();
    list.sort();
    list.dedup();
    list
}

/// What the audio streams are doing, for the Settings page and the top bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioStatus {
    /// Both streams run.
    Running,
    /// A device switch, buffer change or restart is in progress.
    Starting,
    /// Neither stream is open.
    Stopped,
    /// The input is open but the output isn't: nothing is processed or played.
    NoOutput,
    /// The output is open but the input isn't: the pedals get silence.
    NoInput,
}

impl AudioStatus {
    pub fn from_streams(input_open: bool, output_open: bool, busy: bool) -> Self {
        match (input_open, output_open) {
            _ if busy => AudioStatus::Starting,
            (true, true) => AudioStatus::Running,
            (false, false) => AudioStatus::Stopped,
            (true, false) => AudioStatus::NoOutput,
            (false, true) => AudioStatus::NoInput,
        }
    }

    pub fn is_running(self) -> bool {
        self == AudioStatus::Running
    }

    /// A few words for the top bar in place of the latency and DSP load;
    /// `None` while audio runs.
    pub fn short_label(self) -> Option<&'static str> {
        match self {
            AudioStatus::Running => None,
            AudioStatus::Starting => Some(tr("starting audio…", "iniciando áudio…")),
            AudioStatus::Stopped => Some(tr("audio off", "áudio desligado")),
            AudioStatus::NoOutput => Some(tr("no output", "sem saída")),
            AudioStatus::NoInput => Some(tr("no input", "sem entrada")),
        }
    }

    /// What's wrong, as a sentence for the Settings page; `None` while audio
    /// runs or is starting.
    pub fn message(self) -> Option<&'static str> {
        match self {
            AudioStatus::Running | AudioStatus::Starting => None,
            AudioStatus::Stopped => Some(tr(
                "Audio stopped: no input or output device is open.",
                "Áudio parado: nenhum dispositivo de entrada ou saída está aberto.",
            )),
            AudioStatus::NoOutput => Some(tr(
                "The output device isn't open: nothing is processed or played.",
                "O dispositivo de saída não está aberto: nada é processado nem tocado.",
            )),
            AudioStatus::NoInput => Some(tr(
                "The input device isn't open: the pedals get no signal.",
                "O dispositivo de entrada não está aberto: os pedais não recebem sinal.",
            )),
        }
    }
}

/// How busy the audio callback is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadLevel {
    Fine,
    High,
    Overloaded,
}

impl LoadLevel {
    /// From the DSP load in % of the callback period.
    pub fn of(cpu_percent: f64) -> Self {
        if cpu_percent > 80.0 {
            LoadLevel::Overloaded
        } else if cpu_percent > 50.0 {
            LoadLevel::High
        } else {
            LoadLevel::Fine
        }
    }

    pub fn color(self, palette: &Palette) -> egui::Color32 {
        match self {
            LoadLevel::Fine => palette.ok,
            LoadLevel::High => palette.warn,
            LoadLevel::Overloaded => palette.danger,
        }
    }
}

/// The live latency and load line of the Settings page.
fn load_text(buffer_ms: f32, queue_ms: f32, cpu: f64) -> String {
    trf!(
        "Round trip {buffer_ms:.1} ms + queue {queue_ms:.1} ms · DSP {cpu:.0}% of the budget",
        "Ida e volta {buffer_ms:.1} ms + fila {queue_ms:.1} ms · DSP {cpu:.0}% do tempo disponível"
    )
}

/// The error to show when `new` couldn't open a stream.
fn startup_error(input_open: bool, output_open: bool) -> Option<&'static str> {
    match (input_open, output_open) {
        (true, true) => None,
        (false, false) => Some(tr(
            "No audio device could be opened. Check the devices below and press Retry.",
            "Nenhum dispositivo de áudio pôde ser aberto. Confira os dispositivos abaixo e clique em Tentar de novo.",
        )),
        (false, true) => Some(tr(
            "The input device couldn't be opened. Check it below and press Retry.",
            "O dispositivo de entrada não pôde ser aberto. Confira-o abaixo e clique em Tentar de novo.",
        )),
        (true, false) => Some(tr(
            "The output device couldn't be opened. Check it below and press Retry.",
            "O dispositivo de saída não pôde ser aberto. Confira-o abaixo e clique em Tentar de novo.",
        )),
    }
}

fn default_device(input: bool) -> Option<String> {
    let host = cpal::default_host();
    let device = if input { host.default_input_device() } else { host.default_output_device() };
    device.map(|d| d.to_string())
}

/// CPAL enumeration can block (including when the host has no devices).
/// Run this on a worker both at startup and on Retry.
fn device_menu(input: bool, wanted: String) -> (Vec<String>, String) {
    choose_menu(list_devices(input), wanted, || default_device(input))
}

fn choose_menu(mut names: Vec<String>, wanted: String, fallback: impl FnOnce() -> Option<String>) -> (Vec<String>, String) {
    let selected = if names.contains(&wanted) { wanted } else { fallback().unwrap_or_default() };
    if !selected.is_empty() && !names.contains(&selected) {
        names.push(selected.clone()); // e.g. ALSA's non-enumerated default
    }
    (names, selected)
}

pub struct DeviceManager {
    initial_menus: Option<Receiver<[(Vec<String>, String); 2]>>,
    /// Only the real launchers opt into opening streams after initial discovery.
    initial_connection: Option<Vec<PedalInstance>>,
    pub available_inputs: Vec<String>,
    pub selected_input: String,
    pub available_outputs: Vec<String>,
    pub selected_output: String,
    input_stream: Option<cpal::Stream>,
    pub(super) input_route: Arc<InputRoute>,
    channel_preferences: std::collections::BTreeMap<String, u16>,
    input_issues: Arc<StreamIssues>,
    output_stream: Option<OutputStream>,
    input_tx: Sender<i16>,
    shared: OutputShared,
    pub buffer_frames: u32,
    /// The configured periods from the most recently joined pair (also while
    /// auditioning). Reuse this on Apply so calibration has the same baseline after restart.
    joined_buffer_estimate: Option<(u32, f32)>,
    /// Nominal round-trip buffer latency in seconds.
    pub configured_latency_secs: f32,
    switching_input: Option<Receiver<StreamResult>>,
    switching_output: Option<Receiver<StreamResult<OutputStream>>>,
    switching_buffer: Option<Receiver<RebuiltStreams>>,
    /// Manual reconfiguration invalidates a wizard measurement, even on the same devices.
    pub(super) manual_revision: u64,
    refreshing_inputs: Option<Receiver<Vec<String>>>,
    refreshing_outputs: Option<Receiver<Vec<String>>>,
    /// Why the last stream (re)build failed, shown on the Settings page and
    /// in a banner.
    pub error: Option<String>,
}

impl DeviceManager {
    pub fn new(setup: &mut AudioSetup, settings: &AppSettings) -> Self {
        let selected_input = settings.input_device.clone().unwrap_or_default();
        let selected_output = settings.output_device.clone().unwrap_or_default();
        let (input, output) = (selected_input.clone(), selected_output.clone());
        let (tx, rx) = bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send([device_menu(true, input), device_menu(false, output)]);
        });
        let error = startup_error(setup.input_stream.is_some(), setup.output_stream.is_some()).map(str::to_string);
        Self {
            initial_menus: Some(rx),
            initial_connection: None,
            available_inputs: Vec::new(),
            selected_input,
            available_outputs: Vec::new(),
            selected_output,
            input_stream: setup.input_stream.take(),
            input_route: setup.input_route.clone(),
            channel_preferences: settings.input_channels.clone(),
            input_issues: Arc::default(),
            output_stream: setup.output_stream.take(),
            input_tx: setup.input_tx.clone(),
            shared: setup.output_shared(),
            buffer_frames: settings.buffer_frames.unwrap_or(GLOBAL_CONFIG.buffer_size as u32),
            joined_buffer_estimate: None,
            configured_latency_secs: setup.configured_latency_secs,
            switching_input: None,
            switching_output: None,
            switching_buffer: None,
            manual_revision: 0,
            refreshing_inputs: None,
            refreshing_outputs: None,
            error,
        }
    }

    /// Sends the chain to the audio thread without ever blocking. The audio
    /// thread applies whole chains, so when the channel is full (no output
    /// stream is draining it: no device, or a switch in progress) the oldest
    /// pending chain is dropped to make room for this one.
    pub fn send_chain(&self, pedal_tx: &Sender<Vec<PedalInstance>>, chain: &[PedalInstance]) {
        let mut message = chain.to_vec();
        for _ in 0..16 {
            match pedal_tx.try_send(message) {
                Ok(()) => return,
                Err(crossbeam::channel::TrySendError::Full(back)) => {
                    let _ = self.shared.pedal_rx.try_recv();
                    message = back;
                }
                Err(crossbeam::channel::TrySendError::Disconnected(_)) => return,
            }
        }
    }

    /// The newest chain waiting for the audio thread (tests).
    #[cfg(test)]
    pub fn take_pending_chain(&self) -> Option<Vec<PedalInstance>> {
        self.shared.pedal_rx.try_iter().last()
    }

    /// Pauses the tab player's song (e.g. so the latency probe hears only its pulse).
    pub fn pause_song(&self) {
        self.shared.song_player.pause();
    }

    /// Sample rate of the output stream (what recordings are written at).
    pub fn output_rate(&self) -> u32 {
        self.shared.song_player.status().output_rate()
    }

    pub fn audio_running(&self) -> bool {
        self.status().is_running()
    }

    /// Queue one speaker check on the current output only. False when no
    /// output is installed; no request is saved for a later device.
    pub fn request_test_tone(&self) -> bool {
        let Some(output) = self.output_stream.as_ref().filter(|s| s.available()) else { return false };
        output.request_test_tone();
        true
    }

    /// Nonblocking cumulative stats for the installed output. `None` if
    /// there is no output or publication raced this read; poll next frame.
    pub fn output_telemetry(&self) -> Option<OutputTelemetrySnapshot> {
        self.output_stream.as_ref()?.telemetry()
    }

    /// What the streams are doing. The top bar shows `short_label()` in
    /// place of the latency and DSP load when it isn't `Running`.
    pub fn status(&self) -> AudioStatus {
        AudioStatus::from_streams(
            self.input_stream.is_some() && self.input_issues.available(),
            self.output_stream.as_ref().is_some_and(OutputStream::available),
            self.busy(),
        )
    }

    pub fn busy(&self) -> bool {
        self.initial_connection.is_some() || self.switching_input.is_some() || self.switching_output.is_some() || self.switching_buffer.is_some()
    }

    /// Called once, before the first frame. Never open hardware for a caller of
    /// `AudioApp::new` with an intentionally disconnected or offline AudioSetup.
    pub(super) fn connect_after_discovery(&mut self, chain: &[PedalInstance]) {
        self.initial_connection = Some(chain.to_vec());
        self.error = None;
    }

    /// Applies finished background work. Call every frame.
    pub fn poll(&mut self) {
        if let Some(result) = finished(&mut self.initial_menus) {
            match result {
                Ok([input, output]) => {
                    (self.available_inputs, self.selected_input) = input;
                    (self.available_outputs, self.selected_output) = output;
                    self.input_route.restore(self.channel_preferences.get(&self.selected_input).copied().unwrap_or(0));
                    if let Some(chain) = self.initial_connection.take() {
                        self.rebuild_both(self.buffer_frames, &chain, false);
                    }
                }
                Err(e) => { self.initial_connection = None; self.error = Some(e); }
            }
        }
        if let Some(result) = finished(&mut self.switching_input) {
            match result.flatten() {
                Ok(stream) => {
                    self.input_stream = Some(stream);
                    self.error = None;
                }
                Err(e) => self.error = Some(trf!("Input device: {e}", "Dispositivo de entrada: {e}")),
            }
        }
        if let Some(result) = finished(&mut self.switching_output) {
            match result.flatten() {
                Ok(stream) => {
                    self.output_stream = Some(stream);
                    self.error = None;
                }
                Err(e) => self.error = Some(trf!("Output device: {e}", "Dispositivo de saída: {e}")),
            }
        }
        if let Some(result) = finished(&mut self.switching_buffer) {
            match result {
                Ok(RebuiltStreams { input, output, buffer_estimate, menus }) => {
                    self.error = None;
                    self.joined_buffer_estimate = buffer_estimate;
                    if let Some((request, latency)) = buffer_estimate && request == self.buffer_frames {
                        self.configured_latency_secs = latency;
                    }
                    if let Some([inputs, outputs]) = menus {
                        (self.available_inputs, self.selected_input) = inputs;
                        (self.available_outputs, self.selected_output) = outputs;
                    }
                    match input {
                        Ok(stream) => self.input_stream = Some(stream),
                        Err(e) => self.error = Some(trf!("Input device: {e}", "Dispositivo de entrada: {e}")),
                    }
                    match output {
                        Ok(stream) => self.output_stream = Some(stream),
                        Err(e) => self.error = Some(trf!("Output device: {e}", "Dispositivo de saída: {e}")),
                    }
                }
                Err(e) => self.error = Some(e),
            }
        }
        if !self.busy() && let Some(e) = self.input_issues.take() {
            self.error = Some(trf!("Input device: {e}", "Dispositivo de entrada: {e}"));
        }
        if let Some(e) = self.output_stream.as_ref().and_then(OutputStream::take_error) {
            self.error = Some(trf!("Output device: {e}", "Dispositivo de saída: {e}"));
        }
        if let Some(rx) = &self.refreshing_inputs
            && let Ok(list) = rx.try_recv()
        {
            self.refreshing_inputs = None;
            self.available_inputs = list;
            if !self.selected_input.is_empty() && !self.available_inputs.contains(&self.selected_input) {
                self.available_inputs.push(self.selected_input.clone());
            }
        }
        if let Some(rx) = &self.refreshing_outputs
            && let Ok(list) = rx.try_recv()
        {
            self.refreshing_outputs = None;
            self.available_outputs = list;
            if !self.selected_output.is_empty() && !self.available_outputs.contains(&self.selected_output) {
                self.available_outputs.push(self.selected_output.clone());
            }
        }
    }

    fn fresh_input_route(&mut self) -> Arc<InputRoute> {
        self.input_route = Arc::default();
        self.input_route.restore(self.channel_preferences.get(&self.selected_input).copied().unwrap_or(0));
        self.input_route.clone()
    }

    /// Changes just the mono tap on the next input callback. No device negotiation,
    /// pedal-chain rebuild or gain change. Don't apply one interface's jack to another.
    pub(super) fn choose_input_channel(&mut self, index: u16, settings: &mut AppSettings) {
        if self.busy() || self.selected_input.is_empty() || !self.input_route.select(index) { return; }
        if index == 0 { self.channel_preferences.remove(&self.selected_input); }
        else { self.channel_preferences.insert(self.selected_input.clone(), index); }
        settings.input_channels.clone_from(&self.channel_preferences);
        save_settings(settings);
    }

    fn new_input_issues(&mut self) -> Arc<StreamIssues> {
        self.input_issues = Arc::default();
        self.input_issues.clone()
    }

    fn spawn_input(&mut self) {
        let route = self.fresh_input_route();
        let issues = self.new_input_issues();
        self.joined_buffer_estimate = None;
        let old = self.input_stream.take();
        let (tx, rx) = bounded(1);
        let (name, frames, input_tx) = (self.selected_input.clone(), self.buffer_frames, self.input_tx.clone());
        std::thread::spawn(move || {
            drop(old);
            let result = open_input_with_period(&name, frames, input_tx, route, move |e| issues.report(e));
            let _ = tx.send(result.map(|(stream, _)| stream));
        });
        self.switching_input = Some(rx);
    }

    fn spawn_output(&mut self, chain: &[PedalInstance]) {
        self.joined_buffer_estimate = None;
        let old = self.output_stream.take();
        let (tx, rx) = bounded(1);
        let (name, frames, shared, chain) =
            (self.selected_output.clone(), self.buffer_frames, self.shared.clone(), chain.to_vec());
        std::thread::spawn(move || {
            drop(old);
            let _ = tx.send(switch_output_device(&name, frames, shared, chain));
        });
        self.switching_output = Some(rx);
    }

    /// Reconnect just the guitar input, without rebuilding an output that owns a loop.
    pub(super) fn retry_input_only(&mut self) {
        if self.busy() { return; }
        self.manual_revision = self.manual_revision.wrapping_add(1);
        self.spawn_input();
    }

    pub fn switch_input(&mut self, name: String, settings: &mut AppSettings) {
        if self.busy() { return; }
        self.manual_revision = self.manual_revision.wrapping_add(1);
        self.selected_input = name;
        settings.input_device = Some(self.selected_input.clone());
        save_settings(settings);
        self.spawn_input();
    }

    pub fn switch_output(&mut self, name: String, chain: &[PedalInstance], settings: &mut AppSettings) {
        if self.busy() { return; }
        self.manual_revision = self.manual_revision.wrapping_add(1);
        self.selected_output = name;
        settings.output_device = Some(self.selected_output.clone());
        save_settings(settings);
        self.spawn_output(chain);
    }

    /// Rebuilds both streams with a new manually selected buffer size.
    pub fn set_buffer_frames(&mut self, frames: u32, chain: &[PedalInstance], settings: &mut AppSettings) {
        if self.busy() { return; }
        self.manual_revision = self.manual_revision.wrapping_add(1);
        self.remember_buffer(frames, frames as f64 / f64::from(GLOBAL_CONFIG.sample_rate), settings);
        self.rebuild_both(frames, chain, false);
    }

    /// Prefer the joined streams' configured estimate, as at next startup.
    /// If unavailable, use the measured output period as a symmetric estimate.
    pub(super) fn remember_buffer(&mut self, frames: u32, output_period_secs: f64, settings: &mut AppSettings) {
        self.buffer_frames = frames;
        self.configured_latency_secs = self.joined_buffer_estimate.filter(|(request, _)| *request == frames)
            .map_or((2.0 * output_period_secs) as f32, |(_, latency)| latency);
        settings.buffer_frames = Some(frames);
        save_settings(settings);
    }

    /// Reopen without changing the committed request, latency estimate or settings file.
    pub(super) fn preview_buffer(&mut self, frames: u32, chain: &[PedalInstance]) {
        debug_assert!(!self.busy());
        self.rebuild_both(frames, chain, false);
    }

    /// Refreshes device lists, falls back to available defaults and reopens both, all off-thread.
    pub fn retry(&mut self, chain: &[PedalInstance]) {
        if self.busy() { return; }
        self.manual_revision = self.manual_revision.wrapping_add(1);
        self.initial_menus = None;
        self.refreshing_inputs = None;
        self.refreshing_outputs = None;
        self.rebuild_both(self.buffer_frames, chain, true);
    }

    fn rebuild_both(&mut self, frames: u32, chain: &[PedalInstance], refresh: bool) {
        // Some hosts join their callback thread in Drop. Move both handles to the worker.
        let old = (self.input_stream.take(), self.output_stream.take());
        let issues = self.new_input_issues();
        let (tx, rx) = bounded(1);
        let (mut input, mut output) = (self.selected_input.clone(), self.selected_output.clone());
        let route = self.fresh_input_route();
        let preferences = refresh.then(|| self.channel_preferences.clone());
        let (input_tx, shared, chain) = (self.input_tx.clone(), self.shared.clone(), chain.to_vec());
        std::thread::spawn(move || {
            drop(old);
            let menus = refresh.then(|| [device_menu(true, input.clone()), device_menu(false, output.clone())]);
            if let Some([i, o]) = &menus {
                input.clone_from(&i.1);
                output.clone_from(&o.1);
            }
            if let Some(saved) = preferences { route.restore(saved.get(&input).copied().unwrap_or(0)); }
            let input = open_input_with_period(&input, frames, input_tx, route, move |e| issues.report(e));
            let output = switch_output_device(&output, frames, shared, chain);
            let buffer_estimate = input.as_ref().ok().zip(output.as_ref().ok())
                .map(|((_, input_period), output)| (frames, input_period + output.nominal_period_secs));
            let input = input.map(|(stream, _)| stream);
            let _ = tx.send(RebuiltStreams { input, output, buffer_estimate, menus });
        });
        self.switching_buffer = Some(rx);
    }

    pub(super) fn refresh(&mut self, input: bool) {
        if self.initial_menus.is_some() || (if input { &self.refreshing_inputs } else { &self.refreshing_outputs }).is_some() {
            return;
        }
        let (tx, rx) = bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(list_devices(input));
        });
        if input {
            self.refreshing_inputs = Some(rx);
        } else {
            self.refreshing_outputs = Some(rx);
        }
    }

    /// `(buffer ms, queue ms, CPU % of the callback period)`.
    pub fn load(&self) -> (f32, f32, f64) {
        let buffer_ms = self.configured_latency_secs * 1000.0;
        let callback_ns = self.shared.last_output_callback_ns.load(Ordering::Relaxed);
        // One callback lasts half the round trip.
        let period_ns = (self.configured_latency_secs as f64 / 2.0 * 1e9).max(1.0);
        let cpu = callback_ns as f64 / period_ns * 100.0;
        let queue_ms = INPUT_BACKLOG_SAMPLES.load(Ordering::Relaxed) as f32 * 1000.0 / GLOBAL_CONFIG.sample_rate;
        (buffer_ms, queue_ms, cpu)
    }

    /// The devices section of the Settings page.
    pub fn ui(&mut self, ui: &mut Ui, chain: &[PedalInstance], settings: &mut AppSettings) {
        let palette = Palette::of(ui.ctx());
        let status = self.status();
        // Whatever stops the audio goes first, with the button that fixes it.
        let problem = if self.busy() { None } else { self.error.clone().or(status.message().map(str::to_string)) };
        if let Some(problem) = problem {
            egui::Frame::new()
                .fill(palette.danger.gamma_multiply(0.15))
                .stroke(egui::Stroke::new(1.0_f32, palette.danger.gamma_multiply(0.6)))
                .corner_radius(egui::CornerRadius::same(5))
                .inner_margin(egui::Margin::same(style::space::S as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let text = RichText::new(format!("⚠ {problem}")).strong().color(palette.danger);
                    let mut retry = |ui: &mut Ui| {
                        if ui.button(tr("Retry", "Tentar de novo")).on_hover_text(tr("Reopen both devices", "Reabrir os dois dispositivos")).clicked() {
                            self.retry(chain);
                        }
                    };
                    // A wrapped label and a button in one row overlap, so
                    // the button goes under the text on narrow windows.
                    if ui.ctx().screen_rect().width() < style::NARROW_WIDTH {
                        ui.label(text);
                        retry(ui);
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(text);
                            retry(ui);
                        });
                    }
                });
            ui.add_space(style::space::XS);
        }
        // Room for the label column, the refresh button and the spacing,
        // so the row fits on a phone.
        let combo_width = (ui.available_width() - 140.0).clamp(120.0, 280.0);
        egui::Grid::new("device_grid").num_columns(3).spacing([12.0, 8.0]).show(ui, |ui| {
            if self.busy() { ui.disable(); } // Never start overlapping stream rebuilds.
            ui.label(tr("Input", "Entrada"));
            if self.switching_input.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr("Connecting...", "Conectando..."));
                });
            } else {
                let mut picked = None;
                egui::ComboBox::from_id_salt("input_device")
                    .selected_text(if self.selected_input.is_empty() { tr("(none)", "(nenhum)") } else { &self.selected_input })
                    .width(combo_width)
                    .show_ui(ui, |ui| {
                        for name in &self.available_inputs {
                            if ui.selectable_label(*name == self.selected_input, name).clicked() {
                                picked = Some(name.clone());
                            }
                        }
                    });
                if let Some(name) = picked {
                    self.switch_input(name, settings);
                }
            }
            if self.refreshing_inputs.is_some() {
                ui.spinner();
            } else if ui.button("🔄").on_hover_text(tr("Refresh the device list", "Atualizar a lista de dispositivos")).clicked() {
                self.refresh(true);
            }
            ui.end_row();

            ui.label(tr("Output", "Saída"));
            if self.switching_output.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr("Connecting...", "Conectando..."));
                });
            } else {
                let mut picked = None;
                egui::ComboBox::from_id_salt("output_device")
                    .selected_text(if self.selected_output.is_empty() { tr("(none)", "(nenhum)") } else { &self.selected_output })
                    .width(combo_width)
                    .show_ui(ui, |ui| {
                        for name in &self.available_outputs {
                            if ui.selectable_label(*name == self.selected_output, name).clicked() {
                                picked = Some(name.clone());
                            }
                        }
                    });
                if let Some(name) = picked {
                    self.switch_output(name, chain, settings);
                }
            }
            if self.refreshing_outputs.is_some() {
                ui.spinner();
            } else if ui.button("🔄").on_hover_text(tr("Refresh the device list", "Atualizar a lista de dispositivos")).clicked() {
                self.refresh(false);
            }
            ui.end_row();

            if matches!(status, AudioStatus::Running | AudioStatus::NoOutput) && self.input_route.count() > 1 {
                let label = ui.label(tr("Input channel", "Canal de entrada"));
                let mut index = usize::from(self.input_route.selected());
                if egui::ComboBox::from_id_salt("settings_input_channel").width(combo_width)
                    .show_index(ui, &mut index, usize::from(self.input_route.count()), |i| trf!("Input {}", "Entrada {}", i + 1))
                    .labelled_by(label.id).changed() {
                    self.choose_input_channel(index as u16, settings);
                }
                ui.label("");
                ui.end_row();
            }
            ui.label("Buffer");
            if self.switching_buffer.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr("Applying...", "Aplicando..."));
                });
            } else {
                let mut selected = self.buffer_frames;
                egui::ComboBox::from_id_salt("buffer_size")
                    .selected_text(format!(
                        "{selected} frames ({:.1} ms)",
                        selected as f32 * 1000.0 / GLOBAL_CONFIG.sample_rate
                    ))
                    .show_ui(ui, |ui| {
                        for &frames in BUFFER_SIZE_OPTIONS_FRAMES {
                            ui.selectable_value(
                                &mut selected,
                                frames,
                                format!("{frames} frames ({:.1} ms)", frames as f32 * 1000.0 / GLOBAL_CONFIG.sample_rate),
                            );
                        }
                    })
                    .response
                    .on_hover_text(tr(
                        "Smaller = less latency but more risk of crackles. The device may clamp it.",
                        "Menor = menos latência, mas mais risco de estalos. O dispositivo pode limitar o valor.",
                    ));
                if selected != self.buffer_frames {
                    self.set_buffer_frames(selected, chain, settings);
                }
            }
            ui.label("");
            ui.end_row();
        });
        // The live numbers only while both streams run; the problem box
        // above covers the rest, and the grid's spinners a switch.
        if status.is_running() {
            ui.horizontal_wrapped(|ui| {
                let (buffer_ms, queue_ms, cpu) = self.load();
                ui.colored_label(LoadLevel::of(cpu).color(&palette), load_text(buffer_ms, queue_ms, cpu));
                if ui.button(tr("Restart audio", "Reiniciar áudio")).on_hover_text(tr("Reopen both devices", "Reabrir os dois dispositivos")).clicked() {
                    self.retry(chain);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disconnected_rebuild_releases_busy_state_for_retry() {
        let (tx, rx) = bounded::<u32>(1);
        let mut job = Some(rx);
        assert!(finished(&mut job).is_none() && job.is_some());
        drop(tx);
        assert!(finished(&mut job).unwrap().is_err() && job.is_none());
    }

    #[test]
    fn onboarding_input_jack_is_per_device_and_does_not_rebuild_the_stream() {
        let (tx, _rx) = bounded(16);
        let mut setup = AudioSetup::without_audio(tx);
        let mut prefs = AppSettings::default();
        let mut devices = DeviceManager::new(&mut setup, &prefs);
        devices.initial_menus = None;
        devices.selected_input = "Interface A".into();
        let first = devices.fresh_input_route();
        first.configure(4);
        devices.choose_input_channel(2, &mut prefs);
        assert!(Arc::ptr_eq(&first, &devices.input_route) && !devices.busy());
        assert_eq!(first.selected(), 2);
        let restored: AppSettings = serde_json::from_str(&serde_json::to_string(&prefs).unwrap()).unwrap();
        assert_eq!(restored.input_channels["Interface A"], 2);
        devices.selected_input = "Interface B".into();
        let other = devices.fresh_input_route(); other.configure(2);
        assert_eq!(other.selected(), 0);
        devices.choose_input_channel(99, &mut prefs);
        assert!(!prefs.input_channels.contains_key("Interface B"));
        devices.selected_input = "Interface A".into();
        let back = devices.fresh_input_route(); back.configure(4);
        assert_eq!(back.selected(), 2);
        devices.choose_input_channel(0, &mut prefs);
        assert!(prefs.input_channels.is_empty());
    }

    #[test]
    fn onboarding_preselects_the_preferred_device_or_system_default() {
        let names = || vec!["USB".to_owned(), "HDMI".to_owned()];
        assert_eq!(choose_menu(names(), "USB".into(), || panic!("use preference")).1, "USB");
        let fallback = choose_menu(names(), "unplugged".into(), || Some("System mixer".into()));
        assert_eq!(fallback.1, "System mixer");
        assert!(fallback.0.contains(&fallback.1), "non-enumerated default must still be selectable");
        assert_eq!(choose_menu(Vec::new(), String::new(), || None), (Vec::new(), String::new()));
    }

    #[test]
    fn onboarding_waits_for_startup_without_opening_offline_audio_or_blocking() {
        let mut settings = AppSettings::default();
        let (audio, _rx) = bounded(128);
        let mut setup = AudioSetup::without_audio(audio);
        let mut devices = DeviceManager::new(&mut setup, &settings);
        assert_eq!(devices.status(), AudioStatus::Stopped); // offline is opt-in, too
        let (discovery, waiting) = bounded(1);
        devices.initial_menus = Some(waiting);
        devices.connect_after_discovery(&[]);
        for _ in 0..12 {
            devices.poll();
            assert_eq!(devices.status(), AudioStatus::Starting);
            assert!(!devices.request_test_tone());
        }
        drop(discovery); // failed worker: allow Retry instead of an endless spinner
        devices.poll();
        assert_eq!(devices.status(), AudioStatus::Stopped);
        assert!(devices.error.as_deref().is_some_and(|e| e.contains("Retry")));
        // Use the actual joined pair's estimate on Apply and subsequent startup,
        // including when the input and output accept different buffer lengths.
        devices.joined_buffer_estimate = Some((128, 0.008));
        devices.remember_buffer(128, 0.002, &mut settings);
        assert_eq!(devices.configured_latency_secs, 0.008);
        assert_eq!(settings.buffer_frames, Some(128));
    }

    #[test]
    fn onboarding_live_input_fault_reaches_ui_and_old_stream_cannot_report_into_its_replacement() {
        let (audio, _rx) = bounded(16);
        let mut setup = AudioSetup::without_audio(audio);
        let mut devices = DeviceManager::new(&mut setup, &AppSettings::default());
        devices.initial_menus = None; // isolate the error queues from host discovery
        let first = devices.new_input_issues();
        let replacement = devices.new_input_issues();
        devices.error = None;
        first.report(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        devices.poll();
        assert!(devices.error.is_none() && devices.input_issues.available());
        replacement.report(cpal::Error::with_message(cpal::ErrorKind::StreamInvalidated, "reconnect the fixture"));
        devices.poll();
        assert!(!devices.input_issues.available());
        assert!(devices.error.as_deref().is_some_and(|e| e.contains("Input device") && e.contains("reconnect the fixture")));
    }

    #[test]
    fn filters_pseudo_devices() {
        assert!(is_valid_device("USB Audio CODEC", true));
        assert!(!is_valid_device("Discard all samples", true));
        assert!(!is_valid_device("HDMI 0", true));
        assert!(is_valid_device("HDMI 0", false));
        assert!(!is_valid_device("JACK Audio Connection Kit", false));
    }

    #[test]
    fn status_follows_the_streams() {
        assert_eq!(AudioStatus::from_streams(true, true, false), AudioStatus::Running);
        assert_eq!(AudioStatus::from_streams(false, false, false), AudioStatus::Stopped);
        assert_eq!(AudioStatus::from_streams(true, false, false), AudioStatus::NoOutput);
        assert_eq!(AudioStatus::from_streams(false, true, false), AudioStatus::NoInput);
        assert_eq!(AudioStatus::from_streams(false, false, true), AudioStatus::Starting);
        assert_eq!(AudioStatus::from_streams(true, true, true), AudioStatus::Starting);
    }

    #[test]
    fn only_a_running_status_has_no_label() {
        assert!(AudioStatus::Running.is_running());
        assert_eq!(AudioStatus::Running.short_label(), None);
        assert_eq!(AudioStatus::Running.message(), None);
        assert_eq!(AudioStatus::Stopped.short_label(), Some("audio off"));
        assert_eq!(AudioStatus::Starting.message(), None);
        for status in [AudioStatus::Stopped, AudioStatus::NoOutput, AudioStatus::NoInput] {
            assert!(!status.is_running());
            assert!(status.short_label().is_some());
            assert!(status.message().is_some());
        }
    }

    #[test]
    fn load_levels_and_text() {
        assert_eq!(LoadLevel::of(0.0), LoadLevel::Fine);
        assert_eq!(LoadLevel::of(50.0), LoadLevel::Fine);
        assert_eq!(LoadLevel::of(60.0), LoadLevel::High);
        assert_eq!(LoadLevel::of(95.0), LoadLevel::Overloaded);
        let palette = Palette::dark();
        assert_eq!(LoadLevel::Overloaded.color(&palette), palette.danger);
        assert_eq!(load_text(42.66, 0.0, 3.4), "Round trip 42.7 ms + queue 0.0 ms · DSP 3% of the budget");
    }

    #[test]
    fn startup_error_names_the_missing_side() {
        assert_eq!(startup_error(true, true), None);
        assert!(startup_error(false, false).unwrap().starts_with("No audio device"));
        assert!(startup_error(false, true).unwrap().contains("input"));
        assert!(startup_error(true, false).unwrap().contains("output"));
    }
}
