//! Two peaking bands: the handles show individual settings; the line is their combined response.

use std::ops::RangeInclusive;

use eframe::egui::{
    self, Align2, Color32, FontId, PointerButton, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2,
};

use super::{K, knobs};
use crate::frontend::style::{self, Palette};
use crate::shared::i18n::tr;
use crate::shared::pedals::{EqBandParams, ParametricEqParams};

const HZ: RangeInclusive<f32> = EqBandParams::MIN_HZ..=EqBandParams::MAX_HZ;
const DB: RangeInclusive<f32> = -EqBandParams::MAX_DB..=EqBandParams::MAX_DB;
const Q: RangeInclusive<f32> = EqBandParams::MIN_Q..=EqBandParams::MAX_Q;
const HZ_RATIO: f32 = EqBandParams::MAX_HZ / EqBandParams::MIN_HZ;
const PLOT_DB: f32 = 2.0 * EqBandParams::MAX_DB;
const GRAPH_HEIGHT: f32 = 120.0;
const DOT: f32 = 9.0;

pub(super) fn controls(ui: &mut Ui, p: &mut ParametricEqParams, color: Color32) -> bool {
    let id = ui.id().with("parametric_eq_band");
    let previous = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(0);
    let mut selected = previous;
    let mut changed = band_row(ui, p, &mut selected);

    // Only the handles claim a gesture. The rest of the graph can scroll with the board.
    let (frame, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), GRAPH_HEIGHT), Sense::hover());
    response.on_hover_text(graph_help());
    let plot = Plot::inside(frame);
    if plot.0.is_positive() {
        changed |= handles(ui, frame, plot, p, &mut selected);
    }
    if selected != previous {
        ui.data_mut(|d| d.insert_temp(id, selected));
        ui.ctx().request_repaint();
    }

    let band = &mut p.bands[selected];
    let d = ParametricEqParams::default().bands[selected];
    let k = K { color };
    changed |= ui
        .push_id(("eq_knobs", selected), |ui| {
            knobs(ui, |ui| {
                let mut edited = k.log(
                    ui,
                    &mut band.frequency_hz,
                    HZ,
                    "Freq",
                    " Hz",
                    d.frequency_hz,
                );
                edited |= k.db(ui, &mut band.gain_db, DB, "Gain", d.gain_db);
                edited |= k.log(ui, &mut band.q, Q, "Q", "", d.q);
                edited
            })
        })
        .inner;

    // Paint after the knobs so the curve and handles reflect edits in this frame.
    if ui.is_rect_visible(frame) && plot.0.is_positive() {
        paint(ui, frame, plot, p, selected, color);
    }
    changed
}

fn graph_help() -> &'static str {
    tr(
        "Drag a number left/right for frequency or up/down for gain. The curve combines both bands. Use the band buttons when the handles overlap.",
        "Arraste um número na horizontal para ajustar a frequência ou na vertical para ajustar o ganho. A curva combina as duas bandas. Se os pontos coincidirem, use os botões de banda.",
    )
}

fn band_row(ui: &mut Ui, p: &mut ParametricEqParams, selected: &mut usize) -> bool {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = style::space::XS;
        ui.spacing_mut().button_padding.x = style::space::XS;
        ui.radio_value(selected, 0, tr("Band 1", "Banda 1"));
        ui.radio_value(selected, 1, tr("Band 2", "Banda 2"));

        // The shared knobs' numeric editors normally require a context click. Provide the
        // same parameters as labelled native inputs reachable by Tab (also useful on touch).
        let edit = ui.button(tr("Values", "Valores")).on_hover_text(tr(
            "Type values for the selected band",
            "Digite os valores da banda selecionada",
        ));
        egui::Popup::menu(&edit)
            .id(edit.id.with(*selected))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| numeric_values(ui, &mut p.bands[*selected]))
            .is_some_and(|r| r.inner)
    })
    .inner
}

