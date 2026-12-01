//! First-run sound check. A step is a bookmark, not a prerequisite: a player
//! without hardware can leave, finish, or resume without inventing test results.

mod buffer;
mod channels;
mod devices;
mod latency;
#[cfg(test)]
mod tests;
mod tone;

use std::time::Instant;

use eframe::egui::{self, RichText, Ui};

use crate::frontend::devices::{AudioStatus, DeviceManager};
use crate::frontend::gui::Page;
use crate::frontend::lib::latency::ProbeState;
use crate::frontend::style::{self, Palette, space};
use crate::frontend::ui::widgets::MeterState;
use crate::shared::i18n::tr;
use crate::shared::pedals::{PedalDescription, PedalInstance};
use crate::shared::settings::{AppSettings, save_settings};
use crate::trf;

const RAIL_WIDTH: f32 = 190.0;

/// Use solid pairs for selected controls. Amber text on a translucent amber
/// selection is hard to read, especially for the first language choice.
fn selected_colors(ui: &mut Ui, p: &Palette) {
    ui.visuals_mut().selection.bg_fill = p.accent;
    ui.visuals_mut().selection.stroke.color = p.on_accent;
}

fn setup_palette(ctx: &egui::Context) -> Palette {
    let mut p = Palette::of(ctx);
    if !p.dark {
        p.warn = p.warn.lerp_to_gamma(p.text, 0.22);
        p.ok = p.ok.lerp_to_gamma(p.text, 0.22);
    }
    p
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Step {
    Devices = 1,
    Buffer,
    Latency,
    Tone,
    Finish,
}

impl Step {
    const ALL: [Self; 5] = [Self::Devices, Self::Buffer, Self::Latency, Self::Tone, Self::Finish];

    fn saved(value: u8) -> Self {
        Self::ALL
            .get(usize::from(value.saturating_sub(1)))
            .copied()
            .unwrap_or(Self::Devices)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Devices => tr("Devices", "Dispositivos"),
            Self::Buffer => "Buffer",
            Self::Latency => tr("Practice timing", "Tempo da prática"),
            Self::Tone => tr("Starter tone", "Timbre inicial"),
            Self::Finish => tr("Summary", "Resumo"),
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Self::Devices => tr("Connect your guitar", "Conecte sua guitarra"),
            Self::Buffer => tr("Find a stable buffer", "Encontre um buffer estável"),
            Self::Latency => tr("Line up practice feedback", "Acerte o tempo da prática"),
            Self::Tone => tr("Find your first sound", "Escolha seu primeiro timbre"),
            Self::Finish => tr("Your setup", "Sua configuração"),
        }
    }
}

/// Synthetic values are reachable only through the explicit offscreen-render hook.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum View {
    #[default]
    Live,
    Example,
    WithoutAudio,
}

#[derive(Clone, Copy)]
enum Nav {
    Go(Step),
    Later,
    Finish(Page),
}

pub(crate) enum ChainAction {
    Restore,
    Preview(Vec<PedalInstance>),
    Load(&'static str),
}
pub(crate) enum ProbeAction {
    Prepare,
    Start,
    Cancel,
    Use(f32),
}

#[derive(Default)]
pub(crate) struct SetupOutput {
    pub chain: Option<ChainAction>,
    pub probe: Option<ProbeAction>,
    pub page: Option<Page>,
    pub toggle_mute: bool,
    pub levels_changed: bool,
}

pub(crate) struct SetupFrame<'a> {
    pub devices: &'a mut DeviceManager,
    pub chain: &'a [PedalInstance],
    pub settings: &'a mut AppSettings,
    pub meter: MeterState,
    pub muted: bool,
    pub recording: bool,
    /// Isolate the physical return before asking the player to connect it.
    pub probe_prepared: bool,
    pub probe: &'a ProbeState,
    pub preset_name: Option<&'a str>,
}

pub(crate) struct Onboarding {
    pub open: bool,
    pub writer: crate::shared::settings::setup_save::SetupWriter,
    pub save_error: Option<String>,
    step: Step,
    view: View,
    buffer: buffer::BufferTrial,
    channels: channels::ChannelGuide,
    tone: tone::StarterTone,
    tone_sent: Option<Instant>,
}

impl Onboarding {
    pub fn new(settings: &AppSettings) -> Self {
        Self {
            open: !settings.onboarding_done,
            writer: Default::default(),
            save_error: None,
            step: Step::saved(settings.onboarding_step),
            view: View::Live,
            buffer: Default::default(),
            channels: Default::default(),
            tone: Default::default(),
            tone_sent: None,
        }
    }

    pub fn reopen(&mut self, settings: &mut AppSettings) {
        self.open = true;
        self.view = View::Live;
        self.channels = Default::default();
        self.step = Step::saved(settings.onboarding_step);
        self.tone_sent = None;
        settings.onboarding_done = false;
        settings.onboarding_step = self.step as u8;
        self.writer.queue(settings);
    }

