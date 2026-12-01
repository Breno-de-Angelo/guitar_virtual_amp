//! Articulation results in the practice card and on the fret. The written
//! technique and the ordinary bar heat map remain legible underneath.

use crate::frontend::lib::practice_technique::{
    BendMiss, BendStage, LastTechnique, RetryTarget, TechniquePractice, VibratoCue,
};
use crate::shared::i18n::tr;
use crate::trf;
use eframe::egui::{Color32, Painter, Pos2, Stroke, Ui, vec2};

fn retry(ui: &mut Ui, target: RetryTarget, active_loop: Option<(f64, f64)>) -> Option<f64> {
    let start = target.start(active_loop);
    let bar = target.bar + 1;
    let name = target.name;
    let button = ui.add_enabled(start.is_some(), eframe::egui::Button::new(trf!("Retry {name} · bar {bar}", "Repetir {name} · compasso {bar}")))
        .on_hover_text(tr("Replay the latest missed technique with a short lead-in. Speed, count-in, loop and score are kept.", "Repita a última técnica pendente com uma breve preparação. Velocidade, contagem, loop e pontuação são mantidos."))
        .on_disabled_hover_text(tr("This gesture is outside the current loop. Turn the loop off or extend it to retry.", "Essa técnica está fora do loop atual. Desligue ou amplie o loop para repetir."));
    button.clicked().then_some(start).flatten()
}

pub(super) fn controls(
    ui: &mut Ui,
    enabled: &mut bool,
    session: &TechniquePractice,
    active_loop: Option<(f64, f64)>,
) -> (bool, Option<f64>) {
    // Keep this available on tracks made entirely of dead notes/harmonics,
    // for which the pitch-only session may have no beats at all.
    ui.horizontal_wrapped(|ui| {
        let changed = ui.checkbox(enabled, tr("Check techniques", "Avaliar técnicas"))
            .on_hover_text(tr(
                "Check how isolated notes are played before the pedals, without changing what you hear. A check mark means hit; a cross means miss. Changing this starts a fresh score.",
                "Avalia as notas isoladas antes dos pedais, sem mudar o que você ouve. O visto indica acerto; a cruz, erro. Mudar esta opção zera a pontuação.",
            )).changed();
        let mut replay = None;
        if session.enabled() {
            let (right, judged) = session.counts();
            ui.strong(trf!("Techniques: {right}/{judged}", "Técnicas: {right}/{judged}")).on_hover_text(tr(
                "Correct / checked single-note techniques. Chords still use ordinary note checking. Very short gestures or incomplete audio are not graded.",
                "Técnicas certas / avaliadas em notas isoladas. Acordes continuam com a avaliação normal. Gestos muito curtos ou áudio incompleto não recebem nota.",
            ));
            ui.label(tr("Dry input", "Entrada seca")).on_hover_text(tr(
                "Only technique practice listens before the pedals. Your tone, recording and analyzer keep their own signal.",
                "Só a avaliação de técnicas usa sempre a entrada antes dos pedais. Seu timbre, gravação e analisador mantêm o próprio sinal.",
            ));
            if let Some(last) = session.last() {
                ui.label(feedback(&last)).on_hover_text(last.hint);
            }
            if *enabled && let Some(target) = session.retry_target() {
                replay = retry(ui, target, active_loop);
            }
        }
        (changed, replay)
    }).inner
}

fn feedback(last: &LastTechnique) -> String {
    let name = last.name;
    let verdict = if last.hit {
        tr("hit", "acerto")
    } else {
        tr("miss", "erro")
    };
    let mut label = trf!("{name}: {verdict}", "{name}: {verdict}");
    if let Some(miss) = last.bend_miss {
        match miss {
            BendMiss::NoClearPitch => {
                label.push_str(tr(" · no clear pitch", " · sem altura definida"))
            }
            BendMiss::Pitch {
                stage,
                played,
                target,
            } => {
                let where_ = match stage {
                    BendStage::Attack => tr("start", "início"),
                    BendStage::PreBend => tr("at pick attack", "na palhetada"),
                    BendStage::Rise => tr("rise", "subida"),
                    BendStage::Release => tr("release", "soltura"),
                    BendStage::Hold => tr("final hold", "sustentação final"),
                };
                label.push_str(&trf!(
                    " · {where_} {played:+} / target {target:+} cents",
                    " · {where_} {played:+} / alvo {target:+} cents"
                ));
                let action = match stage {
                    BendStage::Release if played > target => tr("release farther", "solte mais"),
                    BendStage::Release => tr("release less", "solte menos"),
                    BendStage::PreBend if played < target => {
                        tr("bend higher before picking", "suba mais antes de palhetar")
                    }
                    BendStage::PreBend => {
                        tr("bend less before picking", "suba menos antes de palhetar")
                    }
                    BendStage::Attack => tr("start on the written fret", "comece na casa indicada"),
                    BendStage::Hold => tr("hold the target pitch", "sustente a altura indicada"),
                    BendStage::Rise if played < target => tr("bend higher", "suba mais"),
                    BendStage::Rise => tr("bend less", "suba menos"),
                };
                label.push_str(" · ");
                label.push_str(action);
            }
        }
    } else if let Some(bend) = last.bend {
        if last.hit
            && let Some(ms) = bend.reached_ms
        {
            label.push_str(&trf!(" · reached in {ms} ms", " · chegou em {ms} ms"));
        } else {
            label.push_str(&trf!(
                " · peak {:+} / target {:+} cents",
                " · pico {:+} / alvo {:+} cents",
                bend.peak_cents,
                bend.target_cents
            ));
        }
    }
    if let Some(v) = last.vibrato {
        if let Some((rate, depth)) = v.motion {
            label.push_str(&trf!(
                " · {rate:.1} Hz, ±{depth:.0} cents",
                " · {rate:.1} Hz, ±{depth:.0} cents"
            ));
        }
        let cue = match v.cue {
            VibratoCue::InRange => None,
            VibratoCue::Faster => Some(tr("speed up", "acelere")),
            VibratoCue::Slower => Some(tr("slow down", "vá mais devagar")),
            VibratoCue::Wider => Some(tr("widen the vibrato", "amplie o vibrato")),
            VibratoCue::Center => {
                Some(tr("center on the written pitch", "centre na nota indicada"))
            }
            VibratoCue::Unclear => Some(tr("no steady vibrato", "sem vibrato estável")),
        };
        if let Some(cue) = cue {
            label.push_str(" · ");
            label.push_str(cue);
        }
    }
    label
}

/// Shape as well as color for players who can't distinguish red and green.
/// Draw rather than depending on a checkmark glyph in the installed fonts.
pub(super) fn badge(p: &Painter, center: Pos2, hit: bool, ink: Color32, bg: Color32) {
    p.circle_filled(center, 4.2, bg);
    let stroke = Stroke::new(1.5_f32, ink);
    if hit {
        let turn = center + vec2(-0.8, 2.1);
        p.line_segment([center + vec2(-3.0, -0.2), turn], stroke);
        p.line_segment([turn, center + vec2(3.1, -2.5)], stroke);
    } else {
        for y in [-2.2, 2.2] {
            p.line_segment([center + vec2(-2.2, y), center + vec2(2.2, -y)], stroke);
        }
    }
}
