//! Custom-painted controls: knobs, bypass LEDs, footswitches and level
//! meters. Colors and sizes come from `frontend::style`.

use std::ops::RangeInclusive;

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, Widget,
    pos2, vec2,
};

use crate::frontend::style::{self, Palette};
use crate::shared::i18n::tr;
use crate::trf;

/// Knob sweep: from 7:30 to 4:30 o'clock, like a real pot.
const SWEEP_START: f32 = -225.0_f32;
const SWEEP: f32 = 270.0_f32;
/// Pixels of vertical drag for the full range (Shift = 5x finer).
const DRAG_PIXELS: f32 = 160.0;
/// Points of mouse wheel for the full range (Shift = 5x finer). With the
/// usual 40 points per notch, that is 20 notches end to end.
const SCROLL_PIXELS: f32 = 800.0;

/// A rotary control. Drag up/down or scroll the wheel over it to turn,
/// Shift for fine control, double-click to reset to the default,
/// right-click to type a value.
pub struct Knob<'a> {
    value: &'a mut f32,
    range: RangeInclusive<f32>,
    label: &'a str,
    default: Option<f32>,
    logarithmic: bool,
    suffix: &'a str,
    decimals: usize,
    integer: bool,
    color: Option<Color32>,
    size: f32,
}

impl<'a> Knob<'a> {
    pub fn new(value: &'a mut f32, range: RangeInclusive<f32>, label: &'a str) -> Self {
        Self {
            value,
            range,
            label,
            default: None,
            logarithmic: false,
            suffix: "",
            decimals: 2,
            integer: false,
            color: None,
            size: style::KNOB_SIZE,
        }
    }
    pub fn default_value(mut self, default: f32) -> Self {
        self.default = Some(default);
        self
    }
    /// Even turns per octave/decade, for frequencies and times.
    pub fn logarithmic(mut self, log: bool) -> Self {
        self.logarithmic = log && *self.range.start() > 0.0;
        self
    }
    pub fn suffix(mut self, suffix: &'a str) -> Self {
        self.suffix = suffix;
        self
    }
    pub fn decimals(mut self, decimals: usize) -> Self {
        self.decimals = decimals;
        self
    }
    pub fn integer(mut self) -> Self {
        self.integer = true;
        self.decimals = 0;
        self
    }
    pub fn color(mut self, color: Color32) -> Self {
        self.color = Some(color);
        self
    }

    fn value_to_t(&self, value: f32) -> f32 {
        let (min, max) = (*self.range.start(), *self.range.end());
        if max <= min {
            return 0.0;
        }
        let t = if self.logarithmic {
            (value.max(min) / min).ln() / (max / min).ln()
        } else {
            (value - min) / (max - min)
        };
        t.clamp(0.0, 1.0)
    }

    fn t_to_value(&self, t: f32) -> f32 {
        let (min, max) = (*self.range.start(), *self.range.end());
        let t = t.clamp(0.0, 1.0);
        let value = if self.logarithmic { min * (max / min).powf(t) } else { min + (max - min) * t };
        if self.integer { value.round() } else { value }
    }
}

/// `value` formatted with a sensible number of decimals for its size.
pub fn format_value(value: f32, decimals: usize, suffix: &str) -> String {
    if value.abs() >= 1000.0 && suffix.trim() == "Hz" {
        format!("{:.1} kHz", value / 1000.0)
    } else {
        format!("{value:.decimals$}{suffix}")
    }
}

