//! Audio device selection, buffer size and stream rebuilds, done on
//! background threads so the UI never blocks on device negotiation.
//! Results come back through one-shot channels polled every frame.

use std::sync::atomic::Ordering;

use cpal::traits::HostTrait;
use crossbeam::channel::{Receiver, Sender, TryRecvError, bounded};
use eframe::egui::{self, RichText, Ui};

use std::sync::Arc;

use crate::backend::capture::{
    AudioSetup, INPUT_BACKLOG_SAMPLES, InputRoute, OutputShared, OutputStream, OutputTelemetrySnapshot, switch_input_monitored,
    switch_output_monitored,
};
use crate::backend::stream_fault::MonitoredStream;
use crate::frontend::style::{self, Palette};
use crate::shared::i18n::tr;
use crate::trf;
use crate::shared::config::{BUFFER_SIZE_OPTIONS_FRAMES, GLOBAL_CONFIG};
use crate::shared::pedals::PedalInstance;
use crate::shared::settings::{AppSettings, save_settings};


/// Only one worker may replace streams, even when it replaces just one side.
type InputResult = Result<(MonitoredStream, f32), String>;
type OutputResult = Result<MonitoredStream<OutputStream>, String>;

enum PendingSwitch {
    Input(Receiver<InputResult>),
    Output(Receiver<OutputResult>),
    /// Also the requested frames, to remember the joined buffer estimate.
    Both(Receiver<(InputResult, OutputResult)>, u32),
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

pub struct DeviceManager {
    pub available_inputs: Vec<String>,
    pub selected_input: String,
    pub available_outputs: Vec<String>,
    pub selected_output: String,
    input_stream: Option<cpal::Stream>,
    output_stream: Option<OutputStream>,
    /// Which hardware channel of a multichannel interface carries the guitar.
    pub(super) input_route: Arc<InputRoute>,
    channel_preferences: std::collections::BTreeMap<String, u16>,
    /// The configured periods from the most recently joined pair (also while
    /// auditioning). Reuse this on Apply so calibration has the same baseline after restart.
    joined_buffer_estimate: Option<(u32, f32)>,
    /// Manual reconfiguration invalidates a wizard measurement, even on the same devices.
    pub(super) manual_revision: u64,
    input_faults: Option<Receiver<cpal::Error>>,
    output_faults: Option<Receiver<cpal::Error>>,
    input_tx: Sender<i16>,
    shared: OutputShared,
    pub buffer_frames: u32,
    /// Nominal round-trip buffer latency in seconds.
    pub configured_latency_secs: f32,
    switching: Option<PendingSwitch>,
    refreshing_inputs: Option<Receiver<Vec<String>>>,
    refreshing_outputs: Option<Receiver<Vec<String>>>,
    /// Why the last stream (re)build failed, shown on the Settings page and
    /// in a banner.
    pub error: Option<String>,
}

impl DeviceManager {
    pub fn new(setup: &mut AudioSetup, settings: &AppSettings) -> Self {
        let mut available_inputs = list_devices(true);
        let selected_input = settings
            .input_device
            .clone()
            .filter(|name| available_inputs.contains(name))
            .or_else(|| default_device(true))
            .unwrap_or_default();
        if !selected_input.is_empty() && !available_inputs.contains(&selected_input) {
            available_inputs.push(selected_input.clone());
        }
        let mut available_outputs = list_devices(false);
        let selected_output = settings
            .output_device
            .clone()
            .filter(|name| available_outputs.contains(name))
            .or_else(|| default_device(false))
            .unwrap_or_default();
        if !selected_output.is_empty() && !available_outputs.contains(&selected_output) {
            available_outputs.push(selected_output.clone());
        }
        let error = startup_error(setup.input_stream.is_some(), setup.output_stream.is_some()).map(str::to_string);
        Self {
            available_inputs,
            selected_input,
            available_outputs,
            selected_output,
            input_stream: setup.input_stream.take(),
            output_stream: setup.output_stream.take(),
            input_route: setup.input_route.clone(),
            channel_preferences: settings.input_channels.clone(),
            joined_buffer_estimate: None,
            manual_revision: 0,
            input_faults: setup.input_faults.take(),
            output_faults: setup.output_faults.take(),
            input_tx: setup.input_tx.clone(),
            shared: setup.output_shared(),
            buffer_frames: settings.audio_buffer_frames(),
            configured_latency_secs: setup.configured_latency_secs,
            switching: None,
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
        self.shared.controls.reclaim_board_updates();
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
        self.input_stream.is_some() && self.output_stream.is_some()
    }

    /// Queue one speaker check on the current output only. False when no
    /// output is installed; no request is saved for a later device.
    pub fn request_test_tone(&self) -> bool {
        let Some(output) = self.output_stream.as_ref() else { return false };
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
        AudioStatus::from_streams(self.input_stream.is_some(), self.output_stream.is_some(), self.busy())
    }

    pub fn busy(&self) -> bool {
        self.switching.is_some()
    }

    /// Reject a competing request before it changes selections, settings or streams.
    fn begin_switch(&mut self) -> bool {
        if self.busy() || self.shared.controls.record_source().is_some() {
            return false;
        }
        // The previous attempt's error banner includes a Retry button.
        self.error = None;
        true
    }

    fn poll_switch(&mut self) {
        let Some(pending) = &self.switching else { return };
        let (result, joined) = match pending {
            PendingSwitch::Input(rx) => (rx.try_recv().map(|input| (Some(input), None)), None),
            PendingSwitch::Output(rx) => (rx.try_recv().map(|output| (None, Some(output))), None),
            PendingSwitch::Both(rx, frames) => (rx.try_recv().map(|(input, output)| (Some(input), Some(output))), Some(*frames)),
        };
        // Both opened: remember the configured round trip for this request.
        if let (Some(frames), Ok((Some(Ok((_, input_period))), Some(Ok(out))))) = (joined, &result) {
            let latency = input_period + out.stream.nominal_period_secs;
            self.joined_buffer_estimate = Some((frames, latency));
            if frames == self.buffer_frames {
                self.configured_latency_secs = latency;
            }
        }
        match result {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.error = Some(tr(
                    "The audio device change ended without a result. Press Retry.",
                    "A troca de dispositivo de áudio terminou sem resposta. Clique em Tentar de novo.",
                ).to_string());
            }
            Ok((input, output)) => {
                let keep_other_failure = (input.is_some() && output.is_none() && self.output_stream.is_none())
                    || (output.is_some() && input.is_none() && self.input_stream.is_none());
                let mut errors = Vec::new();
                if keep_other_failure && let Some(previous) = self.error.take() { errors.push(previous); }
                if let Some(input) = input {
                    match input {
                        Ok((live, _)) => {
                            self.input_stream = Some(live.stream);
                            self.input_faults = Some(live.faults);
                        }
                        Err(e) => errors.push(trf!("Input device: {e}", "Dispositivo de entrada: {e}")),
                    }
                }
                if let Some(output) = output {
                    match output {
                        Ok(live) => {
                            self.output_stream = Some(live.stream);
                            self.output_faults = Some(live.faults);
                        }
                        Err(e) => errors.push(trf!("Output device: {e}", "Dispositivo de saída: {e}")),
                    }
                }
                self.error = if errors.is_empty() {
                    // A successful single-device switch may still leave the other side closed.
                    startup_error(self.input_stream.is_some(), self.output_stream.is_some()).map(str::to_string)
                } else {
                    Some(errors.join("; "))
                };
            }
        }
        self.switching = None;
    }