fn numeric_values(ui: &mut Ui, band: &mut EqBandParams) -> bool {
    let mut changed = false;
    for (name, value, range, step, unit) in [
        (
            tr("Frequency", "Frequência"),
            &mut band.frequency_hz,
            HZ,
            1.0,
            " Hz",
        ),
        (tr("Gain", "Ganho"), &mut band.gain_db, DB, 0.1, " dB"),
        ("Q", &mut band.q, Q, 0.01, ""),
    ] {
        ui.horizontal(|ui| {
            let label = ui.label(name);
            let mut entry = *value;
            let field = egui::DragValue::new(&mut entry)
                .range(range.clone())
                .clamp_existing_to_range(false)
                .speed(step)
                .suffix(unit)
                // Tabbing past an unedited field must round-trip the original f32 on blur.
                .custom_formatter(|v, _| (v as f32).to_string());
            if ui.add(field).labelled_by(label.id).changed() && entry.is_finite() {
                let entry = entry.clamp(*range.start(), *range.end());
                if entry != *value {
                    *value = entry;
                    changed = true;
                }
            }
        });
    }
    changed
}

#[derive(Clone, Copy)]
struct Plot(Rect);

impl Plot {
    fn inside(frame: Rect) -> Self {
        // Gutters keep tick labels and the entire numbered discs inside even at 40 Hz/10 kHz.
        Self(Rect::from_min_max(
            frame.min + vec2(40.0, style::space::S),
            frame.max - vec2(style::space::M, style::space::XL),
        ))
    }

    fn x(self, hz: f32) -> f32 {
        let t = (hz.clamp(EqBandParams::MIN_HZ, EqBandParams::MAX_HZ) / EqBandParams::MIN_HZ).ln()
            / HZ_RATIO.ln();
        self.0.left() + t * self.0.width()
    }

    fn y(self, db: f32) -> f32 {
        self.0.center().y - db.clamp(-PLOT_DB, PLOT_DB) * self.0.height() / (2.0 * PLOT_DB)
    }

    fn point(self, b: &EqBandParams) -> Pos2 {
        pos2(self.x(b.frequency_hz), self.y(b.gain_db))
    }

    fn curve(self, p: &ParametricEqParams) -> Vec<Pos2> {
        let steps = self.0.width().ceil().clamp(64.0, 512.0) as usize;
        let mut points: Vec<_> = (0..=steps)
            .map(|i| {
                let t = i as f32 / steps as f32;
                let hz = EqBandParams::MIN_HZ * HZ_RATIO.powf(t);
                pos2(
                    self.0.left() + t * self.0.width(),
                    self.y(p.response_db(hz)),
                )
            })
            .collect();
        // Also sample the exact centers: a high-Q peak can fall between two screen columns.
        for band in &p.bands {
            let x = self.x(band.frequency_hz);
            let i = points.partition_point(|pt| pt.x < x);
            if points.get(i).is_none_or(|pt| pt.x != x) {
                points.insert(i, pos2(x, self.y(p.response_db(band.frequency_hz))));
            }
        }
        points
    }
}

#[derive(Clone, Copy)]
struct Grab {
    press: Pos2,
    start: EqBandParams,
}

impl Grab {
    fn apply(self, plot: Plot, pointer: Pos2, band: &mut EqBandParams) -> bool {
        // Relative to the original press, not the cursor at the drag threshold or the last
        // frame. A vertical drag leaves frequency bit-exact; returning to the press restores it.
        let delta = pointer - self.press;
        let hz = (self.start.frequency_hz * HZ_RATIO.powf(delta.x / plot.0.width()))
            .clamp(EqBandParams::MIN_HZ, EqBandParams::MAX_HZ);
        let db_per_point = 2.0 * PLOT_DB / plot.0.height();
        let db = (self.start.gain_db - delta.y * db_per_point)
            .clamp(-EqBandParams::MAX_DB, EqBandParams::MAX_DB);
        // A half-point-wide tolerance makes the neutral line landable on a pixel grid.
        // Do not snap an existing small gain just because the user moved horizontally.
        let db = if delta.y != 0.0 && db.abs() <= 0.5 * db_per_point {
            0.0
        } else {
            db
        };
        if (band.frequency_hz, band.gain_db) == (hz, db) {
            return false;
        }
        (band.frequency_hz, band.gain_db) = (hz, db);
        true
    }
}

