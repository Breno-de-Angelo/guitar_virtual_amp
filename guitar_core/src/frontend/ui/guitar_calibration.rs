//! "My guitar" row of the Transcribe form: measures the player's guitar
//! once (`crate::tone::calibrate`) so tone estimates are fitted for it.
//!
//! The player either records about a minute of playing in the app (the
//! analysis stream, taken before the pedals: `AudioControls::analysis_dry`
//! is turned on for it) or picks a DI recording. A worker thread
//! transcribes the notes and measures the colour and playing level; the
//! result goes to `AppSettings::tone_guitar`, and the input gain
//! (`UiPrefs::input_gain_db`) is set so the guitar reaches the pedals at
//! the -20 dBFS the presets and tone estimates are made for
//! ([`calibrated_input_gain_db`]). In the benchmark this lowered the tone error
//! by 0.25-0.56 dB on clean targets (`docs/papers/tone-estimation/`,
//! Section 14).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam::channel::{Receiver, unbounded};
use eframe::egui::{self, RichText, Ui};

use crate::shared::i18n::tr;
use crate::shared::settings::{AppSettings, save_settings};
use crate::tone::{GuitarCalibration, MIN_CALIBRATION_SECS};
use crate::trf;

/// Recommended length of the recording.
const TARGET_SECS: f64 = 60.0;
/// The recording stops by itself after this.
const MAX_SECS: f64 = 120.0;
/// Widest the help text gets before wrapping.
const MAX_TEXT_WIDTH: f32 = 640.0;
/// No samples for this long while recording: audio isn't running.
const NO_SIGNAL_SECS: f64 = 2.0;

enum Msg {
    Progress(f32),
    Done(Result<GuitarCalibration, String>),
}

/// Transcribe also accepts DI files; the setup wizard only uses live input.
#[derive(Clone, Copy)]
enum Source {
    LiveOrFile,
    Live { available: bool },
}

struct Job {
    rx: Receiver<Msg>,
    cancel: Arc<AtomicBool>,
    progress: f32,
    /// Input gain (dB) the measured audio already went through: the
    /// setting at the time for an in-app recording, 0 for a file.
    gain_db: f32,
}

/// Highest input gain the Settings page offers, dB.
const MAX_INPUT_GAIN_DB: f32 = 24.0;

/// Input gain (dB) for a guitar measured at RMS `level` after `applied_db`
/// of input gain: what brings it to `tone::REFERENCE_LEVEL`, within
/// +-[`MAX_INPUT_GAIN_DB`]. Also returns how many dB short it still is
/// when the gain tops out (a very quiet interface).
fn calibrated_input_gain_db(applied_db: f32, level: f32) -> (f32, f32) {
    let wanted = applied_db + crate::tone::gain_to_reference_db(level);
    let set = wanted.clamp(-MAX_INPUT_GAIN_DB, MAX_INPUT_GAIN_DB);
    (set, (wanted - set).max(0.0))
}

struct Take {
    samples: Vec<f32>,
    rate: u32,
    started: Instant,
    /// RMS of the latest samples, for the level readout.
    level: f32,
}

impl Take {
    fn seconds(&self) -> f64 {
        self.samples.len() as f64 / self.rate.max(1) as f64
    }
}

#[derive(Default)]
pub struct GuitarCalibrationPanel {
    expanded: bool,
    take: Option<Take>,
    job: Option<Job>,
    error: Option<String>,
    /// What the last calibration did to the input gain.
    notice: Option<String>,
}

impl GuitarCalibrationPanel {
    pub fn is_busy(&self) -> bool {
        self.take.is_some() || self.job.is_some()
    }

    /// The form was dismissed: don't keep collecting or apply a late calibration.
    pub fn cancel(&mut self) {
        self.take = None;
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.expanded = false;
    }