impl Widget for Knob<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let palette = Palette::of(ui.ctx());
        let label_font = FontId::proportional(style::text::SMALL);
        let width = (self.size + 18.0).max(58.0);
        let height = self.size + 36.0; // dial, parameter name, and a separate unit/value line
        let (rect, mut response) = ui.allocate_exact_size(vec2(width, height), Sense::click_and_drag());
        let accent = self.color.unwrap_or(palette.accent);

        let before = *self.value;
        let mut t = self.value_to_t(*self.value);
        let (min, max) = (*self.range.start(), *self.range.end());
        let drag_id = response.id.with("drag_position");
        if response.dragged() {
            let fine = ui.input(|i| i.modifiers.shift);
            let pixels = if fine { DRAG_PIXELS * 5.0 } else { DRAG_PIXELS };
            // Integer detents must accumulate small moves rather than rounding
            // away every frame of a slow drag. Start anew for each gesture.
            let last = if self.integer && !response.drag_started() {
                ui.data(|d| d.get_temp::<f32>(drag_id)).unwrap_or(t)
            } else { t };
            let delta = response.drag_delta();
            let position = (last + (delta.x - delta.y) / pixels).clamp(0.0, 1.0);
            if self.integer {
                ui.data_mut(|d| d.insert_temp(drag_id, position));
            }
            *self.value = self.t_to_value(position);
            t = self.value_to_t(*self.value);
        }
        // Shift+wheel arrives as horizontal scroll, so sum both axes.
        let scroll = if response.hovered() && !response.dragged() {
            ui.input(|i| i.smooth_scroll_delta.x + i.smooth_scroll_delta.y)
        } else {
            0.0
        };
        if scroll != 0.0 {
            // Take the wheel so the page around the knob doesn't scroll too
            // (scroll areas read it after their contents).
            ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
            let fine = ui.input(|i| i.modifiers.shift);
            let pixels = if self.integer {
                // One notch per step.
                let line = ui.ctx().options(|o| o.input_options.line_scroll_speed);
                line * (*self.range.end() - *self.range.start()).max(1.0)
            } else if fine {
                SCROLL_PIXELS * 5.0
            } else {
                SCROLL_PIXELS
            };
            // Integer knobs round every frame, so keep the leftover between
            // frames or a smoothed notch would never reach the next step.
            let carry_id = response.id.with("scroll_carry");
            let carry = if self.integer { ui.data(|d| d.get_temp::<f32>(carry_id)).unwrap_or(0.0) } else { 0.0 };
            let target = (t + carry + scroll / pixels).clamp(0.0, 1.0);
            *self.value = self.t_to_value(target);
            t = self.value_to_t(*self.value);
            if self.integer {
                ui.data_mut(|d| d.insert_temp(carry_id, target - t));
            }
        }
        // Like a horizontal slider: Tab chooses the control; Left/Right
        // turn it. Leave vertical arrows available for focus navigation.
        if response.has_focus() {
            ui.memory_mut(|m| m.set_focus_lock_filter(response.id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
            let (turn, fine) = ui.input(|i| (
                i.num_presses(egui::Key::ArrowRight) as f32 - i.num_presses(egui::Key::ArrowLeft) as f32,
                i.modifiers.shift,
            ));
            if turn != 0.0 {
                let step = if self.integer { 1.0 / (*self.range.end() - *self.range.start()).max(1.0) } else if fine { 0.002 } else { 0.01 };
                *self.value = self.t_to_value(t + turn * step);
                t = self.value_to_t(*self.value);
            }
        }
        if response.double_clicked()
            && let Some(default) = self.default
        {
            *self.value = default;
            t = self.value_to_t(default);
        }
        let mut typed = *self.value;
        response.context_menu(|ui| {
            ui.label(self.label);
            let drag = egui::DragValue::new(&mut typed)
                .range(min..=max)
                .speed((max - min) / 200.0)
                .suffix(self.suffix)
                .max_decimals(self.decimals.max(1));
            ui.add(drag);
            if let Some(default) = self.default
                && ui.button(tr("Reset", "Redefinir")).clicked()
            {
                typed = default;
                ui.close();
            }
        });
        if typed != *self.value {
            *self.value = if self.integer { typed.round() } else { typed };
            t = self.value_to_t(*self.value);
        }
        if *self.value != before {
            response.mark_changed();
        }
        if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
        }

        let value_text = format_value(*self.value, self.decimals, self.suffix);
        if ui.is_rect_visible(rect) {
            let painter = ui.painter_at(rect.expand(2.0));
            let radius = self.size / 2.0;
            let center = pos2(rect.center().x, rect.top() + radius + 2.0);
            let active = response.hovered() || response.dragged();
            // Track and value arcs.
            let arc = |from: f32, to: f32| -> Vec<Pos2> {
                let steps = 32;
                (0..=steps)
                    .map(|i| {
                        let a = (from + (to - from) * i as f32 / steps as f32).to_radians();
                        center + vec2(a.cos(), a.sin()) * (radius - 1.5)
                    })
                    .collect()
            };
            let start = SWEEP_START;
            painter.add(Shape::line(arc(start, start + SWEEP), Stroke::new(3.0_f32, palette.control)));
            // Bipolar ranges (e.g. -12..12 dB) fill from the center.
            let zero = if min < 0.0 && max > 0.0 { self.value_to_t(0.0) } else { 0.0 };
            let (a0, a1) = (start + SWEEP * zero.min(t), start + SWEEP * zero.max(t));
            if a1 - a0 > 0.5 {
                painter.add(Shape::line(arc(a0, a1), Stroke::new(3.0_f32, accent)));
            }
            // Body.
            let body = if palette.dark { Color32::from_rgb(28, 28, 31) } else { Color32::from_rgb(70, 70, 76) };
            painter.circle_filled(center, radius - 6.0, body);
            painter.circle_stroke(
                center,
                radius - 6.0,
                Stroke::new(1.0_f32, if active { accent } else { Color32::from_gray(90) }),
            );
            let angle = (start + SWEEP * t).to_radians();
            let dir = vec2(angle.cos(), angle.sin());
            painter.line_segment(
                [center + dir * (radius * 0.18), center + dir * (radius - 9.0)],
                Stroke::new(2.5_f32, Color32::from_gray(235)),
            );
            // Touch and keyboard users don't have to hover to compare values.
            painter.text(pos2(rect.center().x, rect.top() + self.size + 1.0), Align2::CENTER_TOP,
                self.label, label_font, palette.text_dim);
            painter.text(pos2(rect.center().x, rect.bottom() - 1.0), Align2::CENTER_BOTTOM,
                &value_text, FontId::monospace(style::text::SMALL), if active { accent } else { palette.text });
            style::focus_ring(ui, &response, palette.accent);
        }
        let (value, label) = (*self.value as f64, self.label.to_string());
        response.widget_info(|| egui::WidgetInfo::slider(response.enabled(), value, label.clone()));
        response.on_hover_text(trf!(
            "{}: {value_text}\nDrag, scroll or use Left/Right to turn (Shift: fine). Double-click to reset; right-click to type.",
            "{}: {value_text}\nArraste, role ou use Esquerda/Direita (Shift: ajuste fino). Clique duplo para redefinir; botão direito para digitar.",
            self.label
        ))
    }
}

