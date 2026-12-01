//! One pedal of the chain, drawn as a stompbox card: a colored stripe for
//! its effect family, a bypass LED, knobs for its parameters and a
//! footswitch. `pedal_card` returns what the user did as a [`PedalAction`];
//! the pedalboard (`frontend::ui::pedalboard`) applies it to the chain.

mod analog;
mod parametric;

use eframe::egui::{self, Color32, Response, RichText, Sense, Ui, vec2};

use crate::backend::pedals::{cabinet, nam};
use crate::frontend::style::{self, Palette};
use crate::frontend::ui::tone3000::{
    Tone3000Request, ToneTarget, browse_button, nam_warning, source_block,
};
use crate::frontend::ui::widgets::{Knob, footswitch, knob_usize, led};
use crate::shared::i18n::tr;
use crate::trf;
use crate::shared::pedals::{
    AmpParams, AmpVoicing, CabinetParams, ChorusParams, CompressorParams, DelayParams,
    DistortionParams, EqParams, FlangerParams, LooperCommand, LooperParams, LowPassParams,
    NamParams, NoiseGateParams, OctaverParams, PedalDescription, PedalInstance, PhaserParams,
    PitchShifterParams, ReverbParams, TremoloParams, Tone3000Source, WahWahParams,
};

#[derive(Debug, PartialEq)]
pub enum PedalAction {
    None,
    Updated,
    Deleted,
    /// Insert a copy right after this pedal.
    Duplicate,
    /// Move this many places (negative = earlier in the chain).
    Move(isize),
    /// The pedal wants the TONE3000 window (browse, or re-download a tone).
    Tone3000(Tone3000Request),
}

/// What [`pedal_card`] drew, besides the action.
pub struct PedalCard {
    pub action: PedalAction,
    /// The drag handle (for reordering by drag and drop).
    pub handle: Response,
    /// The whole card, for drop targets.
    pub rect: egui::Rect,
    /// Height of the header and controls as drawn without padding, from
    /// the card's top to the footswitch (0 when collapsed). The pedalboard
    /// passes the tallest of a row back as `body_height` next frame.
    pub body_height: f32,
}

