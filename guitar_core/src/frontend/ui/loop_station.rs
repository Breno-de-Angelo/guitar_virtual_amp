//! The live looper card. Transport reads the audio engine's accepted state:
//! reaching a fixed bar count changes Record to Play without another UI edit.

use crossbeam::channel::{Receiver, TryRecvError, bounded};
use eframe::egui::{self, Color32, Context, RichText, Ui};
use std::path::PathBuf;

use crate::backend::recorder;
use crate::frontend::style::Palette;
use crate::shared::i18n::tr;
use crate::shared::pedals::{LOOPER_LAYERS, LooperCommand as Cmd, LooperParams, LooperSession};
use crate::trf;

// A render belongs to the app, not the visible pedal card: removing the
// pedal or changing pages must not hide a saved file or a disk error.
type ExportResult = Result<PathBuf, String>;
type ExportJob = Receiver<ExportResult>;
fn job_id() -> egui::Id {
    egui::Id::new("loop_wav_export")
}

// One export preference for all cards (unlike levels, it isn't part of a tone).
fn depth_id() -> egui::Id {
    egui::Id::new("loop_pcm24")
}
pub(crate) fn set_pcm24(ctx: &Context, value: bool) {
    ctx.data_mut(|d| d.insert_temp(depth_id(), value));
}
pub(crate) fn pcm24(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(depth_id()).unwrap_or(false))
}

pub(crate) fn poll_export(ctx: &Context) -> Option<ExportResult> {
    ctx.data_mut(|d| {
        let job = d.get_temp::<ExportJob>(job_id())?;
        let result = match job.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(tr(
                "Loop export did not finish.",
                "A exportação do loop não terminou.",
            )
            .into()),
        };
        d.remove::<ExportJob>(job_id());
        Some(result)
    })
}