fn handles(
    ui: &mut Ui,
    frame: Rect,
    plot: Plot,
    p: &mut ParametricEqParams,
    selected: &mut usize,
) -> bool {
    let hit_size = Vec2::splat(ui.spacing().interact_size.y.max(2.0 * DOT));
    let mut changed = false;
    // egui hit-tests the topmost widget first; the radio buttons decide ties at coincident dots.
    for i in [1 - *selected, *selected] {
        let id = ui.id().with(("parametric_handle", i));
        let hit = Rect::from_center_size(plot.point(&p.bands[i]), hit_size).intersect(frame);
        // Native selectors and numeric inputs are the keyboard path; avoid redundant tab stops.
        let sense = Sense::click_and_drag() - Sense::focusable_noninteractive();
        let r = ui
            .interact(hit, id, sense)
            .on_hover_and_drag_cursor(egui::CursorIcon::Grab);
        if r.clicked_by(PointerButton::Primary) || r.drag_started_by(PointerButton::Primary) {
            *selected = i;
        }
        if r.drag_started_by(PointerButton::Primary)
            && let Some(press) = ui.input(|s| s.pointer.press_origin())
        {
            let press = ui
                .ctx()
                .layer_transform_from_global(r.layer_id)
                .map_or(press, |t| t * press);
            let grab = Grab {
                press,
                start: p.bands[i],
            };
            ui.data_mut(|d| d.insert_temp(id, grab));
        }
        if (r.dragged_by(PointerButton::Primary) || r.drag_stopped_by(PointerButton::Primary))
            && let Some(pointer) = r.interact_pointer_pos()
            && let Some(grab) = ui.data(|d| d.get_temp::<Grab>(id))
        {
            changed |= grab.apply(plot, pointer, &mut p.bands[i]);
        }
        if r.drag_stopped() {
            ui.data_mut(|d| d.remove::<Grab>(id));
        }
        r.on_hover_text(graph_help());
    }
    changed
}

