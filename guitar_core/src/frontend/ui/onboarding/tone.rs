//! Starter sounds for a live A/B. The app's pedalboard (A) stays the source of
//! truth, even when it has unsaved edits. Only the audio engine hears preview B.

use std::sync::LazyLock;

use eframe::egui::{self, RichText};

use crate::frontend::style::space;
use crate::frontend::ui::guitar_calibration::GuitarCalibrationPanel;
use crate::shared::factory_presets::factory_presets;
use crate::shared::i18n::tr;
use crate::shared::pedals::PedalInstance;
use crate::shared::preset::Preset;
use crate::shared::settings::AppSettings;
use crate::trf;

#[derive(Debug, PartialEq)]
pub(super) enum ToneAction {
    /// Resend the app's current chain, not the last saved preset.
    Original,
    /// Send to the audio engine only; do not change the pedalboard or settings.
    Audition(Vec<PedalInstance>),
    /// Load this factory preset normally, remembering its name, not writing a preset file.
    Use(&'static str),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Style {
    #[default]
    Clean,
    Crunch,
    Lead,
    Bass,
    Acoustic,
}

impl Style {
    const ALL: [Self; 5] = [Self::Clean, Self::Crunch, Self::Lead, Self::Bass, Self::Acoustic];

    fn label(self) -> &'static str {
        match self {
            Self::Clean => tr("Clean", "Limpo"),
            Self::Crunch => tr("Crunch", "Crunch"),
            Self::Lead => tr("Lead", "Solo"),
            Self::Bass => tr("Bass", "Baixo"),
            Self::Acoustic => tr("Acoustic-ish", "Tipo violão"),
        }
    }

    /// Factory names are identifiers, the same in both languages.
    fn name(self) -> &'static str {
        match self {
            Self::Clean => "Pop Clean",
            Self::Crunch => "Blues Crunch",
            Self::Lead => "Rock Lead",
            Self::Bass => "Clean Jazz",
            Self::Acoustic => "Acoustic Simulation",
        }
    }

    fn listen_for(self) -> &'static str {
        match self {
            Self::Clean => tr(
                "Let an open chord ring. Listen for the shimmer of the chorus.",
                "Deixe um acorde aberto soar. Ouça o brilho do chorus.",
            ),
            Self::Crunch => tr(
                "Pick softly, then dig in. Listen for the grit on the louder notes.",
                "Palhete de leve e depois com força. Ouça a saturação nas notas mais fortes.",
            ),
            Self::Lead => tr(
                "Play a short lick. Leave a gap at the end to hear the echo.",
                "Toque uma frase curta. Faça uma pausa no final para ouvir o eco.",
            ),
            // This clean, bass-boosted factory amp is also useful on electric bass.
            Self::Bass => tr(
                "Clean Jazz pairs a clean amp with compression and a bass boost. Try a low note and listen to the sustain.",
                "Clean Jazz combina amplificador limpo, compressão e reforço nos graves. Toque uma nota grave e ouça a sustentação.",
            ),
            Self::Acoustic => tr(
                "Pick an arpeggio. Listen for the bright attack and a little room reverb.",
                "Toque um arpejo. Ouça o ataque brilhante e um pouco de reverberação de sala.",
            ),
        }
    }

    fn preset(self) -> Option<&'static Preset> {
        // Embedded JSON only. Don't scan the user's presets or reparse on every frame.
        static FACTORY: LazyLock<Vec<Preset>> = LazyLock::new(factory_presets);
        FACTORY.iter().find(|p| p.name == self.name())
    }
}

#[derive(Default)]
pub(super) struct StarterTone {
    selected: Style,
    /// Which B was last sent; None means the engine is playing the app's chain.
    preview: Option<Style>,
    just_applied: bool,
    calibration: GuitarCalibrationPanel,
}

