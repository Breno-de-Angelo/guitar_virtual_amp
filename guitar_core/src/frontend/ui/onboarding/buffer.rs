//! A reversible buffer audition. Only a successful, explicitly requested apply
//! changes the preference. The state machine has no device, UI or settings I/O.

use std::time::{Duration, Instant};

use crate::backend::capture::OutputTelemetrySnapshot as Snapshot;
use crate::shared::config::BUFFER_SIZE_OPTIONS_FRAMES;

fn candidates() -> impl Iterator<Item = u32> {
    BUFFER_SIZE_OPTIONS_FRAMES.iter().copied().filter(|n| (64..=1024).contains(n))
}

const OPEN_LIMIT: Duration = Duration::from_secs(8);
const WARMUP: Duration = Duration::from_millis(500);
const WARM_LIMIT: Duration = Duration::from_secs(4);
const MEASURE: Duration = Duration::from_millis(1200);
const MEASURE_LIMIT: Duration = Duration::from_secs(5);
const MIN_CALLBACKS: u64 = 12;
const MAX_LOAD: f64 = 80.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Measurement {
    callbacks: u64,
    frames: u64,
    rate: u32,
    load: f64,
    xruns: u64,
    over_budget: u64,
    starved: u64,
    missing_frames: u64,
    host_errors: u64,
}

impl Measurement {
    fn between(a: Snapshot, b: Snapshot) -> Option<Self> {
        if a.sample_rate != b.sample_rate || b.callbacks <= a.callbacks {
            return None;
        }
        Some(Self {
            load: b.load_percent_since(&a)?, // checks stream identity; weighted by actual frames
            callbacks: b.callbacks - a.callbacks,
            frames: b.frames - a.frames,
            rate: b.sample_rate,
            xruns: b.driver_xruns.checked_sub(a.driver_xruns)?,
            over_budget: b.over_budget_callbacks.checked_sub(a.over_budget_callbacks)?,
            starved: b.starved_callbacks.checked_sub(a.starved_callbacks)?,
            missing_frames: b.starved_frames.checked_sub(a.starved_frames)?,
            host_errors: b.other_stream_errors.checked_sub(a.other_stream_errors)?,
        })
    }

    fn mean_frames(self) -> f64 {
        self.frames as f64 / self.callbacks as f64
    }
    fn period(self) -> f64 {
        self.mean_frames() / f64::from(self.rate)
    }

    fn enough(self, elapsed: Duration) -> bool {
        let audio_secs = self.frames as f64 / f64::from(self.rate);
        // A burst followed by a long stall isn't a healthy stream. Allow one callback of
        // quantization at the UI sampling boundary and modest host/clock jitter.
        let wall_secs = elapsed.as_secs_f64();
        elapsed >= MEASURE
            && self.callbacks >= MIN_CALLBACKS
            && audio_secs >= MEASURE.as_secs_f64()
            && (audio_secs - wall_secs).abs() <= 0.1 * wall_secs + self.period()
    }

    fn stable(self) -> bool {
        self.callbacks >= MIN_CALLBACKS
            && self.rate != 0
            && self.frames as f64 >= MEASURE.as_secs_f64() * f64::from(self.rate)
            && self.load <= MAX_LOAD
            && self.xruns == 0
            && self.over_budget == 0
            && self.starved == 0
            && self.missing_frames == 0
            && self.host_errors == 0
    }