/// Knob over a `usize` (e.g. delay taps).
pub fn knob_usize(
    ui: &mut Ui,
    value: &mut usize,
    range: RangeInclusive<usize>,
    label: &str,
    default: usize,
    color: Color32,
) -> Response {
    let mut v = *value as f32;
    let response = ui.add(
        Knob::new(&mut v, (*range.start() as f32)..=(*range.end() as f32), label)
            .integer()
            .default_value(default as f32)
            .color(color),
    );
    *value = (v.round() as usize).clamp(*range.start(), *range.end());
    response
}

/// A round status light. Clickable.
pub fn led(ui: &mut Ui, on: bool, size: f32, on_color: Color32) -> Response {
    let palette = Palette::of(ui.ctx());
    let touch = ui.ctx().screen_rect().width() < style::NARROW_WIDTH;
    let target = if touch { size.max(style::TOUCH_TARGET) } else { size.max(20.0) };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(target), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, response.enabled(), on,
        tr("Effect enabled", "Efeito ligado")));
    style::focus_ring(ui, &response, palette.accent);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let c = rect.center();
        let r = size / 2.0 - 1.0;
        if on {
            painter.circle_filled(c, r + 2.5, on_color.gamma_multiply(0.25));
            painter.circle_filled(c, r, on_color);
            painter.circle_filled(c + vec2(-r * 0.3, -r * 0.3), r * 0.3, Color32::from_white_alpha(120));
        } else {
            painter.circle_filled(c, r, palette.led_off);
        }
        painter.circle_stroke(c, r, Stroke::new(1.0_f32, Color32::from_black_alpha(120)));
    }
    response
}

