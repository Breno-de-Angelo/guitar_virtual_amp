//! "Analyzer" page: an oscilloscope triggered on rising zero crossings (so
//! a held note stands still) and a log-frequency spectrum in dBFS with
//! peak hold. Both read the same guitar sample buffer as the tuner.

use std::collections::VecDeque;

use eframe::egui::{ComboBox, RichText, Ui};
use egui_plot::{GridMark, Line, Plot, PlotPoints, log_grid_spacer};

use crate::frontend::lib::fft::SpectrumAnalyzer;
use crate::frontend::style::Palette;
use crate::shared::config::GLOBAL_CONFIG;
use crate::shared::i18n::tr;

const TIME_BASES_MS: [f32; 5] = [5.0, 10.0, 20.0, 40.0, 80.0];

pub struct AnalyzerPage {
    analyzer: SpectrumAnalyzer,
    smoothed: Vec<f64>,
    peak_hold: Vec<f64>,
    frozen: Option<(Vec<f64>, Vec<f64>)>,
    time_base_ms: f32,
    show_peaks: bool,
}

impl Default for AnalyzerPage {
    fn default() -> Self {
        Self::new()
    }
}

/// Index of the first rising zero crossing that leaves `window` samples
/// after it, searching the older part of the buffer so the trace is stable.
pub fn trigger_index(samples: &[f64], window: usize) -> usize {
    let last_start = samples.len().saturating_sub(window);
    let search_from = last_start.saturating_sub(window);
    (search_from..last_start)
        .rev()
        .find(|&i| i > 0 && samples[i - 1] < 0.0 && samples[i] >= 0.0)
        .unwrap_or(last_start)
}

impl AnalyzerPage {
    pub fn new() -> Self {
        Self {
            analyzer: SpectrumAnalyzer::new(4096),
            smoothed: Vec::new(),
            peak_hold: Vec::new(),
            frozen: None,
            time_base_ms: 20.0,
            show_peaks: true,
        }
    }

