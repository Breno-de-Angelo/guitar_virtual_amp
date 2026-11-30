use super::*;
use crate::frontend::ui::widgets::level_meter;
use crate::shared::i18n::LanguagePref;

#[derive(Debug, PartialEq, Eq)]
enum Signal {
    Missing,
    Silent,
    Weak,
    Playing,
    Clipping,
}

impl Signal {
    fn read(status: AudioStatus, meter: &MeterState) -> Self {
        if !status.is_running() {
            return Self::Missing;
        }
        if meter.clip_secs > 0.0 {
            Self::Clipping
        } else if meter.hold < 0.001 {
            Self::Silent // below the meter's −60 dBFS floor
        } else if meter.hold < 0.016 {
            Self::Weak // below about −36 dBFS
        } else {
            Self::Playing
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Missing => tr(
                "No meter yet. Reconnect the interface and check microphone permission in system settings. You can continue offline.",
                "Ainda sem medição. Reconecte a interface e confira a permissão do microfone nos ajustes do sistema. Pode continuar sem áudio.",
            ),
            Self::Silent => tr(
                "No signal yet. Strum a chord. Check the instrument cable, guitar volume and interface input (Hi-Z).",
                "Ainda sem sinal. Toque um acorde. Confira o cabo, o volume da guitarra e a entrada de instrumento (Hi-Z) da interface.",
            ),
            Self::Weak => tr(
                "Very quiet. Check the guitar volume, then raise the interface gain a little.",
                "Sinal muito baixo. Confira o volume da guitarra e aumente um pouco o ganho da interface.",
            ),
            Self::Playing => tr(
                "Signal detected. Strum your loudest chord and leave room below clipping.",
                "Sinal detectado. Toque seu acorde mais forte e deixe uma margem antes da saturação.",
            ),
            Self::Clipping => tr(
                "Clipping. Lower the interface gain first, then the app input gain if needed.",
                "Entrada saturando. Baixe primeiro o ganho da interface e depois, se necessário, o ganho de entrada do app.",
            ),
        }
    }
}

