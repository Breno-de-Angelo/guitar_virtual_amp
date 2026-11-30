use super::{Color32, K, Ui, knobs};
use crate::shared::pedals::{EnvelopeFilterParams, TapeEchoParams};

pub(super) fn envelope_filter(ui: &mut Ui, p: &mut EnvelopeFilterParams, color: Color32) -> bool {
    let d = EnvelopeFilterParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.unit(ui, &mut p.sensitivity, "Sens", d.sensitivity);
        c |= k.log(ui, &mut p.base_hz, 100.0..=1000.0, "Base", " Hz", d.base_hz);
        c |= k.log(ui, &mut p.resonance, 0.6..=3.5, "Q", "", d.resonance);
        c |= k.log(
            ui,
            &mut p.release_ms,
            30.0..=600.0,
            "Release",
            " ms",
            d.release_ms,
        );
        c |= k.unit(ui, &mut p.mix, "Mix", d.mix);
        c
    })
}

pub(super) fn tape_echo(ui: &mut Ui, p: &mut TapeEchoParams, color: Color32) -> bool {
    let d = TapeEchoParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.log(ui, &mut p.time_ms, 35.0..=650.0, "Time", " ms", d.time_ms);
        c |= k.lin(ui, &mut p.feedback, 0.0..=0.85, "Feedback", d.feedback);
        c |= k.unit(ui, &mut p.wow, "Wow", d.wow);
        c |= k.unit(ui, &mut p.drive, "Drive", d.drive);
        c |= k.unit(ui, &mut p.mix, "Mix", d.mix);
        c
    })
}