    fn controls(
        &mut self,
        ui: &mut Ui,
        buffer: &VecDeque<f64>,
        dry: &mut bool,
        tr: impl Fn(&'static str, &'static str) -> &'static str,
    ) -> bool {
        // Budget whole groups, including their leading separator, rather than
        // letting a label or the last time-base choice wrap on its own.
        const TIME_CHOICES_WIDTH: f32 = 340.0;
        const TIME_MENU_WIDTH: f32 = 160.0;
        const HOLD_GROUP_WIDTH: f32 = 320.0;
        let mut source_changed = false;
        let narrow = ui.available_width() < crate::frontend::style::NARROW_WIDTH;
        ui.horizontal_wrapped(|ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Signal:", "Sinal:"));
                source_changed |= ui.selectable_value(dry, false, tr("After pedals", "Após pedais")).changed();
                source_changed |= ui.selectable_value(dry, true, tr("Dry", "Direto"))
                    .on_hover_text(tr("Guitar before the pedals", "Guitarra antes dos pedais")).changed();
            });
            let room = ui.available_size_before_wrap().x;
            if room < TIME_MENU_WIDTH {
                ui.end_row();
            } else {
                ui.separator();
            }
            ui.horizontal(|ui| {
                if room >= TIME_CHOICES_WIDTH {
                    ui.label(tr("Time base (ms):", "Base de tempo (ms):"));
                    for ms in TIME_BASES_MS {
                        ui.selectable_value(&mut self.time_base_ms, ms, format!("{ms:.0}"));
                    }
                } else {
                    let label = ui.label(tr("Window:", "Janela:"));
                    ComboBox::from_id_salt("analyzer_time_base").width(80.0)
                        .selected_text(format!("{:.0} ms", self.time_base_ms))
                        .show_ui(ui, |ui| {
                            for ms in TIME_BASES_MS {
                                ui.selectable_value(&mut self.time_base_ms, ms, format!("{ms:.0} ms"));
                            }
                        })
                        .response.labelled_by(label.id);
                }
            });
            if ui.available_size_before_wrap().x < HOLD_GROUP_WIDTH {
                ui.end_row();
            } else {
                ui.separator();
            }
            let mut frozen = self.frozen.is_some();
            if ui.toggle_value(&mut frozen, tr("❄ Freeze", "❄ Congelar")).on_hover_text(tr("Hold the current picture", "Manter a imagem atual")).changed() {
                self.frozen = None;
                if frozen {
                    let wave: Vec<f64> = buffer.iter().copied().collect();
                    self.frozen = Some((wave, self.smoothed.clone()));
                }
            }
            ui.checkbox(&mut self.show_peaks, tr("Peak hold", "Segurar picos"));
            if ui.button(tr("Reset peaks", "Zerar picos")).clicked() {
                self.peak_hold.clear();
            }
        });
        source_changed
    }

    /// Draws the page. `dry` picks the guitar before (true) or after the
    /// pedals; returns `true` when the user changed it.
    pub fn ui(&mut self, ui: &mut Ui, buffer: &VecDeque<f64>, dry: &mut bool) -> bool {
        let palette = Palette::of(ui.ctx());
        let rate = GLOBAL_CONFIG.sample_rate as f64;
        let source_changed = self.controls(ui, buffer, dry, tr);

        let (wave, spectrum) = match &self.frozen {
            Some((w, s)) => (w.clone(), s.clone()),
            None => {
                let db = self.analyzer.db(buffer);
                if self.smoothed.len() != db.len() {
                    self.smoothed = db.clone();
                }
                for (s, d) in self.smoothed.iter_mut().zip(&db) {
                    // Fast attack, slower release, like an analog analyzer.
                    *s = if *d > *s { *d } else { *s * 0.8 + *d * 0.2 };
                }
                if self.peak_hold.len() != db.len() {
                    self.peak_hold = vec![-200.0; db.len()];
                }
                for (p, d) in self.peak_hold.iter_mut().zip(&self.smoothed) {
                    *p = p.max(*d);
                }
                (buffer.iter().copied().collect(), self.smoothed.clone())
            }
        };

        let height = ((ui.available_height() - 64.0) / 2.0).max(120.0);
        ui.label(RichText::new(tr("Waveform", "Forma de onda")).color(palette.text_dim));
        let window = ((self.time_base_ms / 1000.0) as f64 * rate) as usize;
        let start = trigger_index(&wave, window);
        let points: PlotPoints = wave[start..(start + window).min(wave.len())]
            .iter()
            .enumerate()
            .map(|(i, &y)| [i as f64 / rate * 1000.0, y])
            .collect();
        Plot::new("analyzer_waveform")
            .height(height)
            .default_x_bounds(0.0, self.time_base_ms as f64)
            // A little headroom so the ±1 labels don't sit on the time axis.
            .default_y_bounds(-1.15, 1.15)
            .y_grid_spacer(|_| [-1.0, -0.5, 0.0, 0.5, 1.0].map(|value| GridMark { value, step_size: 0.5 }).to_vec())
            .y_axis_formatter(|mark, _| if mark.value.fract() == 0.0 { format!("{:.0}", mark.value) } else { format!("{:.1}", mark.value) })
            .allow_drag(false)
            .allow_zoom(false)
            .allow_scroll(false)
            .x_axis_formatter(|mark, _| format!("{:.0} ms", mark.value))
            .show(ui, |plot_ui| {
                plot_ui.line(Line::new("wave", points).color(palette.accent).width(1.5_f32));
            });

        ui.label(RichText::new(tr("Spectrum (dBFS)", "Espectro (dBFS)")).color(palette.text_dim));
        let bin_hz = rate / self.analyzer.size() as f64;
        let to_points = |values: &[f64]| -> PlotPoints<'static> {
            values
                .iter()
                .enumerate()
                .skip(1)
                .map(|(i, &db)| [(i as f64 * bin_hz).log10(), db.max(-120.0)])
                .filter(|[x, _]| *x >= 20f64.log10() && *x <= 20_000f64.log10())
                .collect()
        };
        let spectrum_points = to_points(&spectrum);
        let peak_points = (self.show_peaks && self.frozen.is_none()).then(|| to_points(&self.peak_hold));
        Plot::new("analyzer_spectrum")
            .height(height)
            .default_x_bounds(20f64.log10(), 20_000f64.log10())
            .default_y_bounds(-100.0, 0.0)
            .allow_drag(false)
            .allow_zoom(false)
            .allow_scroll(false)
            .x_grid_spacer(log_grid_spacer(10))
            .x_axis_formatter(|mark: GridMark, _| {
                let hz = 10f64.powf(mark.value);
                if hz >= 1000.0 { format!("{:.0} kHz", hz / 1000.0) } else { format!("{hz:.0} Hz") }
            })
            .y_axis_formatter(|mark, _| format!("{:.0} dB", mark.value))
            .label_formatter(|_, p| format!("{:.0} Hz, {:.1} dB", 10f64.powf(p.x), p.y))
            .show(ui, |plot_ui| {
                if let Some(peaks) = peak_points {
                    plot_ui.line(Line::new("peak", peaks).color(palette.text_dim.gamma_multiply(0.6)).width(1.0_f32));
                }
                plot_ui.line(Line::new("spectrum", spectrum_points).color(palette.accent).width(1.5_f32).fill(-120.0_f32));
            });
        source_changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    #[test]
    fn trigger_finds_a_rising_zero_crossing() {
        let samples: Vec<f64> = (0..2000).map(|i| (i as f64 * 0.05).sin()).collect();
        let i = trigger_index(&samples, 500);
        assert!(i + 500 <= samples.len());
        assert!(samples[i - 1] < 0.0 && samples[i] >= 0.0);
        // Too little data for a full window: start at 0.
        assert_eq!(trigger_index(&[0.1, 0.2], 10), 0);
    }

    #[test]
    fn toolbar_fits_its_page_and_keeps_related_controls_on_one_row() {
        use crate::frontend::style;
        use crate::shared::i18n::Language;

        for lang in [Language::English, Language::Portuguese] {
            let tr = |en: &'static str, pt: &'static str| if lang == Language::English { en } else { pt };
            for (width, menu, rows) in [(374.0, true, 2), (600.0, false, 2), (1000.0, false, 1)] {
                let ctx = egui::Context::default();
                style::apply(&ctx, &Default::default(), width < style::NARROW_WIDTH, &mut None);
                let mut page = AnalyzerPage::new();
                page.time_base_ms = 80.0;
                let out = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let toolbar = ui.scope(|ui| {
                            // Constrain a fresh child: the central panel already occupies the viewport.
                            ui.set_width(width);
                            assert!((ui.available_width() - width).abs() < 0.5);
                            page.controls(ui, &VecDeque::new(), &mut true, tr)
                        });
                        assert!(!toolbar.inner, "layout alone must not change the signal source");
                        let rect = toolbar.response.rect;
                        let max_height = rows as f32 * ui.spacing().interact_size.y + (rows - 1) as f32 * ui.spacing().item_spacing.y;
                        assert!(rect.width() <= width + 1.0 && rect.height() <= max_height + 1.0, "{lang:?}, {width} pt: {rect:?}");
                    });
                });

                // Check the actual label positions, not just a breakpoint function.
                let y = |label: &str| out.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos.y + t.galley.size().y / 2.0),
                    _ => None,
                }).unwrap_or_else(|| panic!("{lang:?}, {width} pt: missing {label}"));
                let same_row = |a: f32, b: f32| (a - b).abs() < style::space::XS;
                let signal = y(tr("Signal:", "Sinal:"));
                for label in [tr("After pedals", "Após pedais"), tr("Dry", "Direto")] {
                    assert!(same_row(signal, y(label)));
                }
                if menu {
                    for label in [tr("Window:", "Janela:"), "80 ms"] {
                        assert!(same_row(signal, y(label)));
                    }
                } else {
                    for label in [tr("Time base (ms):", "Base de tempo (ms):"), "5", "10", "20", "40", "80"] {
                        assert!(same_row(signal, y(label)));
                    }
                }
                let hold = y(tr("❄ Freeze", "❄ Congelar"));
                assert_eq!(same_row(signal, hold), rows == 1);
                for label in [tr("Peak hold", "Segurar picos"), tr("Reset peaks", "Zerar picos")] {
                    assert!(same_row(hold, y(label)));
                }
            }
        }
    }

    #[test]
    fn page_renders_live_and_frozen() {
        let ctx = egui::Context::default();
        let mut page = AnalyzerPage::new();
        let buffer: VecDeque<f64> = (0..4096).map(|i| (i as f64 * 0.03).sin() * 0.5).collect();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| page.ui(ui, &buffer, &mut true));
        });
        page.frozen = Some((buffer.iter().copied().collect(), page.smoothed.clone()));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| page.ui(ui, &VecDeque::new(), &mut false));
        });
        assert!(!page.peak_hold.is_empty());
    }
}
