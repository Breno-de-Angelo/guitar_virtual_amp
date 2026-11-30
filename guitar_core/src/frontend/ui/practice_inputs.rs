//! Instrument and microphone options shared by the Practice card and Settings.

use eframe::egui::{self, Key, RichText, Ui};

use crate::backend::song_player::SongPlayer;
use crate::frontend::lib::practice::{PracticeSession, bass, drums::DrumLane};
use crate::frontend::lib::practice_bleed::BleedCanceller;
use crate::frontend::style::Palette;
use crate::shared::i18n::tr;
use crate::shared::settings::PracticeInputPrefs;
use crate::shared::tab::model::ScoreTrack;
use crate::trf;

/// In Settings, show all three options. On the tab, show only the options
/// that apply to the selected instrument, including how to turn them back on.
pub(super) fn options(
    ui: &mut Ui,
    prefs: &mut PracticeInputPrefs,
    track: Option<&ScoreTrack>,
) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.strong(tr("Practice input", "Entrada da prática"));
        if track.is_none_or(bass::is_bass_track) {
            changed |= ui.checkbox(&mut prefs.bass_register, tr("Check bass octaves", "Conferir oitavas do baixo"))
                .on_hover_text(tr("Listen longer on low bass notes and require the written octave.",
                    "Ouve por mais tempo as notas graves do baixo e exige a oitava escrita." )).changed();
        }
        if track.is_none_or(|t| t.percussion) {
            changed |= ui.checkbox(&mut prefs.drum_hits, tr("Judge drum hits", "Avaliar batidas"))
                .on_hover_text(tr("Follow the kit part using any pad, a microphone or the J key. Pitch doesn't matter.",
                    "Acompanhe a bateria com um pad, um microfone ou a tecla J. A altura do som não importa." )).changed();
        }
        changed |= ui.checkbox(&mut prefs.reduce_bleed, tr("Reduce speaker bleed", "Reduzir vazamento das caixas"))
            .on_hover_text(tr("For a microphone near speakers: remove tab playback from the dry mic for scoring only. Leave off with headphones or a direct input.",
                "Para microfone perto das caixas: reduz o áudio da tab no sinal seco só para a avaliação. Deixe desligado com fones ou entrada direta." )).changed();
    });
    changed
}

/// Mic and reference arrive together on the output-frame clock, not by
/// zipping two independently drained channels. Other tools keep their usual
/// analysis feed unchanged.
#[derive(Default)]
pub(super) struct PracticeMic {
    filter: Option<(u32, BleedCanceller)>,
    mic: Vec<f32>,
    reference: Vec<f32>,
    clean: Vec<f32>,
    /// Hold the reference indicator through rests shorter than a second.
    reference_hold: usize,
}

impl PracticeMic {
    pub(super) fn disarm(&mut self, player: &SongPlayer) {
        player.practice_tap.set_enabled(false);
        self.filter = None;
    }

    /// Feed the scorer at the time of the last *emitted* sample, not the end
    /// of the filter's incomplete 10 ms block. A gap clears input history but
    /// keeps the player's marks, streak and previously judged hits.
    pub(super) fn feed(
        &mut self,
        session: &mut PracticeSession,
        player: &SongPlayer,
        raw: &[f32],
        enable: bool,
        speed: f64,
    ) {
        let status = player.status();
        let (score_secs, playing) = (
            status.score_secs(),
            status.playing() && !status.counting_in(),
        );
        if !enable {
            if self.filter.is_some() {
                session.feed(&[], score_secs, false);
            }
            self.disarm(player);
            session.feed(raw, score_secs, playing);
            return;
        }
        player.practice_tap.set_enabled(true);
        let gap = player
            .practice_tap
            .drain(&mut self.mic, &mut self.reference);
        let rate = session.sample_rate() as u32;
        let fresh = gap || self.filter.as_ref().is_none_or(|(r, _)| *r != rate);
        if fresh {
            self.filter = Some((rate, BleedCanceller::new(rate)));
            self.reference_hold = 0;
            session.feed(&[], score_secs, false);
        }
        self.reference_hold = if self.reference.iter().any(|v| v.abs() > 1e-5) {
            rate as usize
        } else {
            self.reference_hold.saturating_sub(self.reference.len())
        };
        if let Some((_, filter)) = &mut self.filter {
            self.clean.clear();
            filter.process(&self.mic, &self.reference, &mut self.clean);
            let pending = filter.pending_samples() as f64 / f64::from(rate) * speed;
            session.feed(&self.clean, score_secs - pending, playing);
        }
    }