/// A stompbox footswitch: a metal button that looks pressed while held.
pub fn footswitch(ui: &mut Ui, on: bool) -> Response {
    let palette = Palette::of(ui.ctx());
    let state = if on { tr("On", "Ligado") } else { tr("Bypassed", "Em bypass") };
    let height = if ui.ctx().screen_rect().width() < style::NARROW_WIDTH { style::TOUCH_TARGET } else { 36.0 };
    let (rect, response) = ui.allocate_exact_size(vec2(110.0, height), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, response.enabled(), on,
        tr("Effect enabled", "Efeito ligado")));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, 6.0, if response.hovered() { palette.selected } else { palette.panel });
        painter.rect_stroke(rect, 6.0, Stroke::new(1.0_f32, palette.control_stroke), egui::StrokeKind::Inside);
        let c = pos2(rect.left() + 21.0, rect.center().y);
        let r = 12.0;
        let pressed = response.is_pointer_button_down_on();
        painter.circle_filled(c + vec2(0.0, 2.0), r, Color32::from_black_alpha(90));
        let outer = if response.hovered() { Color32::from_gray(200) } else { Color32::from_gray(170) };
        painter.circle_filled(c, r, outer);
        painter.circle_filled(c, r - 4.0, if pressed { Color32::from_gray(120) } else { Color32::from_gray(150) });
        painter.circle_stroke(c, r - 4.0, Stroke::new(1.0_f32, Color32::from_gray(100)));
        painter.circle_filled(c + vec2(-3.0, -4.0), 3.0, Color32::from_white_alpha(if on { 140 } else { 90 }));
        painter.text(pos2(c.x + r + 8.0, c.y), Align2::LEFT_CENTER, state, FontId::proportional(style::text::BODY), palette.text);
        style::focus_ring(ui, &response, palette.accent);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Meter ballistics: instant rise, 24 dB/s fall, 1.5 s peak hold and a
/// clip light that stays on for 2 s.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MeterState {
    pub level: f32,
    pub hold: f32,
    hold_secs: f32,
    pub clip_secs: f32,
}

/// Meter floor, dB.
pub const METER_FLOOR_DB: f32 = -60.0;

fn to_db(level: f32) -> f32 {
    20.0 * level.max(1e-6).log10()
}

impl MeterState {
    pub fn update(&mut self, peak: f32, dt: f32) {
        let peak = peak.abs().min(1.0);
        let fallen = 10f32.powf((to_db(self.level) - 24.0 * dt) / 20.0);
        self.level = peak.max(if self.level > 1e-6 { fallen } else { 0.0 });
        self.hold_secs -= dt;
        if peak >= self.hold {
            self.hold = peak;
            self.hold_secs = 1.5;
        } else if self.hold_secs <= 0.0 {
            // Hold expired: the marker falls with the meter.
            self.hold = self.level;
        }
        self.clip_secs = if peak >= 0.999 { 2.0 } else { (self.clip_secs - dt).max(0.0) };
    }