    pub fn defer_saves(&self) -> bool {
        self.open || self.buffer.in_flight()
    }

    pub fn snapshot(&mut self, step: u8, no_audio: bool) {
        self.channels = Default::default();
        self.open = true;
        self.step = Step::saved(step);
        self.view = if no_audio { View::WithoutAudio } else { View::Example };
        if !no_audio && self.step == Step::Buffer {
            self.buffer.set_snapshot();
        }
    }

    pub fn tick(&mut self, devices: &mut DeviceManager, chain: &[PedalInstance], settings: &mut AppSettings) {
        let diagnostic = self.open && self.step == Step::Devices && self.view == View::Live
            && matches!(devices.status(), AudioStatus::Running | AudioStatus::NoOutput);
        devices.input_route.survey(diagnostic && devices.input_route.count() > 1);
        if self.buffer.in_flight() || (self.open && self.step == Step::Buffer) {
            self.buffer.tick(devices, chain, settings);
        }
    }

    pub fn feed_input(&mut self, samples: &[f32], rate: u32) {
        if self.open && self.step == Step::Tone {
            self.tone.feed_input(samples, rate);
        }
    }

    fn status(&self, io: &SetupFrame<'_>) -> AudioStatus {
        if self.view == View::Example {
            AudioStatus::Running
        } else {
            io.devices.status()
        }
    }

    fn device_name<'a>(&self, io: &'a SetupFrame<'_>, input: bool) -> &'a str {
        match self.view {
            View::Example if input => tr("USB interface · instrument", "Interface USB · instrumento"),
            View::Example => tr("USB interface · headphones", "Interface USB · fones"),
            View::WithoutAudio => tr("(none)", "(nenhum)"),
            View::Live => {
                let name = if input {
                    &io.devices.selected_input
                } else {
                    &io.devices.selected_output
                };
                if !name.is_empty() {
                    name
                } else if io.devices.busy() {
                    tr("System default", "Padrão do sistema")
                } else {
                    tr("(none)", "(nenhum)")
                }
            }
        }
    }

