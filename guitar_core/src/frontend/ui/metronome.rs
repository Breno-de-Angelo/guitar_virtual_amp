use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use eframe::egui::{self, RichText, Sense, Ui, vec2};

use crate::backend::controls::AudioControls;
use crate::frontend::lib::metronome::Metronome;
use crate::frontend::style::{self, Palette};
use crate::shared::i18n::tr;
use crate::shared::pedals::{PedalDescription, PedalInstance};
use crate::shared::settings::UiPrefs;
use crate::trf;

/// UI wrapper around `Metronome`: big BPM readout, tap tempo, start/stop,
/// beats per bar (the first beat is accented), click volume, beat lights,
/// and a "sync" button that writes the BPM into Delay/Tremolo pedals.
///
/// Mirrors `running`/`bpm` into atomics shared with the realtime output
/// callback (`backend::capture`), which generates the audible click. The
/// beat lights follow the clicks the audio thread reports
/// (`AudioControls::metronome_position`), so they flash with what you hear.
pub struct MetronomePanel {
    metronome: Metronome,
    audio_running: Arc<AtomicBool>,
    audio_bpm: Arc<AtomicU32>,
    controls: Arc<AudioControls>,
    last_clicks: u32,
    flash: f32,
}

/// Classic tempo markings, for the label under the BPM.
fn tempo_name(bpm: f32) -> &'static str {
    match bpm as u32 {
        0..=59 => "Largo",
        60..=75 => "Adagio",
        76..=107 => "Andante",
        108..=119 => "Moderato",
        120..=155 => "Allegro",
        156..=175 => "Vivace",
        _ => "Presto",
    }
}

impl MetronomePanel {
    pub fn new(audio_running: Arc<AtomicBool>, audio_bpm: Arc<AtomicU32>, controls: Arc<AudioControls>) -> Self {
        Self { metronome: Metronome::new(), audio_running, audio_bpm, controls, last_clicks: 0, flash: 0.0 }
    }

    /// Loads the persisted tempo, accent and volume.
    pub fn apply_prefs(&mut self, prefs: &UiPrefs) {
        self.metronome.bpm = prefs.metronome_bpm.clamp(30.0, 300.0);
        self.controls.set_metronome_beats_per_bar(prefs.metronome_beats_per_bar.min(12));
        self.controls.set_metronome_volume(prefs.metronome_volume);
        self.sync_audio();
    }

    fn sync_audio(&self) {
        self.audio_running.store(self.metronome.running, Ordering::Relaxed);
        self.audio_bpm.store(self.metronome.bpm.to_bits(), Ordering::Relaxed);
    }

    pub fn running(&self) -> bool {
        self.metronome.running
    }

    pub fn toggle(&mut self) {
        if self.metronome.running {
            self.metronome.stop();
        } else {
            self.metronome.start();
        }
        self.sync_audio();
    }

    /// External tempo is already measured in BPM; do not round it to a slider detent.
    pub fn set_bpm(&mut self, prefs: &mut UiPrefs, bpm: f32) -> bool {
        if !bpm.is_finite() { return false; }
        let bpm = bpm.clamp(30.0, 300.0);
        let changed = self.metronome.bpm != bpm || prefs.metronome_bpm != bpm;
        self.metronome.bpm = bpm;
        prefs.metronome_bpm = bpm;
        self.sync_audio();
        changed
    }

    pub fn tap(&mut self, prefs: &mut UiPrefs) {
        self.tap_at(prefs, std::time::Instant::now());
    }

    pub(crate) fn tap_at(&mut self, prefs: &mut UiPrefs, received_at: std::time::Instant) {
        self.metronome.tap_at(received_at);
        prefs.metronome_bpm = self.metronome.bpm;
        self.sync_audio();
    }

    /// The top bar's metronome button, "♩ 120 BPM": a click starts or stops
    /// it, and while it runs the note flashes on every click. `compact`
    /// drops the "BPM" (phones).
    pub fn compact_indicator(&mut self, ui: &mut Ui, compact: bool) -> egui::Response {
        let palette = Palette::of(ui.ctx());
        self.poll_clicks(ui.ctx());
        let running = self.metronome.running;
        let note_color = if running { palette.accent.gamma_multiply(0.35 + 0.65 * self.flash) } else { palette.text_dim };
        let mut job = egui::text::LayoutJob::default();
        let font = egui::FontId::proportional(style::text::BODY);
        job.append("♩ ", 0.0, egui::TextFormat::simple(font.clone(), note_color));
        let bpm = if compact { format!("{:.0}", self.metronome.bpm) } else { format!("{:.0} BPM", self.metronome.bpm) };
        job.append(&bpm, 0.0, egui::TextFormat::simple(font, if running { palette.text } else { palette.text_dim }));
        ui.add(egui::Button::new(job).selected(running))
    }