    fn same_output(self, other: Self) -> bool {
        // Drivers can vary their callback lengths. Don't accept a materially different
        // negotiated block on apply, but don't require identical window boundaries either.
        self.rate == other.rate
            && (self.mean_frames() - other.mean_frames()).abs() <= (self.mean_frames() * 0.05).max(1.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Problem {
    Open,
    Timeout,
    NoData,
    Replaced,
    Host,
    Unstable,
    DifferentBlock,
}

#[derive(Clone, Copy, Debug)]
struct Row {
    request: u32,
    result: Result<Measurement, Problem>,
}

fn recommendation(rows: &[Row]) -> Option<(u32, Measurement)> {
    rows.iter().filter_map(|row| Some((row.request, row.result.ok()?))).filter(|(_, m)| m.stable()).min_by(
        |(a, x), (b, y)| {
            x.period()
                .total_cmp(&y.period())
                // Identical effective blocks aren't a latency improvement. Prefer a tested
                // request that actually matches the host over a smaller, clamped alias.
                .then_with(|| {
                    (f64::from(*a) - x.mean_frames()).abs().total_cmp(&(f64::from(*b) - y.mean_frames()).abs())
                })
                .then_with(|| a.cmp(b))
        },
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Test(u32),
    Apply(u32),
}

impl Target {
    fn frames(self) -> u32 {
        match self {
            Self::Test(n) | Self::Apply(n) => n,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterRestore {
    Stop,
    Next,
    Review,
}

#[derive(Clone, Copy, Debug, Default)]
enum Phase {
    #[default]
    Idle,
    Opening(Target, Instant),
    Warming(Target, Instant, Snapshot),
    Measuring(Target, Instant, Snapshot),
    Restoring {
        after: AfterRestore,
        since: Instant,
        sent: bool,
    },
    Review,
    Applied,
    Example,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    Cancelled,
    Changed,
    RestoreFailed,
    ApplyFailed(Problem),
}

/// Just the inputs needed by one tick. A missed atomic publication is None, not zero activity.
#[derive(Clone, Copy)]
struct Audio {
    busy: bool,
    running: bool,
    revision: u64,
    stats: Option<Snapshot>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    None,
    Open(u32),
    Restore,
    Commit(u32, f64),
}

#[derive(Default)]
pub(super) struct BufferTrial {
    phase: Phase,
    rows: Vec<Row>,
    revision: u64,
    notice: Option<Notice>,
}

impl BufferTrial {
    pub(super) fn in_flight(&self) -> bool {
        matches!(self.phase, Phase::Opening(..) | Phase::Warming(..) | Phase::Measuring(..) | Phase::Restoring { .. })
    }

    fn start(&mut self, now: Instant, audio: Audio) -> Action {
        if !audio.running || audio.busy || !matches!(self.phase, Phase::Idle | Phase::Review | Phase::Applied) {
            return Action::None;
        }
        self.rows.clear();
        self.notice = None;
        self.revision = audio.revision;
        self.next(now)
    }

    fn apply(&mut self, now: Instant, audio: Audio) -> Action {
        if !matches!(self.phase, Phase::Review) || audio.busy || !audio.running || audio.revision != self.revision {
            return Action::None;
        }
        let Some((n, _)) = recommendation(&self.rows) else { return Action::None };
        self.open(now, Target::Apply(n))
    }

    fn open(&mut self, now: Instant, target: Target) -> Action {
        self.phase = Phase::Opening(target, now);
        Action::Open(target.frames())
    }

    fn next(&mut self, now: Instant) -> Action {
        match candidates().nth(self.rows.len()) {
            Some(n) => self.open(now, Target::Test(n)),
            None => self.restore(now, AfterRestore::Review, false),
        }
    }

    fn restore(&mut self, now: Instant, after: AfterRestore, busy: bool) -> Action {
        self.phase = Phase::Restoring { after, since: now, sent: !busy };
        if busy { Action::None } else { Action::Restore }
    }

    fn leave(&mut self, now: Instant, busy: bool) -> Action {
        // Apply is an explicit acceptance, not another audition. A quick Next after Apply
        // must still finish validation offscreen; the in-page Cancel button can revoke it.
        match self.phase {
            Phase::Opening(Target::Apply(_), _)
            | Phase::Warming(Target::Apply(_), _, _)
            | Phase::Measuring(Target::Apply(_), _, _) => Action::None,
            _ => self.stop(now, busy),
        }
    }

    fn stop(&mut self, now: Instant, busy: bool) -> Action {
        match &mut self.phase {
            // Don't launch a second worker against the same hardware. Continue rolling back
            // after navigation, including when the candidate hasn't finished opening yet.
            Phase::Restoring { after, .. } => {
                if *after == AfterRestore::Next {
                    *after = AfterRestore::Stop;
                    self.notice = Some(Notice::Cancelled);
                }
                Action::None
            }
            Phase::Opening(..) | Phase::Warming(..) | Phase::Measuring(..) => {
                self.notice = Some(Notice::Cancelled);
                self.restore(now, AfterRestore::Stop, busy)
            }
            _ => Action::None, // already on the original or an explicitly accepted buffer
        }
    }

    fn finish(&mut self, target: Target, result: Result<Measurement, Problem>, now: Instant, audio: Audio) -> Action {
        match target {
            Target::Test(request) => {
                self.rows.push(Row { request, result });
                if result.is_ok_and(Measurement::stable) {
                    return self.next(now);
                }
                // Recover the user's known configuration before trying the next candidate.
                // If a driver call itself timed out, end this run rather than piling up opens.
                let more = self.rows.len() < candidates().count() && !audio.busy;
                self.restore(now, if more { AfterRestore::Next } else { AfterRestore::Review }, audio.busy)
            }
            Target::Apply(request) => {
                let checked = result.and_then(|m| {
                    if !m.stable() {
                        return Err(Problem::Unstable);
                    }
                    match recommendation(&self.rows) {
                        Some((n, expected)) if n == request && expected.same_output(m) => Ok(m),
                        _ => Err(Problem::DifferentBlock),
                    }
                });
                match checked {
                    Ok(m) => {
                        self.phase = Phase::Applied;
                        Action::Commit(request, m.period())
                    }
                    Err(e) => {
                        self.notice = Some(Notice::ApplyFailed(e));
                        self.restore(now, AfterRestore::Stop, audio.busy)
                    }
                }
            }
        }
    }

    fn advance(&mut self, now: Instant, audio: Audio) -> Action {
        if matches!(self.phase, Phase::Idle | Phase::Example) {
            return Action::None;
        }
        if self.revision != audio.revision {
            // A manual device/size change or Retry always wins. A single-sided switch may
            // still have the other side at a trial size: restore using the *current* preference.
            self.revision = audio.revision;
            self.notice = Some(Notice::Changed);
            self.rows.clear();
            if matches!(self.phase, Phase::Review | Phase::Applied) {
                self.phase = Phase::Idle;
            } else {
                return self.restore(now, AfterRestore::Stop, audio.busy);
            }
        }
        match self.phase {
            Phase::Opening(target, since) => {
                if now - since >= OPEN_LIMIT {
                    return self.finish(target, Err(Problem::Timeout), now, audio);
                }
                if !audio.busy {
                    if !audio.running {
                        return self.finish(target, Err(Problem::Open), now, audio);
                    }
                    if let Some(s) = audio.stats {
                        self.phase = Phase::Warming(target, now, s);
                    }
                }
            }
            Phase::Warming(target, since, first) | Phase::Measuring(target, since, first) => {
                let warming = matches!(self.phase, Phase::Warming(..));
                let elapsed = now - since;
                if !audio.running || audio.busy {
                    return self.finish(target, Err(Problem::Open), now, audio);
                }
                if elapsed >= if warming { WARM_LIMIT } else { MEASURE_LIMIT } {
                    let reason = if audio.stats.is_some_and(|s| s.other_stream_errors > 0) {
                        Problem::Host
                    } else {
                        Problem::NoData
                    };
                    return self.finish(target, Err(reason), now, audio);
                }
                let Some(s) = audio.stats else { return Action::None };
                if s.stream_id != first.stream_id || s.sample_rate != first.sample_rate {
                    return self.finish(target, Err(Problem::Replaced), now, audio);
                }
                if warming {
                    if s.other_stream_errors != 0 {
                        return self.finish(target, Err(Problem::Host), now, audio);
                    }
                    if elapsed >= WARMUP && s.callbacks.saturating_sub(first.callbacks) >= 3 {
                        self.phase = Phase::Measuring(target, now, s); // exclude all warm-up work/xruns/starvation
                    }
                } else if let Some(m) = Measurement::between(first, s)
                    && m.enough(elapsed)
                {
                    return self.finish(target, Ok(m), now, audio);
                }
            }
            Phase::Restoring { after, since, sent } => {
                // A native driver call cannot safely be killed. Keep servicing the rollback
                // when it returns, but never wait on the UI or start a competing worker.
                let after = if now - since >= OPEN_LIMIT && after == AfterRestore::Next {
                    // An unusually slow rollback ends the test; do not resume opening new
                    // candidates minutes later if the driver eventually comes back.
                    AfterRestore::Review
                } else {
                    after
                };
                if audio.busy {
                    self.phase = Phase::Restoring { after, since, sent };
                    return Action::None;
                }
                if !sent {
                    return self.restore(now, after, false);
                }
                if !audio.running || audio.stats.is_some_and(|s| s.other_stream_errors != 0) {
                    self.phase = Phase::Idle;
                    self.notice = Some(Notice::RestoreFailed);
                } else if audio.stats.is_some_and(|s| s.callbacks > 0) {
                    match after {
                        AfterRestore::Stop => self.phase = Phase::Idle,
                        AfterRestore::Review => self.phase = Phase::Review,
                        AfterRestore::Next => return self.next(now),
                    }
                } else if now - since >= OPEN_LIMIT {
                    self.phase = Phase::Idle;
                    self.notice = Some(Notice::RestoreFailed);
                }
            }
            Phase::Idle | Phase::Review | Phase::Applied | Phase::Example => {}
        }
        Action::None
    }

    /// Fixed, non-interactive example for offscreen renders. No stream or setting is touched.
    pub(super) fn set_snapshot(&mut self) {
        if !matches!(self.phase, Phase::Idle | Phase::Review | Phase::Applied | Phase::Example) {
            return;
        }
        self.phase = Phase::Example;
        self.notice = None;
        self.rows = candidates()
            .zip([76.0, 36.0, 24.0, 18.0, 17.0])
            .map(|(n, load)| {
                let frames = 61_440; // 1.28 s at 48 kHz; last request is clamped to 512
                let failed = u64::from(n == 64);
                Row {
                    request: n,
                    result: Ok(Measurement {
                        callbacks: frames / u64::from(n.min(512)),
                        frames,
                        rate: 48_000,
                        load,
                        xruns: failed,
                        over_budget: failed * 2,
                        starved: failed,
                        missing_frames: failed * 16,
                        host_errors: 0,
                    }),
                }
            })
            .collect();
    }
}

// Device and egui adapter. Keep sampling in tick, not in the presence/visibility of a widget.
use crate::frontend::devices::DeviceManager;
use crate::frontend::style::{self, Palette};
use crate::shared::i18n::tr;
use crate::shared::pedals::PedalInstance;
use crate::shared::settings::AppSettings;
use crate::trf;
use eframe::egui;

impl Audio {
    fn read(devices: &DeviceManager) -> Self {
        Self {
            busy: devices.busy(),
            running: devices.audio_running(),
            revision: devices.manual_revision,
            stats: devices.output_telemetry(),
        }
    }
}

impl Problem {
    fn text(self) -> &'static str {
        match self {
            Self::Open => tr("Could not open both devices", "Não foi possível abrir os dois dispositivos"),
            Self::Timeout => tr("Device did not respond in time", "O dispositivo não respondeu a tempo"),
            Self::NoData => tr("Not enough continuous audio", "Áudio contínuo insuficiente"),
            Self::Replaced => tr("Output changed during the test", "A saída mudou durante o teste"),
            Self::Host => tr("Output driver reported an error", "O driver de saída informou um erro"),
            Self::Unstable => tr("No longer stable", "Não está mais estável"),
            Self::DifferentBlock => tr("Output block changed", "O bloco de saída mudou"),
        }
    }
}

impl BufferTrial {
    fn execute(action: Action, devices: &mut DeviceManager, chain: &[PedalInstance], settings: &mut AppSettings) {
        match action {
            Action::Open(n) => devices.preview_buffer(n, chain),
            Action::Restore => devices.preview_buffer(devices.buffer_frames, chain),
            Action::Commit(n, period) => devices.remember_buffer(n, period, settings),
            Action::None => {}
        }
    }

    /// Call after DeviceManager::poll every frame, including outside onboarding.
    pub(super) fn tick(&mut self, devices: &mut DeviceManager, chain: &[PedalInstance], settings: &mut AppSettings) {
        if matches!(self.phase, Phase::Idle | Phase::Example) {
            return;
        }
        let action = self.advance(Instant::now(), Audio::read(devices));
        Self::execute(action, devices, chain, settings);
    }

    /// Navigation rejects unfinished trials; a previously confirmed Apply finishes in tick.
    pub(super) fn cancel(&mut self, devices: &mut DeviceManager, chain: &[PedalInstance]) {
        if self.leave(Instant::now(), devices.busy()) == Action::Restore {
            devices.preview_buffer(devices.buffer_frames, chain);
        }
    }

    pub(super) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        devices: &mut DeviceManager,
        chain: &[PedalInstance],
        settings: &mut AppSettings,
    ) {
        let now = Instant::now();
        let palette = Palette::of(ui.ctx());
        let audio = Audio::read(devices);
        let mut action = Action::None;
        let total = candidates().count();
        if let Some(notice) = self.notice {
            let text = match notice {
                Notice::Cancelled => tr("Test cancelled. Nothing was saved.", "Teste cancelado. Nada foi salvo.").into(),
                Notice::Changed => tr("Audio settings changed. Run a new test for these devices.", "Os ajustes de áudio mudaram. Faça um novo teste com estes dispositivos.").into(),
                Notice::RestoreFailed => tr("Could not restore audio. Your saved setting is unchanged. Reconnect the device and retry.", "Não foi possível restaurar o áudio. O ajuste salvo não mudou. Reconecte o dispositivo e tente de novo.").into(),
                Notice::ApplyFailed(e) => trf!("Not applied: {}. Your saved setting is unchanged.", "Não aplicado: {}. O ajuste salvo não mudou.", e.text()),
            };
            ui.label(text);
        }
        match self.phase {
            Phase::Idle => {
                ui.label(tr("Try 64, 128, 256, 512 and 1024 frames with your current pedals. Play normally; audio pauses briefly between sizes.", "Teste 64, 128, 256, 512 e 1024 frames com os pedais atuais. Toque normalmente; o áudio pausa por um instante entre tamanhos."));
                ui.label(tr("Nothing is saved until you choose Apply.", "Nada é salvo até você escolher Aplicar."));
                if audio.running && !audio.busy {
                    if ui.button(tr("Test buffer sizes", "Testar tamanhos de buffer")).clicked() {
                        action = self.start(now, audio);
                    }
                } else if audio.busy {
                    ui.label(tr(
                        "Connecting audio… You can skip this step.",
                        "Conectando o áudio… Você pode pular esta etapa.",
                    ));
                } else {
                    ui.label(tr("The test needs both an input and an output. Connect them and retry, or skip this step.", "O teste precisa de entrada e saída. Conecte os dispositivos e tente de novo, ou pule esta etapa."));
                }
                if !audio.busy
                    && (!audio.running || matches!(self.notice, Some(Notice::RestoreFailed)))
                    && ui.button(tr("Retry audio", "Tentar áudio de novo")).clicked()
                {
                    devices.retry(chain);
                }
            }
            Phase::Opening(target, _) | Phase::Warming(target, _, _) | Phase::Measuring(target, _, _) => {
                let n = target.frames();
                let stage = match self.phase {
                    Phase::Opening(..) => tr("Opening devices", "Abrindo dispositivos"),
                    Phase::Warming(..) => tr("Warming up", "Aquecendo"),
                    _ => tr("Measuring callbacks", "Medindo os callbacks"),
                };
                let part = match target {
                    Target::Test(_) => trf!("Test {} of {total}", "Teste {} de {total}", self.rows.len() + 1),
                    Target::Apply(_) => tr("Checking before applying", "Verificando antes de aplicar").into(),
                };
                ui.strong(trf!("{part}: {n} frames", "{part}: {n} frames"));
                ui.label(stage);
                if matches!(target, Target::Test(_)) {
                    ui.add(egui::ProgressBar::new(self.rows.len() as f32 / total as f32));
                }
                if ui.button(tr("Cancel and restore", "Cancelar e restaurar")).clicked() {
                    action = self.stop(now, audio.busy);
                }
            }
            Phase::Restoring { since, after, .. } => {
                ui.label(if now - since >= OPEN_LIMIT {
                    tr(
                        "Still waiting for the audio driver. You can leave; your saved setting is unchanged.",
                        "Ainda aguardando o driver de áudio. Você pode sair; o ajuste salvo não mudou.",
                    )
                } else {
                    tr("Restoring your previous buffer…", "Restaurando seu buffer anterior…")
                });
                if after == AfterRestore::Next && ui.button(tr("Stop testing", "Parar o teste")).clicked() {
                    action = self.stop(now, audio.busy);
                }
            }
            Phase::Review | Phase::Applied | Phase::Example => {
                let example = matches!(self.phase, Phase::Example);
                if let Some((n, m)) = recommendation(&self.rows) {
                    let heading = if matches!(self.phase, Phase::Applied) {
                        trf!("Applied: {n} frames", "Aplicado: {n} frames")
                    } else {
                        trf!("Recommended request: {n} frames", "Pedido recomendado: {n} frames")
                    };
                    ui.colored_label(palette.ok, egui::RichText::new(heading).strong());
                    ui.label(trf!("Stable in this test: {:.0} frames per output callback on average ({:.2} ms). This is not round-trip latency.", "Estável neste teste: média de {:.0} frames por callback de saída ({:.2} ms). Não é a latência de ida e volta.", m.mean_frames(), 1000.0 * m.period()));
                    if !matches!(self.phase, Phase::Applied) {
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_enabled(
                                    !example && audio.running && !audio.busy,
                                    egui::Button::new(trf!("Apply {n} frames", "Aplicar {n} frames")),
                                )
                                .clicked()
                            {
                                action = self.apply(now, audio);
                            }
                            if ui
                                .add_enabled(!example, egui::Button::new(tr("Keep current", "Manter o atual")))
                                .clicked()
                            {
                                *self = Self::default();
                            }
                        });
                    }
                } else {
                    ui.strong(tr("No stable size found", "Nenhum tamanho estável encontrado"));
                    ui.label(tr(
                        "Your previous setting was restored. You can skip this step or try again.",
                        "Seu ajuste anterior foi restaurado. Você pode pular esta etapa ou testar de novo.",
                    ));
                }
                if ui
                    .add_enabled(
                        !example && audio.running && !audio.busy,
                        egui::Button::new(tr("Test again", "Testar de novo")),
                    )
                    .clicked()
                {
                    action = self.start(now, audio);
                }
            }
        }
        if !self.rows.is_empty() && !matches!(self.phase, Phase::Idle) {
            self.results_ui(ui, &palette);
        }
        Self::execute(action, devices, chain, settings);
    }

    fn results_ui(&self, ui: &mut egui::Ui, palette: &Palette) {
        ui.add_space(style::space::XS);
        egui::Grid::new("onboarding_buffer_results").striped(true).spacing([8.0, 3.0]).show(ui, |ui| {
            for label in [tr("Request", "Pedido"), tr("Output¹", "Saída¹"), tr("DSP", "DSP"), tr("Result", "Resultado")]
            {
                ui.strong(label);
            }
            ui.end_row();
            for row in &self.rows {
                ui.label(row.request.to_string());
                match row.result {
                    Ok(m) => {
                        ui.label(format!("{:.0} / {:.2} ms", m.mean_frames(), m.period() * 1000.0));
                        ui.label(format!("{:.0}%", m.load));
                        if m.stable() {
                            ui.colored_label(palette.ok, tr("Stable", "Estável"));
                        } else {
                            ui.colored_label(palette.warn, tr("Unstable", "Instável"));
                        }
                    }
                    Err(_) => {
                        ui.label("—");
                        ui.label("—");
                        ui.colored_label(palette.warn, tr("No result", "Sem resultado"));
                    }
                }
                ui.end_row();
            }
        });
        ui.small(tr(
            "¹ Mean output block in frames / period in ms. The device may use a different size than requested.",
            "¹ Bloco médio de saída em frames / período em ms. O dispositivo pode usar um tamanho diferente do pedido.",
        ));
        ui.collapsing(tr("Callback counts and errors", "Contagem de callbacks e erros"), |ui| {
            ui.label(tr("Stable means at most 80% average callback load and zero events below. Not all drivers report underruns.", "Estável significa até 80% de carga média no callback e zero ocorrências abaixo. Nem todo driver informa underruns."));
            for row in &self.rows {
                let n = row.request;
                match row.result {
                    Ok(m) => { ui.label(trf!("{n}: {} callbacks · {} reported output underruns · {} over budget · {} short on input ({} frames missing) · {} other host errors", "{n}: {} callbacks · {} underruns de saída informados · {} acima do tempo · {} com falta de entrada ({} frames ausentes) · {} outros erros do driver", m.callbacks, m.xruns, m.over_budget, m.starved, m.missing_frames, m.host_errors)); }
                    Err(e) => { ui.label(format!("{n}: {}", e.text())); }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank(id: u64, rate: u32) -> Snapshot {
        Snapshot {
            stream_id: id,
            sample_rate: rate,
            callbacks: 0,
            frames: 0,
            work_ns: 0,
            last_frames: 0,
            last_callback_ns: 0,
            over_budget_callbacks: 0,
            starved_callbacks: 0,
            starved_frames: 0,
            driver_xruns: 0,
            other_stream_errors: 0,
        }
    }

    /// A series of actual callbacks. The UI sees only the cumulative snapshot at each poll.
    fn batch(mut s: Snapshot, count: u64, block: u32, percent: u32) -> Snapshot {
        s.last_frames = block;
        s.last_callback_ns = u64::from(block) * 10_000_000 * u64::from(percent) / u64::from(s.sample_rate);
        s.frames += count * u64::from(block);
        s.work_ns += count * s.last_callback_ns;
        s.callbacks += count;
        if percent > 100 {
            s.over_budget_callbacks += count;
        }
        s
    }

    fn live(s: Snapshot) -> Audio {
        Audio { busy: false, running: true, revision: 0, stats: Some(s) }
    }
    fn original() -> Audio {
        live(batch(blank(999, 48_000), 1, 1024, 20))
    }

    fn row(request: u32, actual: u32, load: u32) -> Row {
        let first = blank(1, 48_000);
        let last = batch(first, 61_440 / u64::from(actual), actual, load);
        Row { request, result: Ok(Measurement::between(first, last).unwrap()) }
    }

    #[test]
    fn actual_variable_blocks_and_negotiated_rate_determine_load() {
        let mut a = batch(blank(1, 44_100), 40, 441, 105);
        a.driver_xruns = 2;
        a.starved_callbacks = 5;
        a.starved_frames = 100;
        let b = batch(batch(a, 20, 441, 10), 50, 882, 50);
        let m = Measurement::between(a, b).unwrap();
        assert_eq!((m.callbacks, m.frames, m.mean_frames()), (70, 52_920, 756.0));
        assert!((m.period() * 1000.0 - 17.142857).abs() < 0.000001);
        assert!((m.load - 43.333333).abs() < 0.000001); // 520 ms work / 1200 ms of output
        assert!(m.enough(MEASURE) && m.stable());
        assert_eq!(Measurement::between(a, a), None);
        assert_eq!(Measurement::between(a, Snapshot { stream_id: 2, ..b }), None);
        assert_eq!(Measurement::between(a, Snapshot { sample_rate: 48_000, ..b }), None);
        assert_eq!(Measurement::between(b, a), None);
    }

    #[test]
    fn a_quiet_mean_does_not_hide_a_single_missed_deadline_or_other_fault() {
        let good = row(128, 128, 80).result.unwrap();
        assert!(good.stable());
        for bad in [
            Measurement { load: 80.01, ..good },
            Measurement { xruns: 1, ..good },
            Measurement { over_budget: 1, ..good },
            Measurement { starved: 1, missing_frames: 1, ..good },
            Measurement { host_errors: 1, ..good },
            Measurement { callbacks: 1, ..good },
        ] {
            let rows = [Row { request: 64, result: Ok(bad) }, Row { request: 128, result: Err(Problem::Open) }];
            assert_eq!(recommendation(&rows), None);
            assert_eq!(recommendation(&[rows[0], row(512, 512, 40)]).unwrap().0, 512);
        }
        // A sparse stream can have low callback load despite failing to supply continuous sound.
        assert!(!good.enough(Duration::from_secs(3)));
        assert!(!(Measurement { frames: good.frames * 3, ..good }).enough(MEASURE)); // not real-time playback
        assert!(!good.enough(MEASURE - Duration::from_millis(1)));
    }

    #[test]
    fn slow_clamped_host_must_deliver_twelve_real_callbacks() {
        let now = Instant::now();
        // 64 requested, but this host gives 4096 frames at 32 kHz (128 ms per callback).
        let a = blank(6, 32_000);
        let mut t = BufferTrial { phase: Phase::Measuring(Target::Test(64), now, a), ..Default::default() };
        assert_eq!(t.advance(now + Duration::from_millis(1280), live(batch(a, 10, 4096, 25))), Action::None);
        assert!(t.rows.is_empty(), "enough elapsed time, but only ten callbacks");
        assert_eq!(t.advance(now + Duration::from_millis(1536), live(batch(a, 12, 4096, 25))), Action::Open(128));
        let (requested, m) = recommendation(&t.rows).unwrap();
        assert_eq!((requested, m.callbacks, m.mean_frames(), m.period(), m.load), (64, 12, 4096.0, 0.128, 25.0));
    }

    #[test]
    fn clamp_aliases_do_not_claim_lower_latency() {
        let rows = [row(64, 256, 15), row(128, 256, 20), row(256, 256, 35), row(512, 512, 10)];
        assert_eq!(recommendation(&rows).unwrap().0, 256);
        assert_eq!(recommendation(&rows[..2]).unwrap().0, 128); // closest tested request
        assert_eq!(recommendation(&[rows[0], row(512, 128, 40)]).unwrap().0, 512); // shorter real period
    }

    /// Advance the virtual clock and feed a fresh output stream. No sleeps, devices or files.
    fn audition(t: &mut BufferTrial, now: &mut Instant, id: u64, block: u32, load: u32, xrun: u64) -> Action {
        let first = blank(id, 48_000);
        assert_eq!(t.advance(*now, live(first)), Action::None);
        let mut warm = batch(first, 24_000u64.div_ceil(u64::from(block)), block, 102);
        warm.driver_xruns = 3; // start-up glitches are not part of the measurement
        warm.starved_callbacks = 3;
        warm.starved_frames = 18;
        *now += WARMUP;
        assert_eq!(t.advance(*now, live(warm)), Action::None);
        assert!(matches!(t.phase, Phase::Measuring(..)));
        let mut end = batch(warm, 61_440 / u64::from(block), block, load);
        end.driver_xruns += xrun;
        *now += Duration::from_millis(1280);
        t.advance(*now, live(end))
    }

    #[test]
    fn synthetic_trial_restores_then_saves_only_a_revalidated_explicit_apply() {
        let mut t = BufferTrial::default();
        let mut now = Instant::now();
        let mut action = t.start(now, original());
        for (n, actual, load, xruns) in
            [(64, 128, 62, 1), (128, 256, 48, 0), (256, 256, 36, 0), (512, 512, 25, 0), (1024, 512, 22, 0)]
        {
            assert_eq!(action, Action::Open(n));
            action = audition(&mut t, &mut now, u64::from(n), actual, load, xruns);
            let m = t.rows.last().unwrap().result.unwrap();
            eprintln!(
                "request {n}, actual {:.0}, callbacks {}, period {:.3} ms, load {:.2}%, reported xruns {}",
                m.mean_frames(),
                m.callbacks,
                m.period() * 1000.0,
                m.load,
                m.xruns
            );
            assert_eq!((m.mean_frames(), m.xruns, m.over_budget, m.starved), (f64::from(actual), xruns, 0, 0));
            if n == 64 || n == 1024 {
                // unstable candidate and end of trial: first restore
                assert_eq!(action, Action::Restore);
                assert_eq!(t.apply(now, original()), Action::None);
                action = t.advance(now, original());
            }
        }
        assert_eq!(action, Action::None);
        assert!(matches!(t.phase, Phase::Review));
        assert_eq!(recommendation(&t.rows).unwrap().0, 256);
        assert_eq!(t.leave(now, false), Action::None); // review never changed the preference
        assert_eq!(t.apply(now, original()), Action::Open(256));
        assert_eq!(t.leave(now, true), Action::None); // explicit Apply may complete offscreen
        assert_eq!(audition(&mut t, &mut now, 12345, 256, 35, 0), Action::Commit(256, 256.0 / 48_000.0));
        assert_eq!(t.advance(now, original()), Action::None); // exactly one commit
    }

    #[test]
    fn failed_apply_rolls_back_an_unstable_or_differently_negotiated_stream() {
        for (block, xruns, reason) in [(128, 1, Problem::Unstable), (512, 0, Problem::DifferentBlock)] {
            let mut now = Instant::now();
            let mut t = BufferTrial { phase: Phase::Review, rows: vec![row(128, 128, 40)], ..Default::default() };
            assert_eq!(t.apply(now, original()), Action::Open(128));
            assert_eq!(audition(&mut t, &mut now, 87, block, 30, xruns), Action::Restore);
            assert_eq!(t.notice, Some(Notice::ApplyFailed(reason)));
            assert_eq!(t.advance(now, original()), Action::None);
            assert!(matches!(t.phase, Phase::Idle));
        }
    }

    #[test]
    fn cancellation_and_driver_timeouts_drain_before_rollback() {
        let now = Instant::now();
        let mut t = BufferTrial::default();
        let waiting = Audio { busy: true, running: false, stats: None, ..original() };
        assert_eq!(t.start(now, waiting), Action::None);
        assert_eq!(t.start(now, Audio { busy: false, ..waiting }), Action::None);
        assert_eq!(t.start(now, original()), Action::Open(64));
        assert_eq!(t.leave(now, true), Action::None); // pending native open can't be safely preempted
        assert_eq!(t.start(now, original()), Action::None); // restarting cannot discard the rollback
        assert_eq!(t.advance(now + OPEN_LIMIT, waiting), Action::None);
        assert_eq!(t.advance(now + OPEN_LIMIT, original()), Action::Restore);
        assert_eq!(t.leave(now + OPEN_LIMIT, true), Action::None); // don't enqueue a second reopen
        assert_eq!(t.advance(now + OPEN_LIMIT, original()), Action::None);
        assert!(matches!(t.phase, Phase::Idle));

        assert_eq!(t.start(now, original()), Action::Open(64));
        assert_eq!(t.advance(now + OPEN_LIMIT, waiting), Action::None);
        assert_eq!(t.rows[0].result, Err(Problem::Timeout));
        assert_eq!(t.advance(now + OPEN_LIMIT, original()), Action::Restore);
        let disconnected = Audio { busy: false, ..waiting };
        assert_eq!(t.advance(now + OPEN_LIMIT, disconnected), Action::None);
        assert_eq!(t.notice, Some(Notice::RestoreFailed));
    }

    #[test]
    fn insufficient_callbacks_and_lost_streams_never_become_a_recommendation() {
        let now = Instant::now();
        let start = blank(1, 48_000);
        for (duration, s, reason) in [
            (MEASURE_LIMIT, Some(start), Problem::NoData),
            (MEASURE_LIMIT, None, Problem::NoData),
            (MEASURE, Some(blank(2, 48_000)), Problem::Replaced),
        ] {
            let mut t = BufferTrial { phase: Phase::Measuring(Target::Test(64), now, start), ..Default::default() };
            assert_eq!(t.advance(now + duration, Audio { stats: s, ..original() }), Action::Restore);
            assert_eq!(t.rows[0].result, Err(reason));
            assert_eq!(recommendation(&t.rows), None);
        }
        let mut t = BufferTrial { phase: Phase::Warming(Target::Test(64), now, start), ..Default::default() };
        assert_eq!(t.advance(now + WARM_LIMIT, live(start)), Action::Restore);
        assert_eq!(t.rows[0].result, Err(Problem::NoData));
    }

    #[test]
    fn manual_changes_win_and_snapshot_cannot_control_audio() {
        let now = Instant::now();
        let changed = Audio { revision: 1, ..original() };
        let mut t = BufferTrial { phase: Phase::Review, rows: vec![row(128, 128, 40)], ..Default::default() };
        assert_eq!(t.apply(now, changed), Action::None);
        assert_eq!(t.advance(now, changed), Action::None);
        assert!(t.rows.is_empty());
        assert_eq!(t.notice, Some(Notice::Changed));
        t.start(now, changed);
        assert_eq!(t.advance(now, Audio { revision: 2, ..changed }), Action::Restore);
        t.set_snapshot(); // cannot erase a pending rollback
        assert!(matches!(t.phase, Phase::Restoring { .. }));
        let mut t = BufferTrial::default();
        t.set_snapshot();
        assert_eq!(recommendation(&t.rows).unwrap().0, 128);
        assert_eq!(t.advance(now, changed), Action::None);
        assert_eq!(t.apply(now, original()), Action::None);
        assert_eq!(t.start(now, original()), Action::None);
    }
}