/// Draws one pedal card. `index`/`count` place it in the chain (for the
/// move buttons and the collapse state).
/// `width` is the card's outer width (`style::PEDAL_CARD_WIDTH` on the
/// grid, the screen width on phones). `body_height` pads the controls so
/// the footswitch sits that far down (cards in a row line up); 0 for none.
pub fn pedal_card(
    ui: &mut Ui,
    index: usize,
    count: usize,
    instance: &mut PedalInstance,
    width: f32,
    body_height: f32,
) -> PedalCard {
    let palette = Palette::of(ui.ctx());
    let stripe = palette.category(instance.description.category());
    let collapsed_id = ui.id().with(("pedal_collapsed", index));
    let mut collapsed = ui.data(|d| d.get_temp::<bool>(collapsed_id)).unwrap_or(false);
    let mut action = PedalAction::None;
    let mut handle = None;
    let mut natural_body = 0.0;

    let frame = style::card_frame(&palette)
        .inner_margin(egui::Margin { left: 10, right: 10, top: 12, bottom: 8 })
        .fill(if instance.enabled { palette.card } else { palette.panel });
    let inner = frame.show(ui, |ui| {
        ui.set_width(width - 22.0);
        ui.set_max_width(width - 22.0);
        ui.vertical(|ui| {
        let top = ui.cursor().top();
        ui.horizontal(|ui| {
            let touch = ui.ctx().screen_rect().width() < style::NARROW_WIDTH;
            let hit = if touch { style::TOUCH_TARGET } else { 32.0 };
            let order = RichText::new(format!("☰ {:02}", index + 1)).small().color(palette.text_dim);
            let h = ui
                .add_sized(vec2(hit, ui.spacing().interact_size.y), egui::Label::new(order).sense(Sense::drag()))
                .on_hover_cursor(egui::CursorIcon::Grab)
                .on_hover_text(trf!("Pedal {} of {count}. Drag to reorder or use Move in the pedal menu.",
                    "Pedal {} de {count}. Arraste para reordenar ou use Mover no menu do pedal.", index + 1));
            handle = Some(h);
            if led(ui, instance.enabled, 13.0, palette.led_on)
                .on_hover_text(if instance.enabled {
                    tr("On (click to bypass)", "Ligado (clique para desligar)")
                } else {
                    tr("Bypassed (click to turn on)", "Em bypass (clique para ligar)")
                })
                .clicked()
            {
                instance.enabled = !instance.enabled;
                action = PedalAction::Updated;
            }
            let title = ui
                .add(egui::Label::new(RichText::new(instance.description.name()).strong().color(palette.text)).sense(Sense::click()))
                .on_hover_text({
                    let blurb = instance.description.blurb();
                    if collapsed {
                        trf!("{blurb}\nClick to show the knobs", "{blurb}\nClique para mostrar os controles")
                    } else {
                        trf!("{blurb}\nClick to hide the knobs", "{blurb}\nClique para ocultar os controles")
                    }
                });
            if title.clicked() {
                collapsed = !collapsed;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let more = egui::Button::new("…").min_size(if touch { egui::Vec2::splat(style::TOUCH_TARGET) } else { egui::Vec2::ZERO });
                let (more, _) = egui::containers::menu::MenuButton::from_button(more).ui(ui, |ui| {
                    if ui.add_enabled(index > 0, egui::Button::new(tr("◀ Move earlier", "◀ Mover para antes"))).clicked() {
                        action = PedalAction::Move(-1);
                    }
                    if ui.add_enabled(index + 1 < count, egui::Button::new(tr("▶ Move later", "▶ Mover para depois"))).clicked() {
                        action = PedalAction::Move(1);
                    }
                    if ui.button(tr("📋 Duplicate", "📋 Duplicar")).clicked() {
                        action = PedalAction::Duplicate;
                    }
                    if ui.button(tr("↺ Reset to defaults", "↺ Redefinir padrões")).clicked() {
                        reset_to_defaults(&mut instance.description);
                        action = PedalAction::Updated;
                    }
                    if ui.button(if collapsed { tr("⏷ Expand", "⏷ Expandir") } else { tr("⏶ Collapse", "⏶ Recolher") }).clicked() {
                        collapsed = !collapsed;
                    }
                    ui.separator();
                    if ui.button(RichText::new(tr("🗑 Remove", "🗑 Remover")).color(palette.danger)).clicked() {
                        action = PedalAction::Deleted;
                    }
                });
                let hint = trf!("{} options", "Opções de {}", instance.description.name());
                more.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, more.enabled(), &hint));
                more.on_hover_text(hint);
            });
        });

        if !collapsed {
            ui.add_space(style::space::XS);
            let (changed, request) = pedal_controls(ui, &mut instance.description, stripe);
            if let Some(request) = request {
                action = PedalAction::Tone3000(request);
            } else if changed && action == PedalAction::None {
                action = PedalAction::Updated;
            }
            ui.add_space(style::space::XS);
            natural_body = ui.cursor().top() - top;
            let padding = body_height - natural_body;
            if padding > 0.0 {
                ui.add_space(padding);
            }
            ui.vertical_centered(|ui| {
                if footswitch(ui, instance.enabled)
                    .on_hover_text(if instance.enabled {
                        tr("Stomp to bypass", "Pise para desligar")
                    } else {
                        tr("Stomp to turn on", "Pise para ligar")
                    })
                    .clicked()
                {
                    instance.enabled = !instance.enabled;
                    action = PedalAction::Updated;
                }
            });
        }
        });
    });
    ui.data_mut(|d| d.insert_temp(collapsed_id, collapsed));

    // Family stripe along the top edge.
    let rect = inner.response.rect;
    let stripe_rect = egui::Rect::from_min_size(rect.min + vec2(1.0, 1.0), vec2(rect.width() - 2.0, 5.0));
    ui.painter().rect_filled(
        stripe_rect,
        egui::CornerRadius { nw: style::CARD_RADIUS, ne: style::CARD_RADIUS, sw: 0, se: 0 },
        if instance.enabled { stripe } else { stripe.gamma_multiply(0.35) },
    );

    PedalCard { action, handle: handle.expect("drawn above"), rect, body_height: natural_body }
}

/// One pedal card on its own (outside a chain), returning only the action.
#[cfg(test)]
pub fn render_pedal_ui(ui: &mut Ui, instance: &mut PedalInstance) -> PedalAction {
    pedal_card(ui, 0, 1, instance, style::PEDAL_CARD_WIDTH, 0.0).action
}

/// Puts the pedal's parameters back to their defaults, keeping loaded files
/// (IR, NAM model) since those are the pedal's identity.
fn reset_to_defaults(description: &mut PedalDescription) {
    match description {
        PedalDescription::Amp(p) => *p = AmpParams::default(),
        PedalDescription::Delay(p) => *p = DelayParams::default(),
        PedalDescription::Reverb(p) => *p = ReverbParams::default(),
        PedalDescription::LowPass(p) => *p = LowPassParams::default(),
        PedalDescription::Flanger(p) => *p = FlangerParams::default(),
        PedalDescription::WahWah(p) => *p = WahWahParams::default(),
        PedalDescription::Distortion(p) => *p = DistortionParams::default(),
        PedalDescription::NoiseGate(p) => *p = NoiseGateParams::default(),
        PedalDescription::Compressor(p) => *p = CompressorParams::default(),
        PedalDescription::Tremolo(p) => *p = TremoloParams::default(),
        PedalDescription::Chorus(p) => *p = ChorusParams::default(),
        PedalDescription::Eq(p) => *p = EqParams::default(),
        PedalDescription::Phaser(p) => *p = PhaserParams::default(),
        PedalDescription::Octaver(p) => *p = OctaverParams::default(),
        PedalDescription::PitchShift(p) => *p = PitchShifterParams::default(),
        PedalDescription::Looper(p) => {
            p.max_loop_seconds = LooperParams::default().max_loop_seconds;
        }
        PedalDescription::Cabinet(p) => p.mix = CabinetParams::default().mix,
        PedalDescription::EnvelopeFilter(p) => *p = Default::default(),
        PedalDescription::TapeEcho(p) => *p = Default::default(),
        PedalDescription::Fuzz(p) => *p = Default::default(),
        PedalDescription::HarmonicTremolo(p) => *p = Default::default(),
        PedalDescription::SpringReverb(p) => *p = Default::default(),
        PedalDescription::ParametricEq(p) => *p = Default::default(),
        PedalDescription::Nam(p) => {
            let d = NamParams::default();
            p.input_gain_db = d.input_gain_db;
            p.output_gain_db = d.output_gain_db;
            p.normalize = d.normalize;
        }
    }
}