    fn poll_clicks(&mut self, ctx: &egui::Context) {
        let (_, clicks) = self.controls.metronome_position();
        if clicks != self.last_clicks {
            self.last_clicks = clicks;
            self.flash = 1.0;
        } else {
            self.flash = (self.flash - ctx.input(|i| i.stable_dt) * 6.0).max(0.0);
        }
    }

    /// Renders the panel. Returns `(pedal chain updated, prefs changed)`.
    pub fn ui(&mut self, ui: &mut Ui, pedal_chain: &mut [PedalInstance], prefs: &mut UiPrefs) -> (bool, bool) {
        let palette = Palette::of(ui.ctx());
        self.poll_clicks(ui.ctx());
        let mut prefs_changed = prefs.metronome_beats_per_bar > 12;
        prefs.metronome_beats_per_bar = prefs.metronome_beats_per_bar.min(12);
        let before = self.metronome.bpm;

        ui.vertical_centered(|ui| {
            ui.label(RichText::new(format!("{:.0}", self.metronome.bpm)).size(style::text::DISPLAY).strong());
            ui.label(RichText::new(format!("BPM · {}", tempo_name(self.metronome.bpm))).color(palette.text_dim));
        });
        ui.horizontal(|ui| {
            let width = 360.0;
            ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
            for (label, delta) in [("−5", -5.0), ("−1", -1.0)] {
                if ui.button(label).clicked() {
                    self.metronome.bpm += delta;
                }
            }
            ui.add(egui::Slider::new(&mut self.metronome.bpm, 30.0..=300.0).show_value(false));
            for (label, delta) in [("+1", 1.0), ("+5", 5.0)] {
                if ui.button(label).clicked() {
                    self.metronome.bpm += delta;
                }
            }
        });
        if self.metronome.bpm != before {
            self.metronome.bpm = self.metronome.bpm.clamp(30.0, 300.0).round();
        }

        // Beat lights.
        let beats = prefs.metronome_beats_per_bar.clamp(1, 12);
        let (current, _) = self.controls.metronome_position();
        ui.horizontal(|ui| {
            let size = 22.0;
            let width = beats as f32 * (size + 8.0);
            ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
            for b in 0..beats {
                let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
                let lit = self.metronome.running && b == current % beats;
                let base = if b == 0 && beats > 1 { palette.accent } else { palette.ok };
                let color = if lit { base.gamma_multiply(0.4 + 0.6 * self.flash.max(0.3)) } else { palette.control };
                ui.painter().circle_filled(rect.center(), size / 2.0 - 1.0, color);
            }
        });
        ui.add_space(style::space::S);

        ui.horizontal_wrapped(|ui| {
            let label = if self.metronome.running { tr("⏹ Stop", "⏹ Parar") } else { tr("▶ Start", "▶ Iniciar") };
            if ui.add(egui::Button::new(RichText::new(label).strong()).min_size(vec2(90.0, 0.0))).clicked() {
                self.toggle();
            }
            if ui.button(tr("👆 Tap", "👆 Marcar")).on_hover_text(tr("Tap a few times in tempo (key: T)", "Toque algumas vezes no tempo (tecla: T)")).clicked() {
                self.metronome.tap();
            }
            ui.separator();
            ui.label(tr("Beats per bar:", "Tempos por compasso:"));
            egui::ComboBox::from_id_salt("metronome_beats")
                .selected_text(if prefs.metronome_beats_per_bar <= 1 {
                    tr("no accent", "sem acento").to_string()
                } else {
                    prefs.metronome_beats_per_bar.to_string()
                })
                .width(90.0)
                .show_ui(ui, |ui| {
                    prefs_changed |= ui.selectable_value(&mut prefs.metronome_beats_per_bar, 0, tr("no accent", "sem acento")).changed();
                    for n in 2..=12 {
                        prefs_changed |= ui.selectable_value(&mut prefs.metronome_beats_per_bar, n, n.to_string()).changed();
                    }
                });
        });
        // Its own row: a slider is a group, which a wrapped row can't move to the next line.
        ui.horizontal(|ui| {
            ui.label(tr("Click volume:", "Volume do clique:"));
            ui.spacing_mut().slider_width = (ui.available_width() - 60.0).clamp(60.0, 200.0);
            prefs_changed |= ui.add(egui::Slider::new(&mut prefs.metronome_volume, 0.0..=2.0).fixed_decimals(1)).changed();
        });
        if prefs_changed {
            self.controls.set_metronome_beats_per_bar(prefs.metronome_beats_per_bar);
            self.controls.set_metronome_volume(prefs.metronome_volume);
        }
        if self.metronome.bpm != before || (prefs.metronome_bpm - self.metronome.bpm).abs() > 0.01 {
            prefs.metronome_bpm = self.metronome.bpm;
            prefs_changed = true;
        }

        // Mirror running/bpm into the atomics the realtime output callback reads
        // to generate the audible click.
        self.sync_audio();

        let mut updated = false;
        ui.add_space(style::space::XS);
        ui.horizontal_wrapped(|ui| {
            let quarter_ms = 60_000.0 / self.metronome.bpm;
            for (label, factor) in [("♩", 1.0), ("♪", 0.5), ("♪.", 0.75), ("♪³", 1.0 / 3.0)] {
                if ui
                    .button(trf!("Sync delays to {label}", "Sincronizar delays a {label}"))
                    .on_hover_text(trf!(
                        "Target: {:.0} ms. Delay time and tremolo rate stay within each pedal's range.",
                        "Alvo: {:.0} ms. O tempo do delay e a velocidade do tremolo respeitam a faixa de cada pedal.",
                        quarter_ms * factor
                    ))
                    .clicked()
                {
                    updated |= sync_pedals(pedal_chain, self.metronome.bpm, factor);
                }
            }
        });
        (updated, prefs_changed)
    }
}

