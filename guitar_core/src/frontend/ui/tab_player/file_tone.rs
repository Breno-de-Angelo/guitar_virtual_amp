//! The live board is independent of the tab synth. A file rig is a draft,
//! not a factory preset name or a user preset path that Ctrl+S can overwrite.

use eframe::egui::{self, Ui};

use crate::shared::i18n::tr;
use crate::shared::pedals::PedalDescription;
use crate::shared::preset::Preset;
use crate::shared::settings::PresetRef;
use crate::shared::tab::model::{Score, ScoreTrack};
use crate::shared::tab::rse::{FileTone, Issue};
use crate::shared::tab::tone::TRACK_TAG_PREFIX;
use crate::trf;

pub enum TabToneChoice {
    Preset(PresetRef),
    File(Preset),
}

fn draft(score: &Score, track: &ScoreTrack, tone: &FileTone) -> Option<Preset> {
    let label = if tone.sound.is_empty() {
        track.name.trim()
    } else {
        &tone.sound
    };
    let title = score.title.trim();
    let name = match (title.is_empty(), label.is_empty()) {
        (false, false) => format!("{title} - {label}"),
        (false, true) => title.to_owned(),
        (true, false) => label.to_owned(),
        (true, true) => tr("Tab tone", "Timbre da tab").into(),
    };
    Some(Preset {
        name,
        author: None,
        pedals: tone.chain()?,
        tags: (!track.name.trim().is_empty())
            .then(|| format!("{TRACK_TAG_PREFIX}{}", track.name.trim()))
            .into_iter()
            .collect(),
        song: (!title.is_empty()).then(|| title.to_string()),
        artist: (!score.artist.trim().is_empty()).then(|| score.artist.trim().to_string()),
    })
}

/// Keep the audit reachable by a tap, including when every slot was skipped.
/// No hover is required to learn the source or why only part of a rig applies.
pub(super) fn chips(ui: &mut Ui, score: &Score, track: &ScoreTrack) -> Option<TabToneChoice> {
    let tone = track.file_tone.as_ref()?;
    let apply = tone.has_active_pedals() && super::chip(ui, tr("Apply file amp settings", "Usar timbre do arquivo"))
        .on_hover_text(tr("Use this track's opening sound on your live pedalboard. Tab playback is unchanged.",
                          "Use o som inicial desta faixa na sua pedaleira. A reprodução da tab não muda."))
        .clicked();
    let n = tone.slots.iter().filter(|s| s.pedal.is_none()).count();
    let label = if n == 0 {
        tr("Rig details", "Detalhes do timbre").to_owned()
    } else {
        trf!("Rig details · skipped: {n}", "Detalhes · ignorados: {n}")
    };
    ui.menu_button(label, |ui| {
        ui.set_max_width((ui.ctx().screen_rect().width() - 48.0).clamp(180.0, 320.0));
        ui.strong(tr("From the file's amp settings", "Do timbre gravado na tab"));
        if !tone.sound.is_empty() { ui.label(&tone.sound); }
        if let Some(issue) = &tone.issue {
            let text = match issue {
                Issue::MissingSound(name) => trf!("Opening sound not found: {name}", "Som inicial não encontrado: {name}"),
                Issue::Unreadable => tr("Couldn't read the amp settings in this file.", "Não foi possível ler o timbre deste arquivo.").into(),
                Issue::TooManySlots => tr("Too many effect slots; this rig wasn't imported.", "Slots de efeito demais; este timbre não foi importado.").into(),
            };
            ui.label(text);
        } else {
            for slot in &tone.slots {
                let mapped = match &slot.pedal {
                    None => tr("not mapped", "sem equivalente"),
                    Some(PedalDescription::LowPass(_)) => tr("Low Pass (speaker roll-off, not an IR)", "Low Pass (corte de agudos, não é uma IR)"),
                    Some(p) => p.name(),
                };
                let off = if slot.enabled { "" } else { tr(" (bypassed)", " (desligado)") };
                ui.add(egui::Label::new(format!("{}: {mapped}{off}", slot.name)).wrap());
            }
            if !tone.has_active_pedals() {
                ui.label(tr("No active mapped pedals in this sound.", "Nenhum pedal compatível está ligado neste timbre."));
            }
        }
        ui.separator();
        ui.label(tr("An approximation of the opening sound, not later sound changes. Adjust it on the Pedals page.",
                    "Aproxima o som inicial, sem as trocas de timbre posteriores. Ajuste na página Pedais."));
    });
    apply
        .then(|| draft(score, track, tone))
        .flatten()
        .map(TabToneChoice::File)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::tab::rse::Slot;

    #[test]
    fn rse_draft_is_an_unsaved_song_and_track_preset() {
        let score = Score {
            title: "Soundcheck".into(),
            artist: "GVA".into(),
            ..Default::default()
        };
        let track = ScoreTrack {
            name: "Lead".into(),
            ..Default::default()
        };
        let mut tone = FileTone {
            sound: "Stage".into(),
            slots: vec![Slot {
                name: "Twin".into(),
                enabled: true,
                pedal: Some(PedalDescription::Amp(Default::default())),
            }],
            issue: None,
        };
        let preset = draft(&score, &track, &tone).unwrap();
        assert_eq!(preset.name, "Soundcheck - Stage");
        assert_eq!(preset.pedals, tone.chain().unwrap());
        assert!(crate::shared::tab::tone::preset_fits_song(
            &preset,
            "Soundcheck",
            "GVA"
        ));
        assert!(crate::shared::tab::tone::preset_fits_track(&preset, "Lead"));
        assert!(!crate::shared::tab::tone::preset_fits_track(
            &preset, "Rhythm"
        ));
        tone.slots[0].enabled = false;
        assert!(draft(&score, &track, &tone).is_none());
    }
}