    /// Guitar samples (the analysis stream, at `rate`) since the last frame.
    /// Kept only while recording.
    pub fn feed_input(&mut self, samples: &[f32], rate: u32) {
        let Some(take) = &mut self.take else { return };
        take.rate = rate;
        // The form may be collapsed or on another page. Its UI stop check
        // isn't running there, but the capture must still stop growing.
        let remaining = (rate as usize).saturating_mul(MAX_SECS as usize).saturating_sub(take.samples.len());
        let samples = &samples[..samples.len().min(remaining)];
        take.samples.extend_from_slice(samples);
        if !samples.is_empty() {
            take.level = (samples.iter().map(|v| v * v).sum::<f32>() / samples.len() as f32).sqrt();
        }
    }

    fn start_recording(&mut self, settings: &mut AppSettings) {
        // The recording must be the guitar before the pedals.
        if !settings.ui.analysis_dry {
            settings.ui.analysis_dry = true;
            save_settings(settings);
        }
        self.error = None;
        self.take = Some(Take {
            samples: Vec::new(),
            rate: crate::shared::config::GLOBAL_CONFIG.sample_rate as u32,
            started: Instant::now(),
            level: 0.0,
        });
    }

    fn measure(
        &mut self, gain_db: f32, settings: &AppSettings,
        load: impl FnOnce() -> Result<(Vec<f32>, u32), String> + Send + 'static,
    ) {
        let model = settings.transcription_guitar_model;
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = unbounded();
        let flag = cancel.clone();
        std::thread::spawn(move || {
            let progress_tx = tx.clone();
            let mut report = |p: f32| {
                let _ = progress_tx.send(Msg::Progress(p));
            };
            // Decoding a long input file is blocking too; keep it on this worker.
            let result = load().and_then(|(samples, rate)| {
                if flag.load(Ordering::Relaxed) { return Err("cancelado".into()) }
                crate::transcribe::calibrate_guitar(&samples, rate, model, &mut report, &flag)
            });
            let _ = tx.send(Msg::Done(result));
        });
        self.error = None;
        self.notice = None;
        self.job = Some(Job { rx, cancel, progress: 0.0, gain_db });
    }

    #[cfg(not(target_os = "android"))]
    fn measure_file(&mut self, path: &std::path::Path, settings: &AppSettings) {
        // A file is the interface's signal, before the app's gain.
        let path = path.to_owned();
        self.measure(0.0, settings, move || {
            crate::backend::audio_file::decode_file(&path).map(|audio| (audio.samples, audio.sample_rate))
        });
    }

    /// Picks up the worker's result.
    fn poll(&mut self, settings: &mut AppSettings) {
        let Some(job) = &mut self.job else { return };
        let applied_db = job.gain_db;
        let result = loop {
            match job.rx.try_recv() {
                Ok(Msg::Progress(p)) => job.progress = p,
                Ok(Msg::Done(result)) => break result,
                Err(crossbeam::channel::TryRecvError::Empty) => return,
                Err(crossbeam::channel::TryRecvError::Disconnected) => break Err(tr(
                    "Guitar measurement stopped unexpectedly. Try again.",
                    "A medição da guitarra parou inesperadamente. Tente de novo.",
                ).into()),
            }
        };
        match result {
            Ok(calibration) => {
                if let Some(level) = calibration.level.filter(|l| *l > 0.0) {
                    let (db, short) = calibrated_input_gain_db(applied_db, level);
                    settings.ui.input_gain_db = db;
                    self.notice = Some(if short >= 1.0 {
                        trf!(
                            "Input gain set to {db:+.0} dB, the most it goes: your guitar still reaches the pedals {short:.0} dB under the level presets expect. Turn up the interface's own gain if it has one, then calibrate again.",
                            "Ganho de entrada em {db:+.0} dB, o máximo: sua guitarra ainda chega aos pedais {short:.0} dB abaixo do nível que os presets esperam. Aumente o ganho da própria interface, se tiver, e calibre de novo.",
                        )
                    } else {
                        trf!(
                            "Input gain set to {db:+.0} dB, so your guitar reaches the pedals at the level presets and estimated tones are made for (-20 dBFS).",
                            "Ganho de entrada em {db:+.0} dB, para sua guitarra chegar aos pedais no nível para o qual os presets e os timbres estimados são feitos (-20 dBFS).",
                        )
                    });
                }
                settings.tone_guitar = Some(calibration);
                save_settings(settings);
                self.job = None;
                self.expanded = false;
            }
            Err(e) => {
                self.job = None;
                if e != "cancelado" {
                    self.error = Some(e);
                }
            }
        }
    }