    /// 0..1 position on the meter for a linear level.
    pub fn fraction(level: f32) -> f32 {
        ((to_db(level) - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0)
    }
}

/// A horizontal peak meter, `size` wide. Hover shows the level in dBFS.
pub fn level_meter(ui: &mut Ui, state: &MeterState, size: Vec2, label: &str) -> Response {
    let palette = Palette::of(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        // Keep the jack name on the panel, never over a variable-color peak.
        // Reserve the same gutter for IN and OUT so stacked scales line up.
        let label_w = if label.is_empty() { 0.0 } else { 26.0 };
        let track = Rect::from_min_max(pos2(rect.left() + label_w, rect.center().y - 4.0), pos2(rect.right(), rect.center().y + 4.0));
        painter.rect_filled(track, 2.0, ui.visuals().extreme_bg_color);
        let clip_w = 5.0;
        let bar = Rect::from_min_max(track.min, pos2(track.max.x - clip_w - 2.0, track.max.y));
        // Colored segments: green to -12 dB, yellow to -3 dB, red above.
        let frac = MeterState::fraction(state.level);
        let segments = [(-12.0, palette.ok), (-3.0, palette.warn), (0.0, palette.danger)];
        let mut from = 0.0;
        for (db, color) in segments {
            let to = ((db - METER_FLOOR_DB) / -METER_FLOOR_DB).min(frac);
            if to > from {
                let r = Rect::from_min_max(
                    pos2(bar.left() + bar.width() * from, bar.top()),
                    pos2(bar.left() + bar.width() * to, bar.bottom()),
                );
                painter.rect_filled(r, 1.0, color);
            }
            from = from.max((db - METER_FLOOR_DB) / -METER_FLOOR_DB);
        }
        let hold_x = bar.left() + bar.width() * MeterState::fraction(state.hold);
        if state.hold > 1e-4 {
            painter.line_segment([pos2(hold_x, bar.top()), pos2(hold_x, bar.bottom())], Stroke::new(1.5_f32, palette.text));
        }
        let clip = Rect::from_min_max(pos2(track.max.x - clip_w, track.min.y), track.max);
        painter.rect_filled(
            clip,
            1.0,
            if state.clip_secs > 0.0 { palette.danger } else { palette.danger.gamma_multiply(0.2) },
        );
        if !label.is_empty() {
            painter.text(
                pos2(rect.left(), rect.center().y),
                Align2::LEFT_CENTER,
                label,
                FontId::monospace(style::text::SMALL),
                palette.text,
            );
        }
    }
    let db = to_db(state.hold);
    let text = if state.hold < 1e-5 { tr("silence", "silêncio").to_string() } else { trf!("peak {db:.1} dBFS", "pico {db:.1} dBFS") };
    let clip_text = if state.clip_secs > 0.0 { tr(" · CLIPPING", " · CLIPANDO") } else { "" };
    response.on_hover_text(format!("{label} {text}{clip_text}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knob_mapping_round_trips_linear_and_log() {
        let mut v = 0.0;
        let k = Knob::new(&mut v, -12.0..=12.0, "x");
        assert!((k.value_to_t(0.0) - 0.5).abs() < 1e-6);
        assert!((k.t_to_value(0.25) + 6.0).abs() < 1e-5);
        let mut f = 1000.0;
        let k = Knob::new(&mut f, 100.0..=10_000.0, "f").logarithmic(true);
        assert!((k.value_to_t(1000.0) - 0.5).abs() < 1e-5);
        assert!((k.t_to_value(0.5) - 1000.0).abs() < 0.1);
        let mut n = 0.0;
        let k = Knob::new(&mut n, 1.0..=8.0, "n").integer();
        assert_eq!(k.t_to_value(0.49), 4.0);
    }

    #[test]
    fn meter_falls_slowly_and_holds_peaks() {
        let mut m = MeterState::default();
        m.update(0.5, 0.016);
        assert_eq!(m.level, 0.5);
        m.update(0.0, 0.5); // 12 dB lower after half a second
        assert!((to_db(m.level) - (to_db(0.5) - 12.0)).abs() < 0.1);
        assert_eq!(m.hold, 0.5);
        m.update(1.0, 0.016);
        assert!(m.clip_secs > 0.0);
    }

    #[test]
    fn formats_kilohertz() {
        assert_eq!(format_value(2500.0, 0, " Hz"), "2.5 kHz");
        assert_eq!(format_value(250.0, 0, " Hz"), "250 Hz");
        assert_eq!(format_value(0.5, 2, ""), "0.50");
    }

    /// Runs frames with the pointer over the first knob of a tall scroll
    /// area, scrolling `wheel` points per frame; returns (value, taps, scroll offset).
    fn scroll_over_knobs(wheel: f32, frames: usize) -> (f32, usize, f32) {
        let ctx = egui::Context::default();
        let (mut value, mut taps) = (5.0, 4);
        let mut offset = 0.0;
        let mut knob_centers = [Pos2::ZERO; 2];
        for frame in 0..frames + 2 {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
                ..Default::default()
            };
            // Frame 0 lays out, frame 1 hovers, then scroll over each knob in turn.
            if frame > 0 {
                let target = knob_centers[(frame - 1) % 2];
                input.events.push(egui::Event::PointerMoved(target));
            }
            if frame > 1 {
                input.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, wheel),
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let out = egui::ScrollArea::vertical().show(ui, |ui| {
                        knob_centers[0] = ui.add(Knob::new(&mut value, 0.0..=10.0, "Gain")).rect.center();
                        knob_centers[1] = knob_usize(ui, &mut taps, 1..=8, "Taps", 4, Color32::RED).rect.center();
                        ui.add_space(2000.0);
                    });
                    offset = out.state.offset.y;
                });
            });
        }
        (value, taps, offset)
    }

    #[test]
    fn wheel_over_knob_turns_it_instead_of_scrolling() {
        // Wheel up turns up; 4 points over the float knob is 4/800 of the range.
        let (value, taps, offset) = scroll_over_knobs(4.0, 20);
        assert!((value - (5.0 + 10.0 * 4.0 * 10.0 / SCROLL_PIXELS)).abs() < 1e-3, "{value}");
        // 10 frames × 4 points on the integer knob is one 40-point notch: one step.
        assert_eq!(taps, 5);
        assert_eq!(offset, 0.0);
        // Wheel down would scroll the page if the knobs didn't take it.
        let (value, taps, offset) = scroll_over_knobs(-4.0, 20);
        assert!(value < 5.0);
        assert_eq!(taps, 3);
        assert_eq!(offset, 0.0);
    }

    #[test]
    fn knob_keeps_name_and_value_visible_and_accepts_fine_keys() {
        let ctx = egui::Context::default();
        let mut value = 5.0;
        let mut frame = |key: Option<(egui::Key, egui::Modifiers)>, focus: bool| {
            let mut input = egui::RawInput::default();
            if let Some((key, modifiers)) = key {
                input.modifiers = modifiers;
                input.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
            }
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let r = ui.add(Knob::new(&mut value, 0.0..=10.0, "Gain").suffix(" dB"));
                    if focus { r.request_focus(); }
                });
            });
            let labels: Vec<_> = out.shapes.iter().filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text().to_owned()), _ => None,
            }).collect();
            assert!(labels.iter().any(|s| s == "Gain"));
            assert!(labels.contains(&format!("{value:.2} dB")), "{labels:?}");
            value
        };
        assert_eq!(frame(None, true), 5.0);
        assert!((frame(Some((egui::Key::ArrowRight, egui::Modifiers::NONE)), false) - 5.10).abs() < 1e-4);
        assert!((frame(Some((egui::Key::ArrowLeft, egui::Modifiers::SHIFT)), false) - 5.08).abs() < 1e-4);
    }

    #[test]
    fn slow_integer_drag_accumulates_and_double_click_restores_default() {
        let ctx = egui::Context::default();
        let mut value = 4.0;
        let mut frame = |time, events| {
            let mut rect = Rect::NOTHING;
            let input = egui::RawInput { time: Some(time), events, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rect = ui.add(Knob::new(&mut value, 1.0..=8.0, "Taps").integer().default_value(3.0)).rect;
                });
            });
            (rect.center(), value)
        };
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let (start, _) = frame(0.0, vec![]);
        frame(0.1, vec![egui::Event::PointerMoved(start), button(start, true)]);
        let mut end = start;
        for i in 1..=32 {
            end = start + vec2(i as f32 * 2.0, 0.0);
            frame(0.1 + i as f64 * 0.02, vec![egui::Event::PointerMoved(end)]);
        }
        assert_eq!(frame(0.8, vec![button(end, false)]).1, 7.0);
        frame(2.0, vec![egui::Event::PointerMoved(start), button(start, true)]);
        frame(2.05, vec![button(start, false)]);
        frame(2.10, vec![button(start, true)]);
        assert_eq!(frame(2.15, vec![button(start, false)]).1, 3.0);
    }

    #[test]
    fn phone_switches_and_toolbar_icons_have_physical_touch_targets() {
        let ctx = egui::Context::default();
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(390.0, 844.0))), ..Default::default() };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for r in [led(ui, true, 13.0, Color32::RED), footswitch(ui, false), style::icon_button(ui, egui::Button::new("▶"), "Next preset")] {
                    assert!(r.rect.width() >= 48.0 && r.rect.height() >= 48.0, "{:?}", r.rect);
                }
            });
        });
    }

    #[test]
    fn widgets_render_without_panicking() {
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut v = 1.0;
                ui.add(Knob::new(&mut v, 0.0..=5.0, "Gain").default_value(1.0));
                let mut taps = 3;
                knob_usize(ui, &mut taps, 1..=8, "Taps", 4, Color32::RED);
                led(ui, true, 14.0, Color32::RED);
                footswitch(ui, false);
                level_meter(ui, &MeterState { level: 0.5, hold: 0.7, ..Default::default() }, vec2(100.0, 10.0), "IN");
            });
        });
    }
}