/// The knobs and buttons of one pedal. Returns whether a parameter changed,
/// and a TONE3000 request if the pedal asked for one.
pub fn pedal_controls(
    ui: &mut Ui,
    pedal: &mut PedalDescription,
    color: Color32,
) -> (bool, Option<Tone3000Request>) {
    let mut request = None;
    let changed = match pedal {
        PedalDescription::Amp(params) => amp_ui(ui, params, color),
        PedalDescription::Delay(params) => delay_ui(ui, params, color),
        PedalDescription::Reverb(params) => reverb_ui(ui, params, color),
        PedalDescription::LowPass(params) => low_pass_ui(ui, params, color),
        PedalDescription::Flanger(params) => flanger_ui(ui, params, color),
        PedalDescription::WahWah(params) => wah_wah_ui(ui, params, color),
        PedalDescription::Distortion(params) => distortion_ui(ui, params, color),
        PedalDescription::NoiseGate(params) => noise_gate_ui(ui, params, color),
        PedalDescription::Compressor(params) => compressor_ui(ui, params, color),
        PedalDescription::Tremolo(params) => tremolo_ui(ui, params, color),
        PedalDescription::Chorus(params) => chorus_ui(ui, params, color),
        PedalDescription::Eq(params) => eq_ui(ui, params, color),
        PedalDescription::Phaser(params) => phaser_ui(ui, params, color),
        PedalDescription::Octaver(params) => octaver_ui(ui, params, color),
        PedalDescription::PitchShift(params) => pitch_shifter_ui(ui, params, color),
        PedalDescription::Looper(params) => looper_ui(ui, params, color),
        PedalDescription::EnvelopeFilter(p) => analog::envelope_filter(ui, p, color),
        PedalDescription::TapeEcho(p) => analog::tape_echo(ui, p, color),
        PedalDescription::Fuzz(p) => analog::fuzz(ui, p, color),
        PedalDescription::HarmonicTremolo(p) => analog::harmonic_tremolo(ui, p, color),
        PedalDescription::SpringReverb(p) => analog::spring_reverb(ui, p, color),
        PedalDescription::ParametricEq(p) => parametric::controls(ui, p, color),
        PedalDescription::Cabinet(params) => {
            let (updated, cabinet_request) = cabinet_ui(ui, params, color);
            request = cabinet_request;
            updated
        }
        PedalDescription::Nam(params) => {
            let (updated, nam_request) = nam_ui(ui, params, color);
            request = nam_request;
            updated
        }
    };
    (changed, request)
}

/// Lays knobs out in rows of three.
fn knobs(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> bool) -> bool {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        add(ui)
    })
    .inner
}

/// Shorthand for the common knob shapes.
struct K {
    color: Color32,
}

impl K {
    fn lin(&self, ui: &mut Ui, v: &mut f32, range: std::ops::RangeInclusive<f32>, label: &str, default: f32) -> bool {
        ui.add(Knob::new(v, range, label).default_value(default).color(self.color)).changed()
    }
    fn unit(&self, ui: &mut Ui, v: &mut f32, label: &str, default: f32) -> bool {
        self.lin(ui, v, 0.0..=1.0, label, default)
    }
    fn db(&self, ui: &mut Ui, v: &mut f32, range: std::ops::RangeInclusive<f32>, label: &str, default: f32) -> bool {
        ui.add(Knob::new(v, range, label).default_value(default).suffix(" dB").decimals(1).color(self.color))
            .changed()
    }
    fn log(
        &self,
        ui: &mut Ui,
        v: &mut f32,
        range: std::ops::RangeInclusive<f32>,
        label: &str,
        suffix: &str,
        default: f32,
    ) -> bool {
        let decimals = if *range.end() > 100.0 { 0 } else { 2 };
        ui.add(
            Knob::new(v, range, label)
                .logarithmic(true)
                .suffix(suffix)
                .decimals(decimals)
                .default_value(default)
                .color(self.color),
        )
        .changed()
    }
}