    /// Physical seconds only: subtract the driver's round trip once, not the
    /// current manual correction and not the score-speed-scaled latency.
    pub(super) fn calibration(&self, driver_secs: f32) -> Option<(f32, f32)> {
        let (rate, filter) = self.filter.as_ref()?;
        if self.reference_hold == 0 || !driver_secs.is_finite() || driver_secs < 0.0 {
            return None;
        }
        let total_ms = filter.measured_lag()? as f32 * 1000.0 / *rate as f32;
        let extra_ms = (total_ms - driver_secs * 1000.0).round();
        (-200.0..=500.0)
            .contains(&extra_ms)
            .then_some((total_ms, extra_ms))
    }

    pub(super) fn status(
        &self,
        ui: &mut Ui,
        playing: bool,
        driver_secs: f32,
        extra_ms: &mut f32,
    ) -> bool {
        let text = if playing && self.reference_hold == 0 {
            tr(
                "No tab audio at the output. Check the backing or synth volume.",
                "Sem som da tab na saída. Confira o volume do acompanhamento ou do sintetizador.",
            )
        } else if self
            .filter
            .as_ref()
            .is_some_and(|(_, dsp)| dsp.measured_lag().is_some())
        {
            tr(
                "Speaker path learned · filtering the practice mic only.",
                "Som das caixas identificado · filtrando só o microfone da prática.",
            )
        } else if playing {
            tr(
                "Listening for tab audio in the mic. Let the backing play briefly without playing along.",
                "Buscando o som da tab no microfone. Deixe o acompanhamento tocar um pouco antes de tocar junto.",
            )
        } else {
            tr(
                "Play the tab to learn the speaker sound. Only practice scoring is filtered.",
                "Toque a tab para identificar o som das caixas. O filtro afeta só a avaliação.",
            )
        };
        ui.small(text);
        let Some((total, proposed)) = self.calibration(driver_secs).filter(|_| playing) else {
            return false;
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(trf!("Mic round trip: {total:.0} ms", "Ida e volta do microfone: {total:.0} ms"));
            let changed = (proposed - *extra_ms).abs() >= 1.0;
            if !changed {
                ui.small(tr("Already used for practice timing", "Já usado na marcação do tempo da prática"));
                return false;
            }
            let label = trf!("Use {proposed:+.0} ms extra", "Usar {proposed:+.0} ms de latência extra");
            if ui.button(label).on_hover_text(tr(
                "Replace the current extra latency with measured speaker-to-mic delay minus the driver's delay. Only future mic judgments change; J and touch don't use mic latency.",
                "Substitui a latência extra pela diferença entre o atraso medido e o do dispositivo. Só afeta as próximas avaliações pelo microfone; J e toque não usam essa latência.",
            )).clicked() {
                *extra_ms = proposed;
                return true;
            }
            false
        }).inner
    }
}

fn lane_label(lane: DrumLane) -> &'static str {
    match lane {
        DrumLane::Kick => tr("Kick", "Bumbo"),
        DrumLane::Snare => tr("Snare", "Caixa"),
        DrumLane::Hat => tr("Hi-hat", "Chimbal"),
        DrumLane::Other => tr("Other", "Outros"),
    }
}

fn timing(delta: Option<f64>) -> String {
    match delta.map(f64::round) {
        Some(ms) if ms < 0.0 => trf!("{:.0} ms early", "{:.0} ms antes", -ms),
        Some(ms) if ms > 0.0 => trf!("{ms:.0} ms late", "{ms:.0} ms depois"),
        Some(_) => tr("On time", "No tempo").into(),
        None => tr("Miss", "Erro").into(),
    }
}

fn hit_key(egui_event: &egui::Event) -> bool {
    matches!(egui_event, egui::Event::Key {key: Key::J, pressed: true, repeat: false, modifiers, ..} if modifiers.is_none())
}

/// Timestamp the downstroke, not the later release. A fast down/up can arrive
/// in the same frame: egui then clears `is_pointer_button_down_on` but retains
/// the click. Also honor keyboard/accessibility activation without a pointer.
fn pad_struck(ui: &Ui, pad: &egui::Response) -> bool {
    let (pressed, released) =
        ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released()));
    (pressed && (pad.is_pointer_button_down_on() || pad.clicked_by(egui::PointerButton::Primary)))
        || (pad.clicked() && !released)
}