fn paint(
    ui: &Ui,
    frame: Rect,
    plot: Plot,
    p: &ParametricEqParams,
    selected: usize,
    color: Color32,
) {
    let palette = Palette::of(ui.ctx());
    let painter = ui.painter_at(frame);
    let font = FontId::proportional(style::text::SMALL);
    let grid = Stroke::new(1.0_f32, palette.card_stroke);
    painter.rect_filled(
        frame,
        ui.visuals().widgets.noninteractive.corner_radius,
        palette.panel,
    );
    for db in [
        -PLOT_DB,
        -EqBandParams::MAX_DB,
        0.0,
        EqBandParams::MAX_DB,
        PLOT_DB,
    ] {
        let y = plot.y(db);
        let zero = db == 0.0;
        painter.hline(
            plot.0.x_range(),
            y,
            if zero {
                Stroke::new(1.0_f32, palette.text_dim)
            } else {
                grid
            },
        );
        painter.text(
            pos2(plot.0.left() - DOT - style::space::XS, y),
            Align2::RIGHT_CENTER,
            if zero {
                "0 dB".to_owned()
            } else {
                format!("{db:+.0}")
            },
            font.clone(),
            palette.text_dim,
        );
    }
    for (hz, label, align) in [
        (EqBandParams::MIN_HZ, "40 Hz", Align2::LEFT_TOP),
        (1000.0, "1 kHz", Align2::CENTER_TOP),
        (EqBandParams::MAX_HZ, "10 kHz", Align2::RIGHT_TOP),
    ] {
        let x = plot.x(hz);
        painter.vline(x, plot.0.y_range(), grid);
        painter.text(
            pos2(x, plot.0.bottom() + style::space::XS),
            align,
            label,
            font.clone(),
            palette.text_dim,
        );
    }
    painter.add(egui::Shape::line(
        plot.curve(p),
        Stroke::new(2.0_f32, color),
    ));
    for i in [1 - selected, selected] {
        let center = plot.point(&p.bands[i]);
        let (fill, text, edge) = if i == selected {
            (palette.accent, palette.on_accent, palette.accent)
        } else {
            (palette.card, palette.text, palette.text_dim)
        };
        painter.circle(center, DOT, fill, Stroke::new(1.5_f32, edge));
        painter.text(
            center,
            Align2::CENTER_CENTER,
            ["1", "2"][i],
            font.clone(),
            text,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, FullOutput, Modifiers};

    const CARD_INNER: f32 = style::PEDAL_CARD_WIDTH - 22.0;

    fn plot() -> Plot {
        Plot::inside(Rect::from_min_size(
            pos2(12.25, 7.75),
            vec2(CARD_INNER, GRAPH_HEIGHT),
        ))
    }

    #[test]
    fn log_frequency_and_combined_db_axes() {
        let plot = plot();
        assert_eq!(plot.x(EqBandParams::MIN_HZ), plot.0.left());
        assert_eq!(plot.x(EqBandParams::MAX_HZ), plot.0.right());
        let middle = (EqBandParams::MIN_HZ * EqBandParams::MAX_HZ).sqrt();
        assert!((plot.x(middle) - plot.0.center().x).abs() < 1e-4);
        assert_eq!(plot.y(0.0), plot.0.center().y);
        for sign in [-1.0, 1.0] {
            // Coincident narrow bells reach +/-24 dB, not the handle's +/-12 dB.
            let b = EqBandParams {
                frequency_hz: 1731.0,
                gain_db: sign * EqBandParams::MAX_DB,
                q: EqBandParams::MAX_Q,
            };
            let p = ParametricEqParams { bands: [b; 2] };
            let points = plot.curve(&p);
            assert!(points.windows(2).all(|pair| pair[0].x < pair[1].x));
            let center = points
                .iter()
                .find(|pt| pt.x == plot.x(b.frequency_hz))
                .unwrap();
            let edge = if sign > 0.0 {
                plot.0.top()
            } else {
                plot.0.bottom()
            };
            assert!((center.y - edge).abs() < 0.1);
            assert!((center.y - plot.point(&b).y).abs() > 10.0);
        }
    }

    #[test]
    fn off_center_grab_preserves_axes_snaps_neutral_and_clamps_at_both_ends() {
        let plot = plot();
        let mut b = EqBandParams {
            frequency_hz: 873.25,
            gain_db: 0.125,
            q: 2.3,
        };
        let press = plot.point(&b) + vec2(5.0, -3.0);
        let grab = Grab { press, start: b };
        assert!(!grab.apply(plot, press, &mut b));
        assert!(grab.apply(
            plot,
            press + vec2(plot.x(1746.5) - plot.x(873.25), 0.0),
            &mut b
        ));
        assert!((b.frequency_hz - 1746.5).abs() < 0.01);
        assert_eq!(b.gain_db, grab.start.gain_db); // don't snap an intentional small gain horizontally
        let zero = press + vec2(0.0, plot.y(0.0) - plot.y(grab.start.gain_db));
        assert!(grab.apply(plot, zero, &mut b));
        assert_eq!((b.frequency_hz, b.gain_db), (grab.start.frequency_hz, 0.0));
        assert!(!grab.apply(plot, zero, &mut b));
        for (delta, hz, db) in [
            (
                vec2(2000.0, -2000.0),
                EqBandParams::MAX_HZ,
                EqBandParams::MAX_DB,
            ),
            (
                vec2(-2000.0, 2000.0),
                EqBandParams::MIN_HZ,
                -EqBandParams::MAX_DB,
            ),
        ] {
            assert!(grab.apply(plot, press + delta, &mut b));
            assert_eq!((b.frequency_hz, b.gain_db, b.q), (hz, db, grab.start.q));
        }
    }

    // Render just the controls; no application settings, files or audio devices are involved.
    fn frame(
        ctx: &Context,
        p: &mut ParametricEqParams,
        card: usize,
        width: f32,
        events: Vec<Event>,
    ) -> (bool, usize, FullOutput) {
        let mut changed = false;
        let mut selected = 0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width + 40.0, 450.0))),
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.push_id(("card", card), |ui| {
                    ui.set_width(width);
                    changed |= controls(ui, p, Palette::of(ctx).accent);
                    selected = ui
                        .data(|d| d.get_temp(ui.id().with("parametric_eq_band")))
                        .unwrap_or(0);
                    assert!(ui.min_rect().width() <= width + 0.5);
                });
            });
        });
        (changed, selected, output)
    }

    fn text_pos(output: &FullOutput, labels: &[&str]) -> Pos2 {
        output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if labels.contains(&t.galley.text()) => {
                    Some(t.pos + 0.5 * t.galley.size())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing label: {labels:?}"))
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn desktop_and_wide_phone_fit_three_knobs_without_editing() {
        for (width, touch) in [(CARD_INNER, false), (428.0, true)] {
            let ctx = Context::default();
            if touch {
                ctx.set_visuals(egui::Visuals::light());
                ctx.style_mut(|s| s.spacing.interact_size.y = style::TOUCH_TARGET);
            }
            let mut p = ParametricEqParams::default();
            let (changed, selected, output) = frame(&ctx, &mut p, 0, width, vec![]);
            assert!(!changed);
            assert_eq!(selected, 0);
            let freq = text_pos(&output, &["Freq"]);
            let gain = text_pos(&output, &["Gain", "Ganho"]);
            let q = text_pos(&output, &["Q"]);
            assert!(freq.x < gain.x && gain.x < q.x);
            assert_eq!((freq.y, gain.y), (q.y, q.y));
        }
    }

    #[test]
    fn clicking_a_handle_selects_it_and_keyboard_entry_edits_only_that_band() {
        let ctx = Context::default();
        let b = EqBandParams {
            frequency_hz: 160.0,
            gain_db: 0.0,
            q: 1.5,
        };
        let mut p = ParametricEqParams {
            bands: [
                b,
                EqBandParams {
                    frequency_hz: 3200.0,
                    q: 2.25,
                    ..b
                },
            ],
        };
        let mut render = |events| frame(&ctx, &mut p, 0, CARD_INNER, events);
        let click = |pos| {
            vec![
                Event::PointerMoved(pos),
                button(pos, true),
                button(pos, false),
            ]
        };
        let (_, _, out) = render(vec![]);
        let (changed, selected, out) = render(click(text_pos(&out, &["2"])));
        assert!(!changed);
        assert_eq!(selected, 1);

        assert!(!render(click(text_pos(&out, &["Values", "Valores"]))).0);
        let (_, _, out) = render(vec![]); // allow the popup to size itself
        // The knob also reads out "2.25": the popup's field is drawn last, on top.
        let field = out.shapes.iter().rev().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "2.25" => Some(t.pos + 0.5 * t.galley.size()),
            _ => None,
        }).expect("Q field in the popup");
        assert!(!render(click(field)).0);
        assert!(!render(vec![]).0); // focus the native numeric field, without changing it
        assert!(render(vec![Event::Text("3.5".into())]).0);
        assert_eq!((p.bands[0].q, p.bands[1].q), (1.5, 3.5));
    }

    #[test]
    fn selector_resolves_overlap_without_editing_and_drag_stays_with_that_card_and_band() {
        let ctx = Context::default();
        let b = EqBandParams {
            frequency_hz: 800.0,
            gain_db: 0.0,
            q: 1.5,
        };
        let mut p = ParametricEqParams { bands: [b; 2] };
        let (_, _, out) = frame(&ctx, &mut p, 0, CARD_INNER, vec![]);
        let radio = text_pos(&out, &["Band 2", "Banda 2"]);
        assert!(
            !frame(
                &ctx,
                &mut p,
                0,
                CARD_INNER,
                vec![Event::PointerMoved(radio), button(radio, true)]
            )
            .0
        );
        let (changed, selected, out) =
            frame(&ctx, &mut p, 0, CARD_INNER, vec![button(radio, false)]);
        assert!(!changed);
        assert_eq!(selected, 1);

        let press = text_pos(&out, &["2"]) + vec2(4.0, 3.0); // grab the edge, not the center
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 4.0),
            modifiers: Modifiers::NONE,
        };
        assert!(
            !frame(
                &ctx,
                &mut p,
                0,
                CARD_INNER,
                vec![Event::PointerMoved(press), wheel]
            )
            .0
        );
        assert!(
            ctx.input(|i| i.smooth_scroll_delta.y > 0.0),
            "the graph ate the wheel"
        );
        assert!(!frame(&ctx, &mut p, 0, CARD_INNER, vec![button(press, true)]).0);
        // Cross the drag threshold outside the original small handle. Use the press origin,
        // not this position, to choose the band and calculate displacement.
        let dest = press + vec2(0.0, -15.0);
        assert!(frame(&ctx, &mut p, 0, CARD_INNER, vec![Event::PointerMoved(dest)]).0);
        assert_eq!(p.bands[0].gain_db, b.gain_db);
        assert_eq!(
            (p.bands[1].frequency_hz, p.bands[1].q),
            (b.frequency_hz, b.q)
        );
        let expected = 15.0 * 2.0 * PLOT_DB / plot().0.height();
        assert!((p.bands[1].gain_db - expected).abs() < 1e-4);
        assert!(!frame(&ctx, &mut p, 0, CARD_INNER, vec![Event::PointerMoved(dest)]).0);
        // Honor the final mouse-up position, including a return to exactly neutral.
        assert!(frame(&ctx, &mut p, 0, CARD_INNER, vec![button(press, false)]).0);
        assert_eq!(p.bands[1].gain_db, 0.0);
        assert_eq!(frame(&ctx, &mut p, 1, CARD_INNER, vec![]).1, 0);
        assert_eq!(frame(&ctx, &mut p, 0, CARD_INNER, vec![]).1, 1);
    }
}