fn amp_ui(ui: &mut Ui, params: &mut AmpParams, color: Color32) -> bool {
    let d = AmpParams::default();
    let k = K { color };
    let mut changed = false;
    ui.horizontal(|ui| {
        for (voicing, label) in [(AmpVoicing::Clean, "Clean"), (AmpVoicing::Crunch, "Crunch"), (AmpVoicing::Lead, "Lead")] {
            changed |= ui.selectable_value(&mut params.voicing, voicing, label).changed();
        }
    });
    changed |= knobs(ui, |ui| {
        let mut c = k.lin(ui, &mut params.gain, 0.0..=5.0, "Gain", d.gain);
        c |= k.db(ui, &mut params.bass, -12.0..=12.0, "Bass", d.bass);
        c |= k.db(ui, &mut params.mid, -12.0..=12.0, "Mid", d.mid);
        c |= k.db(ui, &mut params.treble, -12.0..=12.0, "Treble", d.treble);
        c
    });
    changed
}

pub fn delay_ui(ui: &mut Ui, params: &mut DelayParams, color: Color32) -> bool {
    let d = DelayParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.log(ui, &mut params.delay_ms, 1.0..=2000.0, "Time", " ms", d.delay_ms);
        c |= k.lin(ui, &mut params.feedback, 0.0..=0.99, "Feedback", d.feedback);
        c |= k.unit(ui, &mut params.mix, "Mix", d.mix);
        c |= k.unit(ui, &mut params.gain, "Level", d.gain);
        c |= k.lin(ui, &mut params.damping, 0.0..=0.99, "Damping", d.damping);
        c |= knob_usize(ui, &mut params.taps, 1..=8, "Taps", d.taps, color).changed();
        c
    })
}

pub fn reverb_ui(ui: &mut Ui, params: &mut ReverbParams, color: Color32) -> bool {
    let d = ReverbParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.lin(ui, &mut params.room_size, 0.0..=0.99, "Room", d.room_size);
        c |= k.unit(ui, &mut params.mix, "Mix", d.mix);
        c |= k.lin(ui, &mut params.damping, 0.0..=0.99, "Damping", d.damping);
        c
    })
}

fn low_pass_ui(ui: &mut Ui, params: &mut LowPassParams, color: Color32) -> bool {
    let d = LowPassParams::default();
    let k = K { color };
    knobs(ui, |ui| k.log(ui, &mut params.frequency, 50.0..=10_000.0, "Cutoff", " Hz", d.frequency))
}

fn flanger_ui(ui: &mut Ui, params: &mut FlangerParams, color: Color32) -> bool {
    let d = FlangerParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = ui
            .add(Knob::new(&mut params.delay_range, 0.0..=10.0, "Range").suffix(" ms").decimals(1).default_value(d.delay_range).color(color))
            .changed();
        c |= ui
            .add(Knob::new(&mut params.delay_rate, 0.0..=5.0, "Rate").suffix(" Hz").default_value(d.delay_rate).color(color))
            .changed();
        c |= k.unit(ui, &mut params.gain, "Depth", d.gain);
        c
    })
}

fn wah_wah_ui(ui: &mut Ui, params: &mut WahWahParams, color: Color32) -> bool {
    let d = WahWahParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.log(ui, &mut params.frequency, 100.0..=8000.0, "Freq", " Hz", d.frequency);
        c |= k.log(ui, &mut params.resonance, 0.1..=10.0, "Q", "", d.resonance);
        c |= k.unit(ui, &mut params.mix, "Mix", d.mix);
        c |= k.log(ui, &mut params.lfo_rate, 0.1..=10.0, "Rate", " Hz", d.lfo_rate);
        c |= k.unit(ui, &mut params.lfo_depth, "Depth", d.lfo_depth);
        c
    })
}

fn pitch_shifter_ui(ui: &mut Ui, params: &mut PitchShifterParams, color: Color32) -> bool {
    let d = PitchShifterParams::default();
    let k = K { color };
    let mut changed = knobs(ui, |ui| {
        let mut c = ui
            .add(
                Knob::new(&mut params.semitones, -12.0..=12.0, "Shift")
                    .suffix(" st")
                    .decimals(1)
                    .default_value(d.semitones)
                    .color(color),
            )
            .changed();
        c |= k.unit(ui, &mut params.mix, "Mix", d.mix);
        c |= k.log(ui, &mut params.grain_size_ms, 20.0..=200.0, "Grain", " ms", d.grain_size_ms);
        c
    });
    ui.horizontal(|ui| {
        for (label, st) in [("-12", -12.0), ("-5", -5.0), ("+5", 5.0), ("+7", 7.0), ("+12", 12.0)] {
            if ui.small_button(label).on_hover_text(tr("Set the interval in semitones", "Definir o intervalo em semitons")).clicked() {
                params.semitones = st;
                changed = true;
            }
        }
    });
    changed
}

fn distortion_ui(ui: &mut Ui, params: &mut DistortionParams, color: Color32) -> bool {
    let d = DistortionParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.lin(ui, &mut params.drive, 0.0..=10.0, "Drive", d.drive);
        c |= k.unit(ui, &mut params.tone, "Tone", d.tone);
        c |= k.lin(ui, &mut params.level, 0.0..=2.0, "Level", d.level);
        c |= k.unit(ui, &mut params.mix, "Mix", d.mix);
        c |= k.lin(ui, &mut params.bias, -1.0..=1.0, "Bias", d.bias);
        c
    })
}