    /// Applies finished background work. True once for a current stream's terminal
    /// callback (unlike a failed attempt to open a stream that was never live).
    pub fn poll(&mut self) -> bool {
        self.poll_switch();
        for (pending, available, selected) in [
            (&mut self.refreshing_inputs, &mut self.available_inputs, &self.selected_input),
            (&mut self.refreshing_outputs, &mut self.available_outputs, &self.selected_output),
        ] {
            let Some(rx) = pending else { continue };
            match rx.try_recv() {
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => {} // Keep the last list; allow another refresh.
                Ok(mut list) => {
                    if !selected.is_empty() && !list.contains(selected) {
                        list.push(selected.clone());
                    }
                    *available = list;
                }
            }
            *pending = None;
        }
        let mut reasons = Vec::new();
        // Only the failed side. Never tear a stream down in its callback.
        if let Some(error) = self.input_faults.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.input_faults = None;
            self.input_stream = None;
            reasons.push(trf!("Input device stopped: {error}", "O dispositivo de entrada parou: {error}"));
        }
        if let Some(error) = self.output_faults.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.output_faults = None;
            self.output_stream = None;
            reasons.push(trf!("Output device stopped: {error}", "O dispositivo de saída parou: {error}"));
        }
        if reasons.is_empty() { return false; }
        reasons.push(tr("Check the device and press Retry.", "Confira o dispositivo e clique em Tentar de novo.").into());
        self.error = Some(reasons.join(" "));
        true
    }

    pub fn switch_input(&mut self, name: String, settings: &mut AppSettings) {
        if !self.begin_switch() {
            return;
        }
        self.manual_revision = self.manual_revision.wrapping_add(1);
        self.selected_input = name;
        settings.input_device = Some(self.selected_input.clone());
        save_settings(settings);
        self.spawn_input();
    }

    fn spawn_input(&mut self) {
        self.input_stream = None;
        self.input_faults = None;
        self.joined_buffer_estimate = None;
        let route = self.fresh_input_route();
        let (tx, rx) = bounded(1);
        let (name, frames, input_tx) = (self.selected_input.clone(), self.buffer_frames, self.input_tx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(switch_input_monitored(&name, frames, input_tx, route));
        });
        self.switching = Some(PendingSwitch::Input(rx));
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

    /// Reconnect just the guitar input, without rebuilding an output that owns a loop.
    pub(super) fn retry_input_only(&mut self) {
        if !self.begin_switch() { return; }
        self.manual_revision = self.manual_revision.wrapping_add(1);
        self.spawn_input();
    }

    /// Called once, before the first frame, by launchers that start without
    /// streams: open the saved/default devices on the worker.
    pub(super) fn connect_after_discovery(&mut self, chain: &[PedalInstance]) {
        if self.begin_switch() {
            self.rebuild_both(self.buffer_frames, chain);
        }
    }

    pub fn switch_output(&mut self, name: String, chain: &[PedalInstance], settings: &mut AppSettings) {
        if !self.begin_switch() {
            return;
        }
        self.manual_revision = self.manual_revision.wrapping_add(1);
        self.joined_buffer_estimate = None;
        self.selected_output = name;
        settings.output_device = Some(self.selected_output.clone());
        save_settings(settings);
        self.output_stream = None;
        self.output_faults = None;
        let (tx, rx) = bounded(1);
        let (name, frames, shared, chain) =
            (self.selected_output.clone(), self.buffer_frames, self.shared.clone(), chain.to_vec());
        std::thread::spawn(move || {
            let _ = tx.send(switch_output_monitored(&name, frames, shared, chain));
        });
        self.switching = Some(PendingSwitch::Output(rx));
    }

    /// Rebuilds both streams with a new buffer size.
    pub fn set_buffer_frames(&mut self, frames: u32, chain: &[PedalInstance], settings: &mut AppSettings) {
        if !self.begin_switch() {
            return;
        }
        self.manual_revision = self.manual_revision.wrapping_add(1);
        self.remember_buffer(frames, frames as f64 / f64::from(GLOBAL_CONFIG.sample_rate), settings);
        self.rebuild_both(frames, chain);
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
        if self.begin_switch() {
            self.rebuild_both(frames, chain);
        }
    }

    /// Reopens both streams (after an error, or a device was plugged in).
    pub fn retry(&mut self, chain: &[PedalInstance]) {
        if !self.begin_switch() {
            return;
        }
        self.manual_revision = self.manual_revision.wrapping_add(1);
        self.available_inputs = list_devices(true);
        self.available_outputs = list_devices(false);
        if !self.available_inputs.contains(&self.selected_input) {
            self.selected_input = default_device(true).unwrap_or_default();
        }
        if !self.available_outputs.contains(&self.selected_output) {
            self.selected_output = default_device(false).unwrap_or_default();
        }
        self.rebuild_both(self.buffer_frames, chain);
    }

    fn rebuild_both(&mut self, frames: u32, chain: &[PedalInstance]) {
        self.input_stream = None;
        self.input_faults = None;
        self.output_stream = None;
        self.output_faults = None;
        let route = self.fresh_input_route();
        let (tx, rx) = bounded(1);
        let (input, output) = (self.selected_input.clone(), self.selected_output.clone());
        let (input_tx, shared, chain) = (self.input_tx.clone(), self.shared.clone(), chain.to_vec());
        std::thread::spawn(move || {
            let input_res = switch_input_monitored(&input, frames, input_tx, route);
            let output_res = switch_output_monitored(&output, frames, shared, chain);
            let _ = tx.send((input_res, output_res));
        });
        self.switching = Some(PendingSwitch::Both(rx, frames));
    }

    pub(super) fn refresh(&mut self, input: bool) {
        if (if input { &self.refreshing_inputs } else { &self.refreshing_outputs }).is_some() {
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
        let recording = self.shared.controls.record_source().is_some();
        if recording {
            ui.colored_label(palette.warn, tr(
                "Stop recording before changing devices or the buffer size.",
                "Pare a gravação antes de trocar o dispositivo ou o tamanho do buffer.",
            ));
        }
        // Room for the label column, the refresh button and the spacing,
        // so the row fits on a phone.
        let combo_width = (ui.available_width() - 140.0).clamp(120.0, 280.0);
        egui::Grid::new("device_grid").num_columns(3).spacing([12.0, 8.0]).show(ui, |ui| {
            if self.busy() || recording {
                ui.disable();
            }
            ui.label(tr("Input", "Entrada"));
            if matches!(self.switching, Some(PendingSwitch::Input(_))) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr("Connecting...", "Conectando..."));
                });
            } else {
                let mut picked = None;
                egui::ComboBox::from_id_salt("input_device")
                    .selected_text(if self.selected_input.is_empty() { tr("(none)", "(nenhum)") } else { &self.selected_input })
                    .width(combo_width)
                    .truncate()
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
            } else if style::icon_button(ui, egui::Button::new("🔄"), tr("Refresh input devices", "Atualizar dispositivos de entrada")).clicked() {
                self.refresh(true);
            }
            ui.end_row();

            ui.label(tr("Output", "Saída"));
            if matches!(self.switching, Some(PendingSwitch::Output(_))) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr("Connecting...", "Conectando..."));
                });
            } else {
                let mut picked = None;
                egui::ComboBox::from_id_salt("output_device")
                    .selected_text(if self.selected_output.is_empty() { tr("(none)", "(nenhum)") } else { &self.selected_output })
                    .width(combo_width)
                    .truncate()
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
            } else if style::icon_button(ui, egui::Button::new("🔄"), tr("Refresh output devices", "Atualizar dispositivos de saída")).clicked() {
                self.refresh(false);
            }
            ui.end_row();

            ui.label("Buffer");
            if matches!(self.switching, Some(PendingSwitch::Both(..))) {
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
        // A multichannel interface: which input carries the guitar (no stream rebuild).
        if matches!(self.status(), AudioStatus::Running | AudioStatus::NoOutput) {
            let count = self.input_route.count();
            if count > 1 {
                let mut index = usize::from(self.input_route.selected());
                if egui::ComboBox::new("settings_input_channel", tr("Input channel", "Canal de entrada")).width(95.0)
                    .show_index(ui, &mut index, usize::from(count), |i| trf!("Input {}", "Entrada {}", i + 1)).changed() {
                    self.choose_input_channel(index as u16, settings);
                }
            }
        }
        // The live numbers only while both streams run; the problem box
        // above covers the rest, and the grid's spinners a switch.
        if self.status().is_running() {
            ui.horizontal_wrapped(|ui| {
                let (buffer_ms, queue_ms, cpu) = self.load();
                ui.colored_label(LoadLevel::of(cpu).color(&palette), load_text(buffer_ms, queue_ms, cpu));
                if ui.add_enabled(!recording, egui::Button::new(tr("Restart audio", "Reiniciar áudio"))).on_hover_text(tr("Reopen both devices", "Reabrir os dois dispositivos")).clicked() {
                    self.retry(chain);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // DeviceManager::new enumerates host devices. Use only the channel-backed audio state here.
    fn offline_manager() -> DeviceManager {
        let setup = AudioSetup::without_audio(bounded(1).0);
        DeviceManager {
            available_inputs: vec!["input".into()],
            selected_input: "input".into(),
            available_outputs: vec!["output".into()],
            selected_output: "output".into(),
            input_stream: None,
            output_stream: None,
            input_route: Arc::default(),
            channel_preferences: Default::default(),
            joined_buffer_estimate: None,
            manual_revision: 0,
            input_faults: None,
            output_faults: None,
            input_tx: setup.input_tx.clone(),
            shared: setup.output_shared(),
            buffer_frames: GLOBAL_CONFIG.buffer_size as u32,
            configured_latency_secs: setup.configured_latency_secs,
            switching: None,
            refreshing_inputs: None,
            refreshing_outputs: None,
            error: None,
        }
    }

    #[test]
    fn pending_switch_rejects_all_stream_requests() {
        fn check<T>(switch: fn(Receiver<T>) -> PendingSwitch, result: T, errors: &[&str]) {
            let mut devices = offline_manager();
            let mut settings = AppSettings::default();
            let (frames, latency) = (devices.buffer_frames, devices.configured_latency_secs);
            let (tx, rx) = bounded(1);
            devices.switching = Some(switch(rx));
            devices.error = Some("current error".into());
            devices.poll(); // Connected but empty: the original worker still owns the switch.
            assert_eq!(devices.status(), AudioStatus::Starting);

            devices.switch_input("other input".into(), &mut settings);
            devices.switch_output("other output".into(), &[], &mut settings);
            devices.set_buffer_frames(frames / 2, &[], &mut settings);
            devices.retry(&[]);
            assert_eq!(settings, AppSettings::default());
            assert_eq!(devices.selected_input, "input");
            assert_eq!(devices.selected_output, "output");
            assert_eq!((devices.buffer_frames, devices.configured_latency_secs), (frames, latency));
            assert_eq!(devices.error.as_deref(), Some("current error"));

            assert!(tx.try_send(result).is_ok()); // No competing request replaced this receiver.
            drop(tx);
            devices.retry(&[]); // Even a ready result must be applied before the next request.
            devices.poll();
            assert!(!devices.busy());
            let error = devices.error.as_deref().unwrap();
            assert!(errors.iter().all(|&expected| error.contains(expected)));
        }

        check(PendingSwitch::Input, Err("input failed".into()), &["input failed"]);
        check(PendingSwitch::Output, Err("output failed".into()), &["output failed"]);
        check(
            |rx| PendingSwitch::Both(rx, 256),
            (Err("input failed".into()), Err("output failed".into())),
            &["input failed", "output failed"],
        );
    }

    #[test]
    fn recording_cannot_be_interrupted_by_a_device_or_buffer_change() {
        let mut devices = offline_manager();
        let mut settings = AppSettings::default();
        devices.shared.controls.set_record_source(Some(crate::backend::controls::RecordSource::Mix));
        let frames = devices.buffer_frames;
        devices.switch_input("other input".into(), &mut settings);
        devices.switch_output("other output".into(), &[], &mut settings);
        devices.set_buffer_frames(frames / 2, &[], &mut settings);
        devices.retry(&[]);
        assert_eq!(settings, AppSettings::default());
        assert_eq!((devices.selected_input.as_str(), devices.selected_output.as_str()), ("input", "output"));
        assert_eq!(devices.buffer_frames, frames);
        assert!(!devices.busy());
        devices.shared.controls.set_record_source(None);
        assert!(devices.begin_switch());
    }

    #[test]
    fn a_failure_on_the_other_side_survives_a_pending_switch() {
        let mut devices = offline_manager();
        let (input, irx) = bounded(1);
        devices.switching = Some(PendingSwitch::Input(irx));
        let (output, orx) = crate::backend::stream_fault::FaultSink::channel();
        devices.output_faults = Some(orx);
        output.report(cpal::Error::with_message(cpal::ErrorKind::DeviceNotAvailable, "fixture output lost"));
        assert!(devices.poll());
        assert!(input.send(Err("fixture input refused".into())).is_ok());
        assert!(!devices.poll());
        let banner = devices.error.as_deref().unwrap();
        assert!(banner.contains("fixture output lost") && banner.contains("fixture input refused"));
    }

    /// Opt-in integration test; requires only the process-local null PCM fixture from the handoff.
    #[cfg(target_os = "linux")]
    #[test]
    fn virtual_stream_faults_drop_only_the_failed_side_and_retry() {
        if std::env::var_os("GVA_TEST_NULL_STREAMS").is_none() { return; }
        let (tx, _rx) = bounded(256);
        let mut setup = crate::backend::capture::start_audio_processing(tx).unwrap();
        let (input, irx) = crate::backend::stream_fault::FaultSink::channel();
        let (output, orx) = crate::backend::stream_fault::FaultSink::channel();
        // Leave the real streams playing. Inject the same errors the driver
        // callback would post, with no physical unplug or system audio change.
        setup.input_faults = Some(irx);
        setup.output_faults = Some(orx);
        let mut manager = DeviceManager::new(&mut setup, &AppSettings::default());
        assert!(manager.audio_running());
        output.report(cpal::ErrorKind::Xrun.into());
        assert!(!manager.poll());
        assert_eq!(manager.status(), AudioStatus::Running);
        input.report(cpal::ErrorKind::DeviceNotAvailable.into());
        assert!(manager.poll());
        assert_eq!(manager.status(), AudioStatus::NoInput);
        output.report(cpal::ErrorKind::StreamInvalidated.into());
        assert!(manager.poll());
        assert_eq!(manager.status(), AudioStatus::Stopped);
        manager.retry(&[]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while manager.busy() && std::time::Instant::now() < deadline {
            manager.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        input.report(cpal::ErrorKind::DeviceNotAvailable.into()); // retired stream
        assert!(!manager.poll());
        assert!(manager.audio_running() && manager.error.is_none());
        assert_eq!(manager.status(), AudioStatus::Running);
    }

    #[test]
    fn disconnected_switch_releases_retry() {
        fn disconnected<T>() -> Receiver<T> {
            let (tx, rx) = bounded(1);
            drop(tx);
            rx
        }
        for switch in [
            PendingSwitch::Input(disconnected()),
            PendingSwitch::Output(disconnected()),
            PendingSwitch::Both(disconnected(), 256),
        ] {
            let mut devices = offline_manager();
            devices.switching = Some(switch);
            devices.poll();
            assert_eq!(devices.status(), AudioStatus::Stopped);
            let error = devices.error.clone().expect("disconnected worker should report an error");
            devices.poll();
            assert_eq!(devices.error.as_ref(), Some(&error));
            // Exercise Retry's admission check, not its hardware discovery.
            assert!(devices.begin_switch());
            assert!(devices.error.is_none());
        }
    }

    #[test]
    fn disconnected_refresh_keeps_the_list_and_stream_error() {
        let mut devices = offline_manager();
        devices.error = Some("stream error".into());
        let (tx, rx) = bounded(1);
        devices.refreshing_inputs = Some(rx.clone());
        devices.refreshing_outputs = Some(rx);
        devices.poll();
        assert!(devices.refreshing_inputs.is_some() && devices.refreshing_outputs.is_some());
        drop(tx);
        devices.poll();
        assert!(devices.refreshing_inputs.is_none() && devices.refreshing_outputs.is_none());
        assert_eq!(devices.available_inputs, ["input"]);
        assert_eq!(devices.available_outputs, ["output"]);
        assert_eq!(devices.error.as_deref(), Some("stream error"));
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

    #[test]
    fn onboarding_input_jack_is_per_device_and_does_not_rebuild_the_stream() {
        let (tx, _rx) = bounded(16);
        let mut setup = AudioSetup::without_audio(tx);
        let mut prefs = AppSettings::default();
        let mut devices = DeviceManager::new(&mut setup, &prefs);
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

}