impl StarterTone {
    /// A brand-new, empty board can explicitly accept the highlighted tone in one click.
    pub(super) fn selected_preset(&self) -> Option<&'static str> {
        self.selected.preset().map(|_| self.selected.name())
    }

    /// Browsing on A sends nothing. Browsing on B follows the new selection,
    /// but a repaint must never rebuild the same chain (or cut its delay tail).
    fn listen(&mut self, side_b: bool) -> Option<ToneAction> {
        let wanted = side_b.then_some(self.selected);
        if wanted == self.preview {
            return None;
        }
        if let Some(preset) = wanted.and_then(Style::preset) {
            self.preview = wanted;
            Some(ToneAction::Audition(preset.pedals.clone()))
        } else {
            self.preview.take().map(|_| ToneAction::Original)
        }
    }

    fn use_selected(&mut self) -> ToneAction {
        self.preview = None; // A is now the explicitly loaded preset.
        self.just_applied = true;
        ToneAction::Use(self.selected.name())
    }

    /// The caller owns the live chain. Disable preview if audio isn't ready or
    /// swapping DSP instances would discard a Looper recording. Use works either way.
    pub(super) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut AppSettings,
        can_audition: bool,
    ) -> Option<ToneAction> {
        ui.label(RichText::new(tr("Choose a style", "Escolha um estilo")).strong());
        ui.horizontal_wrapped(|ui| {
            for style in Style::ALL {
                if ui.selectable_value(&mut self.selected, style, style.label()).changed() {
                    self.just_applied = false;
                }
            }
        });

        let name = self.selected.name();
        let available = self.selected.preset().is_some();
        ui.add_space(space::XS);
        ui.label(RichText::new(trf!("Factory preset: {name}", "Preset de fábrica: {name}")).strong());
        ui.add(egui::Label::new(self.selected.listen_for()).wrap());
        if !available {
            ui.colored_label(
                ui.visuals().error_fg_color,
                tr(
                    "This preset is unavailable. Choose another style.",
                    "Este preset está indisponível. Escolha outro estilo.",
                ),
            );
        }

        ui.add_space(space::S);
        ui.add(egui::Label::new(if can_audition {
            tr(
                "Start with the volume low. Play the same phrase on A and B. Listen through the app output, not the interface’s direct monitor.",
                "Comece com o volume baixo. Toque a mesma frase em A e B. Ouça pela saída do app, não pelo monitoramento direto da interface.",
            )
        } else {
            tr(
                "Live comparison and recording are unavailable. You can still use a tone. If audio is disconnected, return to the device step.",
                "A comparação e a gravação ao vivo estão indisponíveis. Você ainda pode usar um timbre. Se o áudio estiver desconectado, volte à etapa de dispositivos.",
            )
        }).wrap());
        let mut side_b = can_audition && available && self.preview.is_some();
        ui.add_enabled_ui(can_audition && available, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut side_b, false, tr("A: My pedalboard", "A: Minha pedaleira"));
                ui.selectable_value(&mut side_b, true, tr("B: Try preset", "B: Ouvir preset"));
            });
        });
        let apply = ui
            .add_enabled(available, egui::Button::new(trf!("Use {name}", "Usar {name}")))
            .clicked();
        ui.add(
            egui::Label::new(if self.just_applied || apply {
                tr("Tone applied to your pedalboard.", "Timbre aplicado à sua pedaleira.")
            } else {
                tr(
                    "Only Use changes your pedalboard. Leave without it to keep your current sound.",
                    "Só Usar muda sua pedaleira. Se sair sem usar, seu timbre atual será mantido.",
                )
            })
            .wrap(),
        );

        ui.separator();
        ui.add(egui::Label::new(tr(
            "Optional: calibrate your guitar to set the input gain and tailor estimated tones to your pickups. Leaving cancels an unfinished take.",
            "Opcional: calibre sua guitarra para ajustar o ganho de entrada e os timbres estimados aos seus captadores. Sair cancela uma medição em andamento.",
        )).wrap());
        ui.push_id("starter_my_guitar", |ui| {
            self.calibration.record_only_ui(ui, settings, can_audition)
        });

        if apply {
            Some(self.use_selected())
        } else {
            self.listen(side_b)
        }
    }

    /// On every exit, discard unfinished calibration. The caller resends its
    /// own board only if B was still sounding; retain the selection for Back.
    pub(super) fn leave(&mut self) -> bool {
        self.calibration.discard();
        self.just_applied = false;
        self.preview.take().is_some()
    }

    pub(super) fn feed_input(&mut self, fresh: &[f32], rate: u32) {
        self.calibration.feed_input(fresh, rate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::offline::{RENDER_RATE, render};

    #[test]
    fn styles_audition_the_named_embedded_factory_chains() {
        let expected = [
            "Pop Clean",
            "Blues Crunch",
            "Rock Lead",
            "Clean Jazz",
            "Acoustic Simulation",
        ];
        let factory = factory_presets();
        let mut tone = StarterTone::default();
        for (style, name) in Style::ALL.into_iter().zip(expected) {
            tone.selected = style;
            let preset = factory.iter().find(|p| p.name == name).expect("embedded preset");
            assert!(preset.pedals.iter().any(|p| p.enabled));
            assert_eq!(tone.listen(true), Some(ToneAction::Audition(preset.pedals.clone())));
            assert_eq!(tone.use_selected(), ToneAction::Use(name));
        }
    }

    #[test]
    fn preview_is_audio_only_and_leaving_restores_exactly_once() {
        let mut tone = StarterTone {
            selected: Style::Crunch,
            ..Default::default()
        };
        assert_eq!(tone.listen(false), None, "browsing on A is silent");
        assert!(matches!(tone.listen(true), Some(ToneAction::Audition(_))));
        assert_eq!(tone.listen(true), None, "don't reset the DSP on repaint");
        tone.selected = Style::Lead;
        assert!(
            matches!(tone.listen(true), Some(ToneAction::Audition(_))),
            "B follows selection"
        );
        assert_eq!(tone.listen(false), Some(ToneAction::Original));
        assert!(!tone.leave(), "A was already restored");
        assert!(matches!(tone.listen(true), Some(ToneAction::Audition(_))));
        assert!(tone.leave(), "skipping B must restore the live pedalboard");
        assert!(!tone.leave());
        assert_eq!(tone.listen(false), None, "re-enter on A");
        assert_eq!(tone.selected, Style::Lead, "Back retains the style choice");
    }

    #[test]
    fn explicit_use_needs_no_audition_and_is_never_rolled_back() {
        let mut tone = StarterTone {
            selected: Style::Bass,
            ..Default::default()
        };
        assert_eq!(tone.use_selected(), ToneAction::Use("Clean Jazz"));
        assert!(!tone.leave(), "offline Use needs no rollback");
        tone.selected = Style::Crunch;
        assert!(matches!(tone.listen(true), Some(ToneAction::Audition(_))));
        assert_eq!(tone.use_selected(), ToneAction::Use("Blues Crunch"));
        assert!(!tone.leave(), "Use commits B as the new A");
        tone.selected = Style::Lead;
        assert!(matches!(tone.listen(true), Some(ToneAction::Audition(_))));
        assert_eq!(
            tone.listen(false),
            Some(ToneAction::Original),
            "A now means the applied board"
        );
    }

    #[test]
    fn live_ab_changes_a_synthetic_pluck_without_audio_devices() {
        // Low A with pick harmonics and a tail of silence for the wet effects.
        let input: Vec<f32> = (0..RENDER_RATE / 2)
            .map(|i| {
                let t = i as f32 / RENDER_RATE as f32;
                let phase = std::f32::consts::TAU * 110.0 * t;
                if t < 0.25 {
                    (-12.0 * t).exp() * (phase.sin() + 0.35 * (phase * 3.0).sin())
                } else {
                    0.0
                }
            })
            .collect();
        let a = render(vec![], &input);
        let mut tone = StarterTone::default();
        for style in Style::ALL {
            tone.selected = style;
            let Some(ToneAction::Audition(pedals)) = tone.listen(true) else {
                panic!("no B for {style:?}")
            };
            let b = render(pedals, &input);
            assert_eq!(a.len(), b.len());
            let delta_rms = (a.iter().zip(&b).map(|(x, y)| (x - y).powi(2)).sum::<f32>() / a.len() as f32).sqrt();
            println!("{}: RMS(B - A) = {delta_rms:.4} FS", style.name());
            assert!(
                delta_rms > 0.01,
                "{style:?}: A/B difference {delta_rms} RMS at -20 dBFS input"
            );
            assert!(
                b.iter().any(|x| x.abs() > 0.01),
                "{style:?} must not just mute the guitar"
            );
            assert_eq!(tone.listen(false), Some(ToneAction::Original));
        }
    }
}