fn noise_gate_ui(ui: &mut Ui, params: &mut NoiseGateParams, color: Color32) -> bool {
    let d = NoiseGateParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = ui
            .add(
                Knob::new(&mut params.threshold, 0.001..=0.5, "Threshold")
                    .logarithmic(true)
                    .decimals(3)
                    .default_value(d.threshold)
                    .color(color),
            )
            .changed();
        c |= k.log(ui, &mut params.attack_ms, 0.1..=50.0, "Attack", " ms", d.attack_ms);
        c |= k.log(ui, &mut params.release_ms, 1.0..=1000.0, "Release", " ms", d.release_ms);
        c |= ui
            .add(Knob::new(&mut params.hold_ms, 0.0..=500.0, "Hold").suffix(" ms").decimals(0).default_value(d.hold_ms).color(color))
            .changed();
        c
    })
}

fn compressor_ui(ui: &mut Ui, params: &mut CompressorParams, color: Color32) -> bool {
    let d = CompressorParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.unit(ui, &mut params.threshold, "Threshold", d.threshold);
        c |= ui
            .add(Knob::new(&mut params.ratio, 1.0..=20.0, "Ratio").logarithmic(true).suffix(":1").decimals(1).default_value(d.ratio).color(color))
            .changed();
        c |= k.log(ui, &mut params.attack_ms, 0.1..=100.0, "Attack", " ms", d.attack_ms);
        c |= k.log(ui, &mut params.release_ms, 1.0..=1000.0, "Release", " ms", d.release_ms);
        c |= k.lin(ui, &mut params.makeup_gain, 0.0..=5.0, "Makeup", d.makeup_gain);
        c
    })
}

fn tremolo_ui(ui: &mut Ui, params: &mut TremoloParams, color: Color32) -> bool {
    let d = TremoloParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.log(ui, &mut params.rate_hz, 0.5..=10.0, "Rate", " Hz", d.rate_hz);
        c |= k.unit(ui, &mut params.depth, "Depth", d.depth);
        c
    })
}

fn chorus_ui(ui: &mut Ui, params: &mut ChorusParams, color: Color32) -> bool {
    let d = ChorusParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = ui
            .add(Knob::new(&mut params.delay_ms, 5.0..=40.0, "Delay").suffix(" ms").decimals(1).default_value(d.delay_ms).color(color))
            .changed();
        c |= ui
            .add(Knob::new(&mut params.depth_ms, 0.0..=15.0, "Depth").suffix(" ms").decimals(1).default_value(d.depth_ms).color(color))
            .changed();
        c |= k.log(ui, &mut params.rate_hz, 0.1..=5.0, "Rate", " Hz", d.rate_hz);
        c |= k.unit(ui, &mut params.mix, "Mix", d.mix);
        c
    })
}

fn eq_ui(ui: &mut Ui, params: &mut EqParams, color: Color32) -> bool {
    let d = EqParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.db(ui, &mut params.low_gain_db, -12.0..=12.0, "Low", d.low_gain_db);
        c |= k.db(ui, &mut params.mid_gain_db, -12.0..=12.0, "Mid", d.mid_gain_db);
        c |= k.db(ui, &mut params.high_gain_db, -12.0..=12.0, "High", d.high_gain_db);
        c
    })
}

fn phaser_ui(ui: &mut Ui, params: &mut PhaserParams, color: Color32) -> bool {
    let d = PhaserParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.log(ui, &mut params.rate_hz, 0.05..=5.0, "Rate", " Hz", d.rate_hz);
        c |= k.unit(ui, &mut params.depth, "Depth", d.depth);
        c |= k.lin(ui, &mut params.feedback, 0.0..=0.95, "Feedback", d.feedback);
        c |= k.unit(ui, &mut params.mix, "Mix", d.mix);
        c
    })
}

fn octaver_ui(ui: &mut Ui, params: &mut OctaverParams, color: Color32) -> bool {
    let d = OctaverParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.unit(ui, &mut params.octave_down_mix, "Octave", d.octave_down_mix);
        c |= k.unit(ui, &mut params.dry_mix, "Dry", d.dry_mix);
        c |= k.unit(ui, &mut params.tone, "Tone", d.tone);
        c
    })
}