impl Onboarding {
    pub(super) fn devices_ui(&mut self, ui: &mut Ui, io: &mut SetupFrame<'_>, protected: bool, out: &mut SetupOutput) {
        let palette = setup_palette(ui.ctx());
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Language", "Idioma"));
            for (choice, label) in [
                (LanguagePref::System, tr("System", "Sistema")),
                (LanguagePref::English, "English"),
                (LanguagePref::Portuguese, "Português"),
            ] {
                if ui
                    .selectable_value(&mut io.settings.ui.language, choice, label)
                    .changed()
                    && self.view == View::Live
                {
                    save_settings(io.settings);
                }
            }
        });
        ui.separator();
        ui.label(tr(
            "Plug your guitar into the instrument input. Start with your headphones or speakers turned down.",
            "Ligue a guitarra na entrada de instrumento. Comece com o volume dos fones ou das caixas baixo.",
        ));
        let status = self.status(io);
        let busy = status == AudioStatus::Starting || self.buffer.in_flight();
        if busy {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(tr("Connecting audio…", "Conectando o áudio…"));
            });
        } else if self.view != View::Example {
            // Translate the status at paint time, even if language changed after
            // startup. Keep the actual device diagnostic available on touch, too.
            if let Some(summary) = status.message() {
                ui.colored_label(palette.warn, summary);
                if let Some(detail) = &io.devices.error {
                    ui.collapsing(tr("Device details", "Detalhes do dispositivo"), |ui| {
                        ui.label(detail);
                    });
                }
            } else if let Some(issue) = &io.devices.error {
                ui.colored_label(palette.warn, issue);
            }
        }
        let mut choose = |ui: &mut Ui, input: bool| {
            let label = if input {
                tr("Input", "Entrada")
            } else {
                tr("Output", "Saída")
            };
            let selected = self.device_name(io, input).to_owned();
            let names = if input {
                &io.devices.available_inputs
            } else {
                &io.devices.available_outputs
            };
            let heading = ui.label(RichText::new(label).strong());
            let mut picked = None;
            ui.add_enabled_ui(!busy && (!protected || (input && !io.recording)), |ui| {
                let response = egui::ComboBox::from_id_salt(("setup_device", input))
                    .width(ui.available_width().min(320.0))
                    .selected_text(&selected)
                    .truncate()
                    .show_ui(ui, |ui| {
                        if self.view == View::Live {
                            if names.is_empty() {
                                ui.label(tr("No devices listed", "Nenhum dispositivo na lista"));
                            }
                            for name in names {
                                if ui.selectable_label(name == &selected, name).clicked() {
                                    picked = Some(name.clone());
                                }
                            }
                        } else {
                            ui.label(selected.as_str());
                        }
                    })
                    .response;
                // An id-only egui combo reports an empty name and omits the value.
                // Keep the stacked, truncated visual layout but expose the full choice.
                response.widget_info(|| {
                    let mut info = egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, response.enabled(), label);
                    info.current_text_value = Some(selected.clone());
                    info
                });
                response.labelled_by(heading.id).on_hover_text(&selected);
            });
            if let Some(name) = picked {
                if input {
                    io.devices.switch_input(name, io.settings);
                } else {
                    io.devices.switch_output(name, io.chain, io.settings);
                }
            }
        };
        if ui.available_width() >= 540.0 {
            ui.columns(2, |cols| {
                choose(&mut cols[0], true);
                choose(&mut cols[1], false);
            });
        } else {
            choose(ui, true);
            choose(ui, false);
        }
        if self.view == View::Live && !busy && protected && !io.recording && status == AudioStatus::NoInput {
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr("Retry input only", "Tentar só a entrada")).clicked() {
                    io.devices.retry_input_only();
                }
                if ui.button(tr("Refresh inputs", "Atualizar entradas")).clicked() {
                    io.devices.refresh(true);
                }
            });
        }
        if self.view != View::Example && !protected && !busy {
            if !status.is_running() || io.devices.error.is_some() {
                if ui.button(tr("Retry audio", "Tentar áudio de novo")).clicked() && self.view == View::Live {
                    io.devices.retry(io.chain);
                }
            } else if ui.button(tr("Refresh lists", "Atualizar listas")).clicked() {
                io.devices.refresh(true);
                io.devices.refresh(false);
            }
        }
        let jack_hint = matches!(status, AudioStatus::Running | AudioStatus::NoOutput)
            && self.view != View::WithoutAudio && self.channels.ui(ui, io, self.view == View::Example, busy);
        ui.add_space(space::S);
        let mut meter = io.meter;
        if self.view == View::Example {
            meter = MeterState::default();
            if self.channels.example_has_signal() { meter.update(0.25, 0.0); }
        }
        let signal = Signal::read(status, &meter);
        ui.horizontal_wrapped(|ui| {
            let width = (ui.available_width() - 120.0).clamp(65.0, 320.0);
            level_meter(ui, &meter, egui::vec2(width, 16.0), "IN");
            if status.is_running() && meter.hold >= 0.001 {
                let db = crate::backend::controls::gain_to_db(meter.hold);
                ui.small(trf!("Peak {db:.1} dBFS", "Pico {db:.1} dBFS"));
            } else {
                ui.small(tr("No input level", "Sem nível de entrada"));
            }
        });
        let color = match signal {
            Signal::Clipping => palette.danger,
            Signal::Weak => palette.warn,
            _ => palette.text,
        };
        if !jack_hint { ui.colored_label(color, signal.hint()); }
        if ui
            .add(
                egui::Slider::new(&mut io.settings.ui.input_gain_db, -24.0..=24.0)
                    .suffix(" dB")
                    .text(tr("Input gain", "Ganho de entrada")),
            )
            .changed()
        {
            out.levels_changed = true;
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            let ready = matches!(status, AudioStatus::Running | AudioStatus::NoInput) && !io.muted && !busy;
            if ui
                .add_enabled(
                    ready,
                    egui::Button::new(tr("Play quiet test tone", "Tocar sinal de teste suave")),
                )
                .clicked()
                && self.view == View::Live
                && io.devices.request_test_tone()
            {
                self.tone_sent = Some(Instant::now());
            }
            output_switch(ui, io.muted, out);
        });
        ui.collapsing(tr("Master volume", "Volume geral"), |ui| {
            if ui
                .add(
                    egui::Slider::new(&mut io.settings.ui.output_volume_db, -60.0..=12.0)
                        .suffix(" dB")
                        .text(tr("Output", "Saída")),
                )
                .changed()
            {
                out.levels_changed = true;
            }
            ui.small(tr(
                "The speaker check is capped even when the master is boosted.",
                "O sinal de teste continua limitado mesmo com reforço no volume geral.",
            ));
        });
        if self.tone_sent.is_some_and(|t| t.elapsed().as_secs_f32() < 1.8) {
            ui.label(tr(
                "Test tone sent. Nothing heard? Check the output and headphone volume.",
                "Sinal enviado. Não ouviu? Confira a saída e o volume dos fones.",
            ));
        } else {
            ui.small(tr(
                "Half a second, fades in and out. The tone never overrides mute.",
                "Dura meio segundo e entra e sai suavemente. O sinal respeita o mudo.",
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_coaching_separates_disconnection_silence_level_and_clip_hold() {
        let mut m = MeterState::default();
        let read = |m: &MeterState| Signal::read(AudioStatus::Running, m);
        assert_eq!(read(&m), Signal::Silent);
        m.update(0.01, 0.05);
        assert_eq!(read(&m), Signal::Weak);
        m.update(0.25, 0.05);
        assert_eq!(read(&m), Signal::Playing);
        m.update(1.0, 0.05);
        m.update(0.1, 0.05);
        assert_eq!(read(&m), Signal::Clipping);
        assert_eq!(Signal::read(AudioStatus::NoInput, &m), Signal::Missing);
    }
}
