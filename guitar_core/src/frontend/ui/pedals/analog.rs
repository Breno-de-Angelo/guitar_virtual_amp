use super::{Color32, K, Ui, knobs};
use crate::shared::pedals::{
    EnvelopeFilterParams, FuzzParams, HarmonicTremoloParams, SpringReverbParams, TapeEchoParams,
};

pub(super) fn spring_reverb(ui: &mut Ui, p: &mut SpringReverbParams, color: Color32) -> bool {
    let d = SpringReverbParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.log(ui, &mut p.decay_s, 0.35..=3.5, "Decay", " s", d.decay_s);
        c |= k.unit(ui, &mut p.drip, "Drip", d.drip);
        c |= k.unit(ui, &mut p.tone, "Tone", d.tone);
        c |= k.unit(ui, &mut p.mix, "Mix", d.mix);
        c
    })
}

pub(super) fn fuzz(ui: &mut Ui, p: &mut FuzzParams, color: Color32) -> bool {
    let d = FuzzParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.unit(ui, &mut p.sustain, "Sustain", d.sustain);
        c |= k.lin(ui, &mut p.bias, -1.0..=1.0, "Bias", d.bias);
        c |= k.unit(ui, &mut p.tone, "Tone", d.tone);
        c |= k.unit(ui, &mut p.level, "Level", d.level);
        c
    })
}

pub(super) fn harmonic_tremolo(ui: &mut Ui, p: &mut HarmonicTremoloParams, color: Color32) -> bool {
    let d = HarmonicTremoloParams::default();
    let k = K { color };
    knobs(ui, |ui| {
        let mut c = k.log(ui, &mut p.rate_hz, 0.2..=12.0, "Rate", " Hz", d.rate_hz);
        c |= k.unit(ui, &mut p.depth, "Depth", d.depth);
        c |= k.log(
            ui,
            &mut p.crossover_hz,
            150.0..=2400.0,
            "Split",
            " Hz",
            d.crossover_hz,
        );
        c
    })
}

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