fn looper_ui(ui: &mut Ui, params: &mut LooperParams, color: Color32) -> bool {
    let palette = Palette::of(ui.ctx());
    let mut changed = false;
    let (status, status_color) = match params.command {
        LooperCommand::Idle | LooperCommand::Clear => (tr("Empty", "Vazio"), palette.text_dim),
        LooperCommand::Record => (tr("⏺ Recording", "⏺ Gravando"), palette.danger),
        LooperCommand::Play => (tr("▶ Playing", "▶ Tocando"), palette.ok),
        LooperCommand::Overdub => (tr("⏺ Overdubbing", "⏺ Gravando por cima"), palette.warn),
        LooperCommand::Stop => (tr("■ Stopped", "■ Parado"), palette.text_dim),
    };
    ui.label(RichText::new(status).color(status_color).strong());
    ui.horizontal_wrapped(|ui| {
        let buttons = [
            ("⏺", LooperCommand::Record, tr("Record", "Gravar")),
            ("▶", LooperCommand::Play, tr("Play", "Tocar")),
            ("⏺+", LooperCommand::Overdub, tr("Overdub", "Gravar por cima")),
            ("⏹", LooperCommand::Stop, tr("Stop", "Parar")),
            ("🗑", LooperCommand::Clear, tr("Clear the loop", "Apagar o loop")),
        ];
        for (label, command, hover) in buttons {
            let selected = params.command == command;
            if ui.selectable_label(selected, label).on_hover_text(hover).clicked() {
                params.command = command;
                changed = true;
            }
        }
    });
    let d = LooperParams::default();
    changed |= knobs(ui, |ui| {
        ui.add(
            Knob::new(&mut params.max_loop_seconds, 1.0..=60.0, "Max length")
                .suffix(" s")
                .decimals(0)
                .default_value(d.max_loop_seconds)
                .color(color),
        )
        .changed()
    });
    changed
}

/// The next looper command in the record → play → overdub → play cycle
/// of a one-button looper (MIDI footswitch, keyboard shortcut).
pub fn looper_cycle(command: LooperCommand) -> LooperCommand {
    match command {
        LooperCommand::Idle | LooperCommand::Clear | LooperCommand::Stop => LooperCommand::Record,
        LooperCommand::Record | LooperCommand::Overdub => LooperCommand::Play,
        LooperCommand::Play => LooperCommand::Overdub,
    }
}

/// File name of `path` for display, falling back to the whole path.
fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// Whether `path` names a file that exists (the DSP passes the sound
/// through when it doesn't).
fn file_exists(path: Option<&str>) -> bool {
    path.is_some_and(|path| std::path::Path::new(path).exists())
}

/// Shows the loaded file, or a "download again" button when the file is
/// gone but the pedal remembers which TONE3000 tone it came from.
fn loaded_file_ui(
    ui: &mut Ui,
    path: Option<&str>,
    source: Option<&Tone3000Source>,
    target: ToneTarget,
    empty_label: &str,
) -> Option<Tone3000Request> {
    let palette = Palette::of(ui.ctx());
    let path = match path {
        None => {
            ui.label(RichText::new(empty_label).color(palette.text_dim).italics());
            return None;
        }
        Some(path) => path,
    };
    let error = if target == ToneTarget::Ir {
        match cabinet::status(path) {
            Some(Ok(())) => None,
            Some(Err(e)) => Some(e.message(std::path::Path::new(path))),
            None => {
                // Newly introduced preset path, before the chain is sent.
                ui.weak(tr("Checking IR…", "Verificando a IR…")).on_hover_text(path);
                return None;
            }
        }
    } else {
        None
    };
    if let Some(error) = error {
        ui.colored_label(palette.danger, error).on_hover_text(path);
    } else if std::path::Path::new(path).exists() {
        ui.add(egui::Label::new(RichText::new(file_name(path)).small()).truncate()).on_hover_text(path);
        return None;
    } else {
        ui.colored_label(palette.danger, trf!("File not found: {}", "Arquivo não encontrado: {}", file_name(path)))
            .on_hover_text(path);
    }
    let source = source?;
    ui.button(tr("Download again from TONE3000", "Baixar de novo do TONE3000"))
        .clicked()
        .then_some(Tone3000Request::Reload {
            target,
            tone_id: source.tone_id,
            model_id: Some(source.model_id),
        })
}

const FILE_RELOAD: &str = "pedal_file_reload";

/// The description alone cannot signal a reload of an unchanged filename.
/// Request a fresh audio update without manufacturing a preset/history edit.
pub(crate) fn take_file_reload(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::new(FILE_RELOAD))).unwrap_or(false)
}

#[cfg(target_os = "android")]
fn path_draft(ui: &mut Ui, id: egui::Id, current: Option<&str>, label: &str) -> Option<String> {
    let mut draft = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| current.unwrap_or_default().to_owned());
    ui.label(label);
    if ui.text_edit_singleline(&mut draft).changed() {
        ui.data_mut(|d| d.insert_temp(id, draft.clone()));
    }
    ui.button(tr("Apply path", "Aplicar caminho")).clicked().then_some(draft)
}