    /// Discard the take and detach its worker without waiting on the UI thread
    /// (setup wizard). Dropping the receiver also prevents a queued result changing settings later.
    pub(super) fn discard(&mut self) {
        self.cancel();
        *self = Self::default();
    }

    pub fn ui(&mut self, ui: &mut Ui, settings: &mut AppSettings) {
        self.show(ui, settings, Source::LiveOrFile);
    }

    pub(super) fn record_only_ui(&mut self, ui: &mut Ui, settings: &mut AppSettings, available: bool) {
        if !available && self.take.take().is_some() {
            self.error = Some(tr(
                "Recording stopped: live input is unavailable.",
                "Gravação interrompida: a entrada de áudio está indisponível.",
            ).into());
        }
        self.show(ui, settings, Source::Live { available });
    }

    fn show(&mut self, ui: &mut Ui, settings: &mut AppSettings, source: Source) {
        self.poll(settings);
        if self.is_busy() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("🎸 My guitar:", "🎸 Minha guitarra:"));
            match &settings.tone_guitar {
                Some(c) => {
                    ui.label(RichText::new(trf!(
                        "calibrated ({:.0} s, {} notes)",
                        "calibrada ({:.0} s, {} notas)",
                        c.seconds,
                        c.notes
                    )))
                    .on_hover_text(tr(
                        "Estimated tones are fitted for the guitar you recorded.",
                        "Os timbres estimados são ajustados para a guitarra que você gravou.",
                    ));
                }
                None => {
                    ui.label(RichText::new(tr("not calibrated", "não calibrada")).weak()).on_hover_text(tr(
                        "Estimated tones are fitted for an average guitar. Calibrating takes a minute of playing \
                         and fits them for yours.",
                        "Os timbres estimados são ajustados para uma guitarra média. Calibrar leva um minuto \
                         tocando e ajusta para a sua.",
                    ));
                }
            }
            if !self.expanded && !self.is_busy() {
                let label = if settings.tone_guitar.is_some() {
                    tr("Recalibrate...", "Calibrar de novo...")
                } else {
                    tr("Calibrate...", "Calibrar...")
                };
                let response = if matches!(source, Source::Live { .. }) { ui.button(label) } else { ui.small_button(label) };
                if response.clicked() {
                    self.expanded = true;
                    self.error = None;
                }
                if matches!(source, Source::LiveOrFile) && settings.tone_guitar.is_some()
                    && ui
                        .small_button(tr("Forget", "Esquecer"))
                        .on_hover_text(tr("Fit tones for an average guitar again.", "Voltar a ajustar os timbres para uma guitarra média."))
                        .clicked()
                {
                    settings.tone_guitar = None;
                    save_settings(settings);
                }
            }
        });
        if self.expanded || self.is_busy() {
            ui.indent("guitar_calibration", |ui| {
                // Long help text wraps instead of widening the form.
                ui.set_max_width(ui.available_width().min(MAX_TEXT_WIDTH));
                self.expanded_ui(ui, settings, source)
            });
        }
        if let Some(e) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        if let Some(notice) = &self.notice {
            ui.add(egui::Label::new(RichText::new(notice).small()).wrap());
        }
    }

    fn expanded_ui(&mut self, ui: &mut Ui, settings: &mut AppSettings, source: Source) {
        if let Some(job) = &self.job {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr("Measuring your guitar...", "Medindo sua guitarra..."));
                ui.add(egui::ProgressBar::new(job.progress).desired_width(160.0).show_percentage());
                if ui.small_button(tr("Cancel", "Cancelar")).clicked() {
                    job.cancel.store(true, Ordering::Relaxed);
                }
            });
            return;
        }
        if let Some(take) = &self.take {
            let secs = take.seconds();
            let waited = take.started.elapsed().as_secs_f64();
            let mut stop = false;
            let mut cancel = false;
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("⏺ {}:{:02}", secs as u64 / 60, secs as u64 % 60)).color(ui.visuals().error_fg_color),
                );
                let db = 20.0 * take.level.max(1e-6).log10();
                ui.label(RichText::new(format!("{db:.0} dBFS")).small().weak());
                let enough = secs >= MIN_CALIBRATION_SECS;
                if ui
                    .add_enabled(enough, egui::Button::new(tr("⏹ Stop and measure", "⏹ Parar e medir")))
                    .on_disabled_hover_text(trf!(
                        "Play for at least {MIN_CALIBRATION_SECS:.0} s (a minute is better).",
                        "Toque pelo menos {MIN_CALIBRATION_SECS:.0} s (um minuto é melhor)."
                    ))
                    .clicked()
                {
                    stop = true;
                }
                if ui.small_button(tr("Cancel", "Cancelar")).clicked() {
                    cancel = true;
                }
            });
            if secs == 0.0 && waited > NO_SIGNAL_SECS {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    tr(
                        "No signal: is the audio running and the guitar's input selected?",
                        "Sem sinal: o áudio está ligado e a entrada da guitarra escolhida?",
                    ),
                );
            } else if secs < TARGET_SECS {
                ui.label(
                    RichText::new(trf!(
                        "Keep playing: about {:.0} s to go.",
                        "Continue tocando: faltam uns {:.0} s.",
                        TARGET_SECS - secs
                    ))
                    .small()
                    .weak(),
                );
            } else {
                ui.label(RichText::new(tr("That's enough: stop when you like.", "Já basta: pare quando quiser.")).small().weak());
            }
            if secs >= MAX_SECS {
                stop = true;
            }
            if cancel {
                self.take = None;
            } else if stop && let Some(take) = self.take.take() {
                let gain_db = settings.ui.input_gain_db;
                self.measure(gain_db, settings, move || Ok((take.samples, take.rate)));
            }
            return;
        }
        ui.add(egui::Label::new(
            RichText::new(tr(
                "Play about a minute on the guitar you will use: single notes and chords, low and high on the \
                 neck, with your usual pickup. The app records the guitar before the pedals, so the preset on \
                 the pedalboard doesn't matter.",
                "Toque cerca de um minuto na guitarra que você vai usar: notas soltas e acordes, graves e \
                 agudos no braço, com o captador de sempre. O app grava a guitarra antes dos pedais, então o \
                 preset na pedaleira não importa.",
            ))
            .small(),
        ).wrap());
        ui.horizontal_wrapped(|ui| {
            let can_record = !matches!(source, Source::Live { available: false });
            if ui.add_enabled(can_record, egui::Button::new(tr("⏺ Record", "⏺ Gravar"))).clicked() {
                self.start_recording(settings);
            }
            #[cfg(not(target_os = "android"))]
            if matches!(source, Source::LiveOrFile) && ui
                .button(tr("📂 Use a DI recording...", "📂 Usar uma gravação DI..."))
                .on_hover_text(tr(
                    "A recording of the guitar straight from the interface, without effects or amp (15 s or more).",
                    "Uma gravação da guitarra direto da interface, sem efeitos nem amplificador (15 s ou mais).",
                ))
                .clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter(tr("Audio", "Áudio"), crate::backend::audio_file::AUDIO_EXTENSIONS)
                    .pick_file()
            {
                self.measure_file(&path, settings);
            }
            if ui.small_button(tr("Close", "Fechar")).clicked() {
                self.expanded = false;
                self.error = None;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_brings_the_guitar_to_the_reference_level() {
        let db = |x: f32| 10f32.powf(x / 20.0);
        // A quiet interface (-44 dBFS) needs +24 dB.
        let (set, short) = calibrated_input_gain_db(0.0, db(-44.0));
        assert!((set - 24.0).abs() < 0.01 && short < 0.01, "{set} {short}");
        // Recorded in the app with +6 dB already applied: 6 + 14.
        let (set, _) = calibrated_input_gain_db(6.0, db(-34.0));
        assert!((set - 20.0).abs() < 0.01, "{set}");
        // Quieter than +24 dB can fix: tops out and says by how much.
        let (set, short) = calibrated_input_gain_db(0.0, db(-50.0));
        assert_eq!(set, 24.0);
        assert!((short - 6.0).abs() < 0.01);
        // A hot signal gets turned down.
        let (set, _) = calibrated_input_gain_db(0.0, db(-12.0));
        assert!((set + 8.0).abs() < 0.01);
    }

    #[test]
    fn hidden_form_cannot_capture_beyond_two_minutes() {
        let mut panel = GuitarCalibrationPanel::default();
        panel.start_recording(&mut AppSettings::default());
        // No UI frames to stop the take: all feed calls still respect the cap.
        for _ in 0..10 { panel.feed_input(&[0.5; 351], 10); }
        let take = panel.take.as_ref().unwrap();
        assert_eq!(take.samples.len(), 1200);
        assert_eq!(take.seconds(), MAX_SECS);
        panel.cancel();
        panel.feed_input(&[0.5; 100], 10);
        assert!(!panel.is_busy(), "closing the form must stop collecting immediately");
    }

    #[test]
    fn decoding_is_on_the_worker_and_a_failure_preserves_settings() {
        let mut panel = GuitarCalibrationPanel::default();
        let mut settings = AppSettings::default();
        let (release, gate) = crossbeam::channel::bounded(1);
        panel.measure(0.0, &settings, move || {
            gate.recv_timeout(Duration::from_secs(2)).map_err(|e| e.to_string())?;
            Err("unreadable DI recording".into())
        });
        assert!(panel.job.is_some());
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while panel.is_busy() && Instant::now() < deadline {
            panel.poll(&mut settings);
            std::thread::yield_now();
        }
        assert_eq!(panel.error.as_deref(), Some("unreadable DI recording"));
        assert!(!panel.is_busy());
        assert_eq!(settings, AppSettings::default());
    }

    #[test]
    fn samples_are_kept_only_while_recording() {
        let mut panel = GuitarCalibrationPanel::default();
        panel.feed_input(&[0.5; 100], 48_000);
        assert!(!panel.is_busy());
        let mut settings = AppSettings::default();
        settings.ui.analysis_dry = false;
        panel.start_recording(&mut settings);
        assert!(settings.ui.analysis_dry, "records the guitar before the pedals");
        panel.feed_input(&[0.5; 480], 48_000);
        panel.feed_input(&[0.5; 480], 48_000);
        let take = panel.take.as_ref().unwrap();
        assert_eq!(take.samples.len(), 960);
        assert!((take.seconds() - 0.02).abs() < 1e-9);
        assert!((take.level - 0.5).abs() < 1e-6);
        panel.cancel();
        panel.feed_input(&[0.5; 480], 48_000);
        assert!(!panel.is_busy(), "leaving a recording must release the take");
    }

    #[test]
    fn leaving_calibration_cancels_worker_and_drops_queued_results() {
        let (tx, rx) = unbounded();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut panel = GuitarCalibrationPanel {
            job: Some(Job { rx, cancel: cancel.clone(), progress: 0.0, gain_db: 0.0 }),
            expanded: true,
            ..Default::default()
        };
        tx.send(Msg::Done(Ok(GuitarCalibration { level: Some(0.01), ..Default::default() }))).unwrap();
        panel.cancel();
        assert!(cancel.load(Ordering::Relaxed));
        assert!(tx.send(Msg::Progress(1.0)).is_err(), "receiver is detached");
        let mut settings = AppSettings::default();
        panel.poll(&mut settings);
        assert_eq!(settings, AppSettings::default(), "a late result cannot change calibration or gain");
        assert!(!panel.is_busy() && !panel.expanded && panel.error.is_none());
    }
}
