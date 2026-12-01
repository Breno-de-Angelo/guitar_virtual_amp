use super::*;

impl Onboarding {
    pub(super) fn latency_ui(&self, ui: &mut Ui, io: &SetupFrame<'_>, out: &mut SetupOutput) {
        let example = self.view == View::Example;
        let state = if example {
            &ProbeState::Done {
                latency_secs: 0.0143,
                heard: 6,
            }
        } else {
            io.probe
        };
        ui.label(tr("Practice mode checks when you play each note. Six short pulses measure how long sound takes to leave the app and return to its input.", "O modo prática verifica quando você toca cada nota. Seis pulsos curtos medem quanto o som leva para sair do app e voltar à entrada."));
        ui.add_space(space::S);
        if io.probe_prepared {
            ui.strong(tr("Guitar monitoring is off", "Monitoramento da guitarra desligado"));
            ui.label(tr("Now place a microphone near a headphone or enable the interface’s loopback. Keep the guitar quiet. When ready, measure.", "Agora aproxime um microfone de um fone ou ative o loopback da interface. Deixe a guitarra em silêncio. Quando estiver pronto, faça a medição."));
        } else {
            ui.strong(tr("Before connecting a return", "Antes de conectar o retorno"));
            ui.label(tr("Turn down the headphone volume and turn off direct monitoring on the interface. Choose Prepare to silence the guitar first. No mic or loopback? You can skip this.", "Baixe o volume dos fones e desligue o monitoramento direto da interface. Escolha Preparar para silenciar a guitarra primeiro. Sem microfone ou loopback? Pode pular."));
        }
        ui.small(tr(
            "Only the pulses play during the test. Disconnect the return before unmuting or closing the app.",
            "Durante o teste só os pulsos tocam. Desconecte o retorno antes de reativar a saída ou fechar o app.",
        ));
        ui.add_space(space::S);
        if let ProbeState::Running { done, of } = state {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(trf!(
                    "Listening for pulse {} of {of}…",
                    "Ouvindo o pulso {} de {of}…",
                    (*done + 1).min(*of)
                ));
                if ui.button(tr("Cancel", "Cancelar")).clicked() {
                    out.probe = Some(ProbeAction::Cancel);
                }
            });
        } else {
            let ready = self.status(io).is_running() && !self.buffer.in_flight() && !io.recording;
            let prepared = io.probe_prepared;
            let label = if prepared {
                tr("Measure round trip", "Medir ida e volta")
            } else {
                tr("Prepare return path", "Preparar retorno")
            };
            if ui
                .add_enabled(ready && (!prepared || !io.muted), egui::Button::new(label))
                .clicked()
                && !example
            {
                out.probe = Some(if prepared {
                    ProbeAction::Start
                } else {
                    ProbeAction::Prepare
                });
            }
            if !ready {
                ui.label(tr("Needs a working input and output, without a recording or buffer test. You can continue without measuring.", "Precisa de entrada e saída ativas, sem gravação ou teste de buffer. É possível continuar sem medir."));
            } else if prepared && io.muted {
                ui.label(tr(
                    "Unmute to allow the test pulses. The guitar return is isolated.",
                    "Reative a saída para permitir os pulsos. O retorno da guitarra está isolado.",
                ));
            }
        }
        match state {
            ProbeState::Done { latency_secs, heard } => {
                ui.separator();
                let measured = (latency_secs * 1000.0) as f32;
                let nominal = if example {
                    2.0 * 128.0 * 1000.0 / 48_000.0
                } else {
                    io.devices.configured_latency_secs * 1000.0
                };
                let extra = (measured - nominal).round();
                ui.strong(trf!(
                    "Measured: {measured:.1} ms · {heard} pulses heard",
                    "Medido: {measured:.1} ms · {heard} pulsos ouvidos"
                ));
                ui.label(trf!(
                    "After the buffer estimate ({nominal:.1} ms), the practice adjustment is {extra:+.0} ms.",
                    "Descontando a estimativa do buffer ({nominal:.1} ms), o ajuste da prática é {extra:+.0} ms."
                ));
                if io.settings.practice.extra_latency_ms == extra {
                    ui.label(tr("This adjustment is in use.", "Este ajuste está em uso."));
                } else if ui.button(tr("Use for practice", "Usar na prática")).clicked() && !example {
                    out.probe = Some(ProbeAction::Use(extra));
                }
            }
            ProbeState::Failed(why) => {
                ui.colored_label(setup_palette(ui.ctx()).warn, why);
            }
            _ => {}
        }
    }
}