fn cabinet_ui(ui: &mut Ui, params: &mut CabinetParams, color: Color32) -> (bool, Option<Tone3000Request>) {
    use std::path::PathBuf;

    let mut changed = false;
    let mut request = None;
    let mut picked: Option<PathBuf> = None;
    let error_id = ui.id().with(("cabinet_ir_error", &params.ir_path));

    if let Some(source) = &params.source {
        source_block(ui, source);
    }

    ui.vertical(|ui| {
        #[cfg(not(target_os = "android"))]
        if ui.button(tr("Load IR...", "Carregar IR...")).clicked() {
            picked = rfd::FileDialog::new().add_filter("WAV", &["wav"]).pick_file();
        }
        if browse_button(ui) {
            request = Some(Tone3000Request::Browse(ToneTarget::Ir));
        }
    });

    #[cfg(target_os = "android")]
    {
        // A partially typed path is not a load request. Leave the current
        // cabinet (and its attribution) alone until the user applies it.
        if let Some(draft) = path_draft(
            ui, error_id.with("draft"), params.ir_path.as_deref(), tr("IR file path:", "Caminho do arquivo IR:"),
        ) {
            if draft.is_empty() {
                params.ir_path = None;
                params.source = None;
                ui.data_mut(|d| d.remove::<(PathBuf, cabinet::IrError)>(error_id));
                changed = true;
            } else {
                picked = Some(PathBuf::from(draft));
            }
        }
    }

    if let Some(path) = picked {
        let same_path = params.ir_path.as_deref() == path.to_str();
        match cabinet::replace_ir(params, &path) {
            Ok(()) => {
                ui.data_mut(|d| {
                    d.remove::<(PathBuf, cabinet::IrError)>(error_id);
                    if same_path {
                        d.insert_temp(egui::Id::new(FILE_RELOAD), true);
                    }
                    #[cfg(target_os = "android")]
                    d.remove::<String>(error_id.with("draft"));
                });
                changed = true;
            }
            Err(error) => ui.data_mut(|d| d.insert_temp(error_id, (path, error))),
        }
    }
    if let Some((path, error)) = ui.data(|d| d.get_temp::<(PathBuf, cabinet::IrError)>(error_id)) {
        ui.colored_label(Palette::of(ui.ctx()).danger, error.message(&path)).on_hover_text(path.display().to_string());
    }

    request = request.or(loaded_file_ui(
        ui,
        params.ir_path.as_deref(),
        params.source.as_ref(),
        ToneTarget::Ir,
        tr(
            "No IR loaded: the sound passes through unchanged. Load a speaker IR (.wav) or browse TONE3000.",
            "Nenhuma IR carregada: o som passa sem alteração. Carregue uma IR de caixa (.wav) ou explore o TONE3000.",
        ),
    ));

    // Without a readable IR the DSP passes the signal through untouched,
    // so Mix does nothing.
    let d = CabinetParams::default();
    let k = K { color };
    let active = params.ir_path.as_deref().and_then(cabinet::status) == Some(Ok(()));
    changed |= ui.add_enabled_ui(active, |ui| knobs(ui, |ui| k.unit(ui, &mut params.mix, "Mix", d.mix))).inner;

    (changed, request)
}