    fn navigate(&mut self, nav: Nav, io: &mut SetupFrame<'_>, out: &mut SetupOutput) {
        if matches!(nav, Nav::Go(s) if s == self.step) {
            return;
        }
        if self.step == Step::Devices {
            self.channels = Default::default();
            io.devices.input_route.survey(false);
        }
        if self.step == Step::Buffer {
            self.buffer.cancel(io.devices, io.chain);
        }
        if self.step == Step::Tone && self.tone.leave() {
            out.chain = Some(ChainAction::Restore);
        }
        if self.step == Step::Latency && (io.probe_prepared || !matches!(io.probe, ProbeState::Idle)) {
            out.probe = Some(ProbeAction::Cancel);
        }
        match nav {
            Nav::Go(step) => {
                self.step = step;
                io.settings.onboarding_step = step as u8;
                io.settings.onboarding_done = false;
            }
            Nav::Later => {
                self.open = false;
                io.settings.onboarding_step = self.step as u8;
                io.settings.onboarding_done = true;
            }
            Nav::Finish(page) => {
                self.open = false;
                io.settings.onboarding_step = 0;
                io.settings.onboarding_done = true;
                out.page = Some(page);
            }
        }
        if self.view == View::Live {
            save_settings(io.settings);
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, mut io: SetupFrame<'_>) -> SetupOutput {
        let palette = setup_palette(ctx);
        let wide = ctx.screen_rect().width() >= style::NARROW_WIDTH;
        let n = self.step as u8;
        // Make the normal first-install path end with a playable tone. Never give
        // Continue this meaning on an existing or edited board; offer a real Skip.
        let first_tone = (self.step == Step::Tone && io.chain.is_empty() && io.preset_name.is_none() && !io.recording)
            .then(|| self.tone.selected_preset())
            .flatten();
        let mut accept = None;
        let mut nav = None;
        let mut out = SetupOutput::default();
        egui::TopBottomPanel::bottom("setup_footer")
            .frame(
                egui::Frame::new()
                    .fill(palette.panel)
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ctx, |ui| {
                if let Some(error) = &self.save_error {
                    ui.colored_label(palette.danger, error);
                }
                ui.horizontal_wrapped(|ui| {
                    if wide {
                        ui.add_space(RAIL_WIDTH + space::XL - space::M);
                    }
                    if n > 1 && ui.button(tr("Back", "Voltar")).clicked() {
                        nav = Some(Nav::Go(Step::saved(n - 1)));
                    }
                    let next = if first_tone.is_some() {
                        tr("Use tone & continue", "Usar timbre e continuar")
                    } else if n == 5 {
                        tr("Finish setup", "Concluir")
                    } else {
                        tr("Continue", "Continuar")
                    };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(next).strong().color(palette.on_accent))
                                .fill(palette.accent),
                        )
                        .clicked()
                    {
                        accept = first_tone;
                        nav = Some(if n == 5 {
                            Nav::Finish(Page::Pedalboard)
                        } else {
                            Nav::Go(Step::saved(n + 1))
                        });
                    }
                    if first_tone.is_some() && ui.button(tr("Skip", "Pular")).clicked() {
                        nav = Some(Nav::Go(Step::Finish));
                    }
                    if ui
                        .button(tr("Later", "Depois"))
                        .on_hover_text(tr(
                            "Resume this step from Settings or F1",
                            "Retomar esta etapa em Ajustes ou F1",
                        ))
                        .clicked()
                    {
                        nav = Some(Nav::Later);
                    }
                    // Only when it fits on the row: wrapped, it lands under the step rail.
                    let hint = tr("Every check is optional.", "Todas as verificações são opcionais.");
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let hint_width = ui.fonts(|f| f.layout_no_wrap(hint.to_owned(), font, egui::Color32::WHITE).size().x);
                    // A wrapping row reports its full width as available; measure what's left of it.
                    let left = ui.max_rect().right() - ui.cursor().min.x - ui.spacing().item_spacing.x;
                    if wide && left >= hint_width {
                        ui.label(hint);
                    }
                });
            });
        if wide {
            egui::SidePanel::left("setup_steps")
                .exact_width(RAIL_WIDTH)
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(palette.panel)
                        .inner_margin(egui::Margin::same(16)),
                )
                .show(ctx, |ui| {
                    selected_colors(ui, &palette);
                    ui.add_space(space::M);
                    ui.label(
                        RichText::new("GUITAR VIRTUAL AMP")
                            .small()
                            .strong()
                            .color(palette.accent),
                    );
                    ui.heading(tr("Sound check", "Passagem de som"));
                    ui.add_space(space::XL);
                    for step in Step::ALL {
                        let label = format!("{:02}   {}", step as u8, step.label());
                        if ui
                            .add_sized(
                                [ui.available_width(), 38.0],
                                egui::Button::new(label).selected(self.step == step),
                            )
                            .clicked()
                        {
                            nav = Some(Nav::Go(step));
                        }
                    }
                    ui.add_space(space::L);
                    ui.label(
                        RichText::new(tr(
                            "Back here anytime: Settings or F1.",
                            "Volte quando quiser: Ajustes ou F1.",
                        ))
                        .color(palette.text_dim),
                    );
                });
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette.background).inner_margin(egui::Margin::same(if wide { 24 } else { 12 })))
            .show(ctx, |ui| {
                selected_colors(ui, &palette);
                // Scroll the body, never the exit/navigation controls. The step-specific ID
                // prevents a long calibration explanation from scrolling the next step away.
                egui::ScrollArea::vertical().id_salt(("setup_body", n)).auto_shrink([false, false]).show(ui, |ui| {
                    let width = ui.available_width().min(690.0);
                    ui.set_max_width(width);
                    ui.label(RichText::new(trf!("SOUND CHECK   /   {n} OF 5", "PASSAGEM DE SOM   /   {n} DE 5")).strong().color(palette.accent));
                    ui.add(egui::ProgressBar::new(f32::from(n) / 5.0).fill(palette.accent).desired_width(width).desired_height(4.0));
                    ui.add_space(space::S);
                    ui.label(RichText::new(self.step.heading()).size(if wide { 28.0 } else { 23.0 }).strong());
                    if !wide { ui.small(tr("Continue without running a check, or resume later in Settings.", "Continue sem fazer o teste ou retome depois em Ajustes.")); }
                    ui.add_space(space::M);
                    style::card_frame(&palette).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        // A Looper description restored while stopped has no live sample
                        // buffer to lose. It must not disable Retry on a disconnected rig.
                        let has_loop = matches!(io.devices.status(), AudioStatus::Running | AudioStatus::NoInput)
                            && io.chain.iter().any(|p| matches!(p.description, PedalDescription::Looper(_)));
                        let protected = has_loop || io.recording;
                        if protected && matches!(self.step, Step::Devices | Step::Buffer | Step::Tone) {
                            ui.colored_label(palette.warn, tr("Your recording or Looper is protected. Restarting the output or replacing the board can erase a live loop; you can skip this check.", "Sua gravação ou Looper está protegido. Reiniciar a saída ou substituir a pedaleira pode apagar um loop ativo; você pode pular este teste."));
                        }
                        match self.step {
                            Step::Devices => self.devices_ui(ui, &mut io, protected, &mut out),
                            Step::Buffer => {
                                ui.label(tr("A smaller buffer feels quicker under your fingers. Too small, and the sound can break up.", "Um buffer menor responde mais rápido ao toque. Pequeno demais, o som pode falhar."));
                                ui.add_space(space::S);
                                ui.add_enabled_ui(!protected, |ui| self.buffer.ui(ui, io.devices, io.chain, io.settings));
                            }
                            Step::Latency => self.latency_ui(ui, &io, &mut out),
                            Step::Tone => {
                                let ready = self.status(&io).is_running() && !io.muted && !self.buffer.in_flight();
                                ui.add_enabled_ui(!protected, |ui| {
                                    out.chain = self.tone.ui(ui, io.settings, ready).map(|a| match a {
                                        tone::ToneAction::Original => ChainAction::Restore,
                                        tone::ToneAction::Audition(chain) => ChainAction::Preview(chain),
                                        tone::ToneAction::Use(name) => ChainAction::Load(name),
                                    });
                                });
                            }
                            Step::Finish => self.summary_ui(ui, &io, &mut nav),
                        }
                    });
                    if self.step != Step::Devices {
                        ui.add_space(space::S);
                        ui.horizontal_wrapped(|ui| {
                            output_switch(ui, io.muted, &mut out);
                            if !self.status(&io).is_running() && ui.button(tr("Choose devices", "Escolher dispositivos")).clicked() {
                                nav = Some(Nav::Go(Step::Devices));
                            }
                        });
                    }
                    if self.view == View::Example {
                        ui.small(tr("Illustrative device readings", "Leituras ilustrativas de dispositivos"));
                    }
                });
            });
        if let Some(nav) = nav {
            self.navigate(nav, &mut io, &mut out);
        }
        if let Some(name) = accept {
            out.chain = Some(ChainAction::Load(name));
        }
        out
    }

    fn summary_ui(&self, ui: &mut Ui, io: &SetupFrame<'_>, nav: &mut Option<Nav>) {
        let status = self.status(io);
        ui.strong(if status.is_running() && !io.muted {
            tr("Audio is running", "O áudio está ativo")
        } else if status.is_running() {
            tr("Output is muted", "A saída está muda")
        } else {
            tr("Audio isn't ready yet", "O áudio ainda não está pronto")
        });
        if !status.is_running() {
            ui.label(tr(
                "You can explore the app offline. Return to Devices to connect or retry.",
                "Explore o app sem áudio. Volte a Dispositivos para conectar ou tentar de novo.",
            ));
        }
        let (input, output) = (self.device_name(io, true), self.device_name(io, false));
        ui.label(trf!("Input: {input}", "Entrada: {input}"));
        ui.label(trf!("Output: {output}", "Saída: {output}"));
        let example = self.view == View::Example;
        if example || (io.devices.input_route.count() > 1 && matches!(status, AudioStatus::Running | AudioStatus::NoOutput)) {
            let jack = if example { 2 } else { io.devices.input_route.selected() + 1 };
            ui.label(trf!("Interface channel: {jack}", "Canal da interface: {jack}"));
        }
        let buffer = if example { 128 } else { io.devices.buffer_frames };
        let extra = if example {
            9.0
        } else {
            io.settings.practice.extra_latency_ms
        };
        ui.label(trf!(
            "Requested buffer: {buffer} frames",
            "Buffer solicitado: {buffer} frames"
        ));
        ui.label(trf!(
            "Practice offset: {extra:+.0} ms",
            "Ajuste da prática: {extra:+.0} ms"
        ));
        let preset = if example { Some("Pop Clean") } else { io.preset_name };
        ui.label(trf!(
            "Preset: {}",
            "Preset: {}",
            preset.unwrap_or(tr("none loaded", "nenhum carregado"))
        ));
        ui.separator();
        ui.strong(tr("Where to next?", "Por onde continuar?"));
        for (page, hint) in [
            (Page::Tuner, tr("Tune the open strings.", "Afine as cordas soltas.")),
            (
                Page::Presets,
                tr("Browse sounds or save your own.", "Explore timbres ou salve os seus."),
            ),
            (
                Page::Tabs,
                tr("Open a song and play along.", "Abra uma música e toque junto."),
            ),
        ] {
            ui.horizontal_wrapped(|ui| {
                if ui.button(page.label()).clicked() {
                    *nav = Some(Nav::Finish(page));
                }
                ui.label(hint);
            });
        }
        ui.small(tr(
            "Reopen Sound check from Settings or F1 help.",
            "Reabra a Passagem de som em Ajustes ou na ajuda F1.",
        ));
    }
}

fn output_switch(ui: &mut Ui, muted: bool, out: &mut SetupOutput) {
    let label = if muted {
        tr("Unmute output", "Ativar saída")
    } else {
        tr("Mute output", "Silenciar saída")
    };
    if ui.button(label).clicked() {
        out.toggle_mute = true;
    }
}