pub(super) fn drum_feedback(ui: &mut Ui, session: &mut PracticeSession, player: &SongPlayer) {
    let palette = Palette::of(ui.ctx());
    let status = player.status();
    let active = status.playing() && !status.counting_in();
    ui.horizontal_wrapped(|ui| {
        let pad = ui
            .add_enabled(active, egui::Button::new(tr("Tap hit (J)", "Bater (J)")))
            .on_disabled_hover_text(tr(
                "Start playback to tap along",
                "Inicie a reprodução para acompanhar",
            ));
        let key = (!ui.ctx().wants_keyboard_input() || pad.has_focus())
            && ui.input(|i| i.events.iter().any(hit_key));
        if active && (key || pad_struck(ui, &pad)) {
            session.tap_drum(status.score_secs());
        }
        if let Some(hit) = session.drum_results().next_back() {
            let lanes = hit
                .lanes
                .iter()
                .map(|&l| lane_label(l))
                .collect::<Vec<_>>()
                .join(" + ");
            ui.label(RichText::new(format!("{lanes} · {}", timing(hit.delta_ms))).strong());
        } else {
            ui.label(tr(
                "Play a pad, tap near the mic, or press J.",
                "Toque um pad, bata perto do microfone ou pressione J.",
            ));
        }
        if let Some(lanes) = session.next_drum_lanes(status.score_secs()) {
            let next = lanes
                .into_iter()
                .map(lane_label)
                .collect::<Vec<_>>()
                .join(" + ");
            ui.label(trf!("Next: {next}", "A seguir: {next}"));
        }
        let extras = session.extra_drum_strokes();
        if extras > 0 {
            ui.label(RichText::new(trf!("Extra strokes: {extras}", "Batidas extras: {extras}")).strong())
                .on_hover_text(tr("Detected strokes that didn't match a written hit, including double hits and strokes in rests. The hit percentage only counts written targets. Reset clears both.",
                    "Batidas detectadas que não correspondem a um ataque escrito, incluindo duplicatas e batidas nas pausas. A porcentagem de acertos conta apenas os ataques escritos. Zerar limpa ambos."));
        }
    });
    if session.drum_lanes().is_empty() {
        return;
    }
    ui.small(tr("Recent hits in ms: − early, + late. One tap plays all kit lanes at that instant.",
                "Últimas batidas em ms: − antes, + depois. Uma batida vale para todas as peças naquele instante."));
    // The light theme's green is suitable for indicators, not small text on
    // the near-white card. Signed numbers and an explicit Miss carry meaning.
    let hit_ink = if palette.dark {
        palette.ok
    } else {
        palette.text
    };
    let columns = if ui.available_width() < 460.0 { 4 } else { 8 };
    let hits: Vec<_> = session.drum_results().rev().take(columns).collect();
    egui::Grid::new("practice_kit_lanes")
        // These are labels, not touch targets. Keep the real tap button large.
        .min_row_height(ui.text_style_height(&egui::TextStyle::Body) + 2.0)
        .spacing([6.0, 1.0])
        .min_col_width(20.0)
        .show(ui, |ui| {
            for &lane in session.drum_lanes() {
                ui.label(lane_label(lane));
                for _ in hits.len()..columns {
                    ui.weak("·");
                }
                for hit in hits.iter().rev() {
                    if !hit.lanes.contains(&lane) {
                        ui.weak("·");
                        continue;
                    }
                    let (label, color) = match hit.delta_ms {
                        Some(ms) => (format!("{:+}", ms.round() as i32), hit_ink),
                        None => (tr("Miss", "Erro").into(), palette.danger),
                    };
                    ui.label(RichText::new(label).monospace().color(color))
                        .on_hover_text(format!(
                            "{:.2} s · {} · {}",
                            hit.score_secs,
                            lane_label(lane),
                            timing(hit.delta_ms)
                        ));
                }
                ui.end_row();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn practice_input_hit_text_has_a_direction_and_distinguishes_misses() {
        assert_eq!(timing(Some(-16.8)), "17 ms early");
        assert_eq!(timing(Some(-0.4)), "On time");
        assert_eq!(timing(Some(10.2)), "10 ms late");
        assert_eq!(timing(None), "Miss");
        assert_eq!(lane_label(DrumLane::Hat), "Hi-hat");
    }

    #[test]
    fn practice_input_pad_catches_fast_clicks_and_never_recounts_a_release() {
        let ctx = egui::Context::default();
        let frame = |events| {
            let mut response = (egui::Pos2::ZERO, false);
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let pad = ui.button("Tap");
                    response.0 = pad.rect.center();
                    response.1 |= pad_struck(ui, &pad);
                });
            });
            response
        };
        let (pos, _) = frame(vec![]);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(pos)]);
        assert!(frame(vec![button(true)]).1, "respond at the downstroke");
        assert!(!frame(vec![]).1, "a finger is still held");
        assert!(!frame(vec![button(false)]).1, "don't recount on release");
        assert!(
            frame(vec![button(true), button(false)]).1,
            "a short tap between repaints is also a hit"
        );
    }

    #[test]
    fn practice_input_key_requires_one_plain_physical_press() {
        let key = |pressed, repeat, modifiers| egui::Event::Key {
            key: Key::J,
            physical_key: None,
            pressed,
            repeat,
            modifiers,
        };
        assert!(hit_key(&key(true, false, egui::Modifiers::NONE)));
        assert!(!hit_key(&key(true, true, egui::Modifiers::NONE)));
        assert!(!hit_key(&key(false, false, egui::Modifiers::NONE)));
        assert!(!hit_key(&key(true, false, egui::Modifiers::CTRL)));
    }
}