fn nam_ui(ui: &mut Ui, params: &mut NamParams, color: Color32) -> (bool, Option<Tone3000Request>) {
    let palette = Palette::of(ui.ctx());
    let mut changed = false;
    let mut request = None;
    let mut picked: Option<std::path::PathBuf> = None;
    let error_id = ui.id().with(("nam_file_error", &params.model_path));

    if let Some(source) = &params.source {
        source_block(ui, source);
    }

    ui.vertical(|ui| {
        #[cfg(not(target_os = "android"))]
        if ui.button(tr("Load .nam...", "Carregar .nam...")).clicked() {
            picked = rfd::FileDialog::new().add_filter(tr("NAM model", "Modelo NAM"), &["nam"]).pick_file();
        }
        if browse_button(ui) {
            request = Some(Tone3000Request::Browse(ToneTarget::Nam));
        }
    });

    #[cfg(target_os = "android")]
    if let Some(draft) = path_draft(
        ui, error_id.with("draft"), params.model_path.as_deref(), tr(".nam file path:", "Caminho do arquivo .nam:"),
    ) {
        if draft.is_empty() {
            params.model_path = None;
            params.source = None;
            ui.data_mut(|d| {
                d.remove::<String>(error_id);
                d.remove::<String>(error_id.with("draft"));
            });
            changed = true;
        } else {
            picked = Some(draft.into());
        }
    }

    if let Some(path) = picked {
        let same_path = params.model_path.as_deref() == path.to_str();
        match nam::replace_model(params, &path) {
            Ok(()) => {
                ui.data_mut(|d| {
                    d.remove::<String>(error_id);
                    if same_path {
                        d.insert_temp(egui::Id::new(FILE_RELOAD), true);
                    }
                    #[cfg(target_os = "android")]
                    d.remove::<String>(error_id.with("draft"));
                });
                changed = true;
            }
            Err(error) => ui.data_mut(|d| d.insert_temp(error_id, error)),
        }
    }
    if let Some(error) = ui.data(|d| d.get_temp::<String>(error_id)) {
        ui.colored_label(palette.danger, error);
    }

    request = request.or(loaded_file_ui(
        ui,
        params.model_path.as_deref(),
        params.source.as_ref(),
        ToneTarget::Nam,
        tr(
            "No model loaded: the sound passes through unchanged. Load a .nam model or browse TONE3000.",
            "Nenhum modelo carregado: o som passa sem alteração. Carregue um modelo .nam ou explore o TONE3000.",
        ),
    ));
    // Without a model (or with one that failed to load) the DSP passes the
    // signal through untouched, so the gains do nothing.
    let mut active = file_exists(params.model_path.as_deref());

    // Filled in by `nam::preload`, which the app runs before sending a
    // chain to the audio thread.
    if let Some(path) = params.model_path.as_deref() {
        match nam::cached_info(path) {
            Some(Ok(info)) => {
                let name = info.name.clone().unwrap_or_else(|| file_name(path));
                ui.add(egui::Label::new(RichText::new(format!("{name} ({})", info.architecture)).small()).truncate());
                if let Some(warning) = nam_warning(&info) {
                    ui.colored_label(palette.warn, warning);
                }
            }
            Some(Err(error)) if std::path::Path::new(path).exists() => {
                ui.colored_label(palette.danger, error);
                active = false;
            }
            _ => {}
        }
    }

    let d = NamParams::default();
    let k = K { color };
    changed |= ui
        .add_enabled_ui(active, |ui| {
            let mut c = knobs(ui, |ui| {
                let mut c = k.db(ui, &mut params.input_gain_db, -24.0..=24.0, "Input", d.input_gain_db);
                c |= k.db(ui, &mut params.output_gain_db, -24.0..=24.0, "Output", d.output_gain_db);
                c
            });
            c |= ui
                .checkbox(&mut params.normalize, tr("Normalize loudness", "Normalizar volume"))
                .on_hover_text(tr(
                    "Play every model at a similar level, using the loudness stored in the file",
                    "Tocar todos os modelos num volume parecido, usando a loudness salva no arquivo",
                ))
                .changed();
            c
        })
        .inner;

    (changed, request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use strum::IntoEnumIterator;

    #[test]
    fn every_pedal_card_renders() {
        let ctx = egui::Context::default();
        let mut chain: Vec<PedalInstance> = PedalDescription::iter().map(PedalInstance::new).collect();
        let count = chain.len();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for (i, pedal) in chain.iter_mut().enumerate() {
                    let card = pedal_card(ui, i, count, pedal, style::PEDAL_CARD_WIDTH, 0.0);
                    assert_eq!(card.action, PedalAction::None);
                }
            });
        });
    }

    #[test]
    fn reset_restores_defaults_but_keeps_files() {
        let mut nam = PedalDescription::Nam(NamParams {
            model_path: Some("/m.nam".into()),
            input_gain_db: 6.0,
            ..Default::default()
        });
        reset_to_defaults(&mut nam);
        match nam {
            PedalDescription::Nam(p) => {
                assert_eq!(p.model_path.as_deref(), Some("/m.nam"));
                assert_eq!(p.input_gain_db, 0.0);
            }
            _ => unreachable!(),
        }
        let mut delay = PedalDescription::Delay(DelayParams { delay_ms: 10.0, ..Default::default() });
        reset_to_defaults(&mut delay);
        assert_eq!(delay, PedalDescription::Delay(DelayParams::default()));
    }

    #[test]
    fn palette_cards_reset_all_knobs_to_their_factory_values() {
        use crate::shared::pedals::{EnvelopeFilterParams, FuzzParams, HarmonicTremoloParams, TapeEchoParams};
        for (mut edited, default) in [
            (PedalDescription::Fuzz(FuzzParams { bias: -0.8, ..Default::default() }), PedalDescription::Fuzz(Default::default())),
            (PedalDescription::EnvelopeFilter(EnvelopeFilterParams { base_hz: 800.0, ..Default::default() }), PedalDescription::EnvelopeFilter(Default::default())),
            (PedalDescription::HarmonicTremolo(HarmonicTremoloParams { rate_hz: 11.0, ..Default::default() }), PedalDescription::HarmonicTremolo(Default::default())),
            (PedalDescription::TapeEcho(TapeEchoParams { time_ms: 35.0, ..Default::default() }), PedalDescription::TapeEcho(Default::default())),
            (PedalDescription::SpringReverb(crate::shared::pedals::SpringReverbParams { drip: 0.0, ..Default::default() }), PedalDescription::SpringReverb(Default::default())),
        ] {
            reset_to_defaults(&mut edited);
            assert_eq!(edited, default);
        }
    }

    #[test]
    fn missing_files_count_as_not_loaded() {
        assert!(!file_exists(None));
        assert!(!file_exists(Some("/nonexistent/ir.wav")));
        let path = std::env::temp_dir().join("gva_pedals_file_exists.wav");
        std::fs::write(&path, b"x").unwrap();
        assert!(file_exists(path.to_str()));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn looper_cycle_goes_record_play_overdub() {
        let mut c = LooperCommand::Idle;
        let mut seen = Vec::new();
        for _ in 0..4 {
            c = looper_cycle(c);
            seen.push(c);
        }
        assert_eq!(
            seen,
            vec![LooperCommand::Record, LooperCommand::Play, LooperCommand::Overdub, LooperCommand::Play]
        );
    }
}