fn export(ctx: &Context, session: LooperSession, bits: u16) {
    let (tx, rx) = bounded(1);
    ctx.data_mut(|d| d.insert_temp(job_id(), rx));
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new()
        .name("loop-wav".into())
        .spawn(move || {
            let result = recorder::recordings_dir()
                .ok_or_else(|| {
                    tr(
                        "No recordings folder is available.",
                        "A pasta de gravações não está disponível.",
                    )
                    .to_owned()
                })
                .and_then(|dir| recorder::export_loop(&session, bits, &dir));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
}

/// Source position rather than elapsed wall time: reverse moves left, half
/// speed advances by half a source frame. A free take has no invented meter.
fn playback_position(s: &crate::shared::pedals::LooperStatus) -> Option<(f32, String)> {
    if s.length_samples == 0
        || s.sample_rate == 0
        || s.layers == 0
        || !matches!(s.command, Cmd::Play | Cmd::Overdub)
    {
        return None;
    }
    let period = 2 * s.length_samples;
    let phase = s.phase.min(period - 1);
    let fraction = phase as f64 / period as f64;
    let text = if s.bars > 0 && s.beats_per_bar > 0 {
        let beats = s.beats_per_bar;
        let bars = s.bars;
        let index = (phase as u64 * u64::from(beats) * u64::from(bars) / period as u64) as u32;
        let bar = index / beats + 1;
        let beat = index % beats + 1;
        trf!(
            "Bar {bar}/{bars} · Beat {beat}/{beats}",
            "Compasso {bar}/{bars} · Tempo {beat}/{beats}"
        )
    } else {
        let t = phase as f64 / (2.0 * f64::from(s.sample_rate));
        let end = s.length_samples as f64 / f64::from(s.sample_rate);
        format!("{t:.2} / {end:.2} s")
    };
    Some((fraction as f32, text))
}

#[cfg(test)]
mod playhead_tests {
    use super::*;
    use crate::shared::pedals::LooperStatus;

    #[test]
    fn playhead_labels_follow_the_recorded_meter_or_free_phrase_seconds() {
        let mut s = LooperStatus {
            command: Cmd::Play,
            layers: 1,
            bars: 2,
            beats_per_bar: 3,
            length_samples: 3000,
            sample_rate: 1000,
            ..Default::default()
        };
        for (phase, label) in [
            (0, "Bar 1/2 · Beat 1/3"),
            (999, "Bar 1/2 · Beat 1/3"),
            (1000, "Bar 1/2 · Beat 2/3"),
            (3000, "Bar 2/2 · Beat 1/3"),
            (5999, "Bar 2/2 · Beat 3/3"),
        ] {
            s.phase = phase;
            let (fraction, text) = playback_position(&s).unwrap();
            assert_eq!(text, label);
            assert_eq!(fraction, phase as f32 / 6000.0);
        }
        s.bars = 0;
        s.phase = 1500;
        s.half_speed = true;
        s.command = Cmd::Overdub;
        assert_eq!(
            playback_position(&s).unwrap(),
            (0.25, "0.75 / 3.00 s".to_owned())
        );
        s.command = Cmd::Stop;
        assert!(playback_position(&s).is_none());
        s.command = Cmd::Play;
        s.length_samples = 0;
        assert!(playback_position(&s).is_none());
    }
}

pub(crate) fn ui(ui: &mut Ui, p: &mut LooperParams, color: Color32) -> bool {
    let palette = Palette::of(ui.ctx());
    let status = p
        .current_session()
        .map(LooperSession::status)
        .unwrap_or_default();
    let waiting_audio = status.issue.is_none()
        && status.sample_rate == 0
        && p.session.is_some()
        && p.command == Cmd::Record
        && !status.armed;
    let mut changed = false;
    let mut request = None;
    let (state, ink) = match status.command {
        _ if status.armed => (
            tr("Armed · next bar", "Pronto · próximo compasso"),
            palette.warn,
        ),
        Cmd::Record => (tr("Recording", "Gravando"), palette.danger),
        Cmd::Overdub => (tr("Overdubbing", "Sobrepondo"), palette.warn),
        Cmd::Play => (tr("Playing", "Tocando"), palette.ok),
        Cmd::Stop if status.layers > 0 => (tr("Stopped", "Parado"), palette.text_dim),
        _ => (tr("Empty", "Vazio"), palette.text_dim),
    };
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(ink, RichText::new(state).strong());
        // Duration in source time, independent of the playback rate.
        if status.length_samples > 0 && status.sample_rate > 0 {
            ui.label(format!(
                "{:.2} s",
                status.length_samples as f64 / f64::from(status.sample_rate)
            ));
        }
    });
    if let Some((fraction, text)) = playback_position(&status) {
        // Real text remains available to screen readers, independently of color.
        ui.small(text);
        ui.add(
            egui::ProgressBar::new(fraction)
                .fill(color)
                .desired_width(ui.available_width())
                .desired_height(5.0),
        )
        .on_hover_text(tr(
            "Position in the recorded phrase",
            "Posição na frase gravada",
        ));
    }
    if status.command == Cmd::Record && status.target_samples > 0 {
        let fraction = status.length_samples as f32 / status.target_samples as f32;
        ui.add(
            egui::ProgressBar::new(fraction)
                .fill(color)
                .desired_width(ui.available_width()),
        );
    }
    if status.armed {
        ui.small(tr(
            "Leave the metronome running, or press K to start it.",
            "Deixe o metrônomo ligado ou pressione K para iniciá-lo.",
        ));
    }
    if let Some(issue) = status.issue {
        ui.colored_label(palette.warn, issue.message());
    } else if waiting_audio {
        ui.small(tr("Waiting for audio…", "Aguardando o áudio…"));
    }

    let has_audio = status.layers + status.redo_layers > 0;
    let confirm_id = ui.id().with("replace_or_clear_loop");
    let mut confirm = ui.data(|d| d.get_temp::<Cmd>(confirm_id));
    ui.horizontal_wrapped(|ui| {
        let record = if has_audio {
            tr("New loop", "Novo loop")
        } else if p.next_bar && p.bars > 0 {
            tr("Arm loop", "Armar loop")
        } else {
            tr("Record", "Gravar")
        };
        if ui
            .add_enabled(
                !status.is_writing() && !waiting_audio,
                egui::Button::new(record),
            )
            .clicked()
        {
            if has_audio {
                confirm = Some(Cmd::Record);
            } else {
                request = Some(Cmd::Record);
            }
        }
        let finish = status.is_writing() && !status.armed;
        let play = if finish {
            tr("Finish", "Concluir")
        } else {
            tr("Play", "Tocar")
        };
        let can_play = if status.command == Cmd::Record {
            status.bars == 0
        } else {
            status.layers > 0
        };
        if ui
            .add_enabled(
                can_play && !status.armed && status.command != Cmd::Play,
                egui::Button::new(play),
            )
            .on_disabled_hover_text(tr(
                "A fixed take starts playing at the end of its last bar.",
                "Uma tomada fixa começa a tocar no fim do último compasso.",
            ))
            .clicked()
        {
            request = Some(Cmd::Play);
        }
        if ui
            .add_enabled(
                status.can_overdub(),
                egui::Button::new(tr("Overdub", "Sobrepor")),
            )
            .on_hover_text(tr(
                "Add a layer; Finish closes the punch.",
                "Adicione uma camada; Concluir encerra a sobreposição.",
            ))
            .on_disabled_hover_text(tr(
                "Needs a loop, a free layer, normal speed and forward playback.",
                "Requer um loop, uma camada livre e reprodução normal para a frente.",
            ))
            .clicked()
        {
            request = Some(Cmd::Overdub);
        }
        if ui
            .add_enabled(
                status.is_writing() || status.command == Cmd::Play || waiting_audio,
                egui::Button::new(if status.armed || waiting_audio {
                    tr("Cancel arm", "Cancelar espera")
                } else {
                    tr("Stop", "Parar")
                }),
            )
            .on_hover_text(tr(
                "Stop playback. An unfinished fixed-bar take is cancelled.",
                "Pare a reprodução. Uma tomada de compassos fixos incompleta será cancelada.",
            ))
            .clicked()
        {
            request = Some(Cmd::Stop);
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                status.can_undo(),
                egui::Button::new(tr("Undo layer", "Desfazer camada")),
            )
            .clicked()
        {
            p.undo();
            changed = true;
        }
        if ui
            .add_enabled(
                status.can_redo(),
                egui::Button::new(tr("Redo layer", "Refazer camada")),
            )
            .clicked()
        {
            p.redo();
            changed = true;
        }
        if ui
            .add_enabled(
                has_audio && !status.is_writing(),
                egui::Button::new(tr("Clear", "Apagar")),
            )
            .clicked()
        {
            confirm = Some(Cmd::Clear);
        }
    });
    if let Some(action) = confirm {
        ui.colored_label(
            palette.warn,
            tr(
                "Discard all layers of this loop?",
                "Descartar todas as camadas deste loop?",
            ),
        );
        ui.horizontal_wrapped(|ui| {
            let yes = if action == Cmd::Record {
                tr("Confirm new loop", "Confirmar novo loop")
            } else {
                tr("Clear loop", "Apagar loop")
            };
            if ui.button(yes).clicked() {
                request = Some(action);
                confirm = None;
            }
            if ui.button(tr("Cancel", "Cancelar")).clicked() {
                confirm = None;
            }
        });
    }
    ui.data_mut(|d| {
        if let Some(action) = confirm {
            d.insert_temp(confirm_id, action)
        } else {
            d.remove::<Cmd>(confirm_id)
        }
    });
    let error_id = ui.id().with("loop_prepare_error");
    if let Some(action) = request {
        match p.press_transport(action) {
            Ok(()) => {
                changed = true;
                ui.data_mut(|d| d.remove::<String>(error_id));
            }
            Err(e) => ui.data_mut(|d| d.insert_temp(error_id, e.to_owned())),
        }
    }
    if let Some(error) = ui.data(|d| d.get_temp::<String>(error_id)) {
        ui.colored_label(palette.danger, error);
    }

    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.label(tr("First take", "Primeira tomada"));
        let bars_label = |n| match n {
            1 => tr("1 bar", "1 compasso"),
            2 => tr("2 bars", "2 compassos"),
            4 => tr("4 bars", "4 compassos"),
            _ => tr("Free", "Livre"),
        };
        ui.add_enabled_ui(!status.is_writing(), |ui| {
            egui::ComboBox::from_id_salt("loop_bars")
                .selected_text(bars_label(p.bars))
                .width(84.0)
                .show_ui(ui, |ui| {
                    for bars in [0, 1, 2, 4] {
                        changed |= ui
                            .selectable_value(&mut p.bars, bars, bars_label(bars))
                            .changed();
                    }
                });
        });
    });
    if p.bars == 0 {
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Time limit", "Limite de tempo"));
            changed |= ui
                .add_enabled(
                    !status.is_writing(),
                    egui::DragValue::new(&mut p.max_loop_seconds)
                        .range(1.0..=60.0)
                        .speed(0.25)
                        .suffix(" s"),
                )
                .changed();
        });
    } else {
        changed |= ui
            .add_enabled(
                !status.is_writing(),
                egui::Checkbox::new(
                    &mut p.next_bar,
                    tr("Start on next bar", "Iniciar no próximo compasso"),
                ),
            )
            .on_hover_text(tr(
                "Arm now; recording starts on beat one of the metronome.",
                "Arme agora; a gravação começa no primeiro tempo do metrônomo.",
            ))
            .changed();
    }
    ui.horizontal_wrapped(|ui| {
        changed |= ui
            .checkbox(&mut p.half_speed, tr("Half-speed", "Meia velocidade"))
            .changed();
        changed |= ui
            .checkbox(&mut p.reverse, tr("Reverse", "Reverso"))
            .changed();
    });
    ui.separator();
    let n = status.layers;
    ui.label(
        RichText::new(trf!(
            "Layers {n}/{LOOPER_LAYERS}",
            "Camadas {n}/{LOOPER_LAYERS}"
        ))
        .strong(),
    );
    if n == 0 {
        ui.small(tr(
            "Record a phrase, then add up to three overdubs.",
            "Grave uma frase e sobreponha até três camadas.",
        ));
    }
    for i in 0..n {
        let name = if i == 0 {
            tr("Base", "Base").to_owned()
        } else {
            trf!("Dub {i}", "Camada {i}")
        };
        ui.horizontal(|ui| {
            let mut audible = !p.muted[i];
            let label = ui.checkbox(&mut audible, &name).on_hover_text(tr(
                "Include this layer in playback and export",
                "Incluir esta camada na reprodução e exportação",
            ));
            if label.changed() {
                p.muted[i] = !audible;
                changed = true;
            }
            // The level is displayed as a percent; zero mutes without losing a take.
            let mut percent = p.levels[i] * 100.0;
            ui.spacing_mut().slider_width = (ui.available_width().min(160.0) - 54.0).max(48.0);
            let r = ui
                .add(
                    egui::Slider::new(&mut percent, 0.0..=200.0)
                        .suffix("%")
                        .fixed_decimals(0),
                )
                .labelled_by(label.id);
            if r.changed() {
                p.levels[i] = percent / 100.0;
                changed = true;
            }
            r.on_hover_text(trf!(
                "{name} level (0% mutes)",
                "Volume: {name} (0% silencia)"
            ));
        });
    }
    let busy = ui
        .ctx()
        .data(|d| d.get_temp::<ExportJob>(job_id()).is_some());
    ui.horizontal_wrapped(|ui| {
        let mut bits = if pcm24(ui.ctx()) { 24 } else { 16 };
        let depth_label = |bits: u16| trf!("{bits}-bit", "{bits} bits");
        egui::ComboBox::from_id_salt("loop_depth")
            .selected_text(depth_label(bits))
            .width(62.0)
            .show_ui(ui, |ui| {
                for depth in [16, 24] {
                    if ui
                        .selectable_value(&mut bits, depth, depth_label(depth))
                        .changed()
                    {
                        set_pcm24(ui.ctx(), depth == 24);
                    }
                }
            });
        let label = if busy {
            tr("Exporting…", "Exportando…")
        } else {
            tr("Export WAV", "Exportar WAV")
        };
        if ui
            .add_enabled(status.can_export() && !busy, egui::Button::new(label))
            .on_hover_text(tr(
                "Save one pass, without live input, to Settings > Recordings.",
                "Salve uma volta, sem a entrada ao vivo, em Ajustes > Gravações.",
            ))
            .clicked()
            && let Some(s) = p.current_session().cloned()
        {
            export(ui.ctx(), s, bits);
        }
    });
    changed
}