/// Sets Delay times and Tremolo rates to `note` (in quarter notes) at `bpm`.
/// Returns whether any pedal changed.
pub fn sync_pedals(pedal_chain: &mut [PedalInstance], bpm: f32, note: f32) -> bool {
    let mut updated = false;
    for instance in pedal_chain.iter_mut() {
        match &mut instance.description {
            PedalDescription::Delay(params) => {
                let ms = (60_000.0 / bpm * note).clamp(1.0, 2000.0);
                updated |= params.delay_ms != ms;
                params.delay_ms = ms;
            }
            PedalDescription::TapeEcho(params) => {
                params.time_ms = (60_000.0 / bpm * note).clamp(35.0, 650.0);
                updated = true;
            }
            PedalDescription::HarmonicTremolo(params) => {
                params.rate_hz = (bpm / 60.0 / note).clamp(0.2, 12.0);
                updated = true;
            }
            PedalDescription::Tremolo(params) => {
                let hz = (bpm / 60.0 / note).clamp(0.5, 10.0);
                updated |= params.rate_hz != hz;
                params.rate_hz = hz;
            }
            _ => {}
        }
    }
    updated
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::pedals::{DelayParams, TremoloParams};

    #[test]
    fn syncs_delay_and_tremolo_to_note_values() {
        let mut chain = vec![
            PedalInstance::new(PedalDescription::Delay(DelayParams::default())),
            PedalInstance::new(PedalDescription::Tremolo(TremoloParams::default())),
        ];
        assert!(sync_pedals(&mut chain, 120.0, 0.75));
        match (&chain[0].description, &chain[1].description) {
            (PedalDescription::Delay(d), PedalDescription::Tremolo(t)) => {
                assert!((d.delay_ms - 375.0).abs() < 1e-3);
                assert!((t.rate_hz - 2.0 / 0.75).abs() < 1e-3);
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn saved_meter_is_bounded_before_drawing_beat_lights() {
        let ctx = egui::Context::default();
        let controls = Arc::new(AudioControls::default());
        let mut panel = MetronomePanel::new(Arc::default(), Arc::default(), controls);
        let mut prefs = UiPrefs { metronome_beats_per_bar: u32::MAX, ..Default::default() };
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| panel.ui(ui, &mut [], &mut prefs));
        });
        assert_eq!(prefs.metronome_beats_per_bar, 12);
    }

    #[test]
    fn syncs_tape_echo_and_harmonic_tremolo_within_their_physical_ranges() {
        let mut chain = [
            PedalInstance::new(PedalDescription::TapeEcho(Default::default())),
            PedalInstance::new(PedalDescription::HarmonicTremolo(Default::default())),
        ];
        for (bpm, note, ms, hz) in [(120.0, 0.75, 375.0, 8.0 / 3.0), (30.0, 1.0, 650.0, 0.5), (300.0, 1.0 / 3.0, 200.0 / 3.0, 12.0)] {
            assert!(sync_pedals(&mut chain, bpm, note));
            let PedalDescription::TapeEcho(echo) = &chain[0].description else { unreachable!() };
            let PedalDescription::HarmonicTremolo(trem) = &chain[1].description else { unreachable!() };
            assert!((echo.time_ms - ms).abs() < 1e-3 && (trem.rate_hz - hz).abs() < 1e-4);
        }
    }

    #[test]
    fn panel_renders_and_persists_tempo() {
        let ctx = egui::Context::default();
        let controls = Arc::new(AudioControls::default());
        let mut panel = MetronomePanel::new(Arc::new(AtomicBool::new(false)), Arc::new(AtomicU32::new(0)), controls.clone());
        let mut prefs = UiPrefs { metronome_bpm: 90.0, metronome_beats_per_bar: 3, ..Default::default() };
        panel.apply_prefs(&prefs);
        assert_eq!(controls.metronome_beats_per_bar(), 3);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                panel.ui(ui, &mut [], &mut prefs);
            });
        });
        assert_eq!(panel.metronome.bpm, 90.0);
        assert_eq!(f32::from_bits(panel.audio_bpm.load(Ordering::Relaxed)), 90.0);
        panel.toggle();
        assert!(panel.audio_running.load(Ordering::Relaxed));
    }
}
