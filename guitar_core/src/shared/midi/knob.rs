//! MIDI targets for the rotary controls on the pedal cards. Values here are in
//! the knob's native units, not CC bytes or normalized positions.

use crate::shared::pedals::PedalDescription;
use serde::{Deserialize, Serialize};

// Select quantization by the actual parameter type: decimals shown on a float
// knob (even zero decimals) are formatting, not a reason to round the value.
trait KnobField: Copy + PartialEq {
    fn read(self) -> f32;
    fn from_native(v: f32) -> Self;

    fn set_native(&mut self, v: f32) -> bool {
        let next = Self::from_native(v);
        if *self == next {
            return false;
        }
        *self = next;
        true
    }
}

impl KnobField for f32 {
    fn read(self) -> f32 {
        self
    }
    fn from_native(v: f32) -> Self {
        v
    }
}

impl KnobField for usize {
    fn read(self) -> f32 {
        self as f32
    }
    fn from_native(v: f32) -> Self {
        v.round() as usize
    }
}

macro_rules! pedal_knobs {
    ($($pedal:ident ($name:literal) {
        $($knob:ident: $field:ident, $label:literal, $min:literal, $max:literal;)+
    })+) => {
        /// A specific kind of pedal's knob, independent of its slot in the chain.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum PedalKnob { $($($knob,)+)+ }

        impl PedalKnob {
            /// All the knobs on this kind of pedal, in pedal-card order.
            pub fn for_pedal(desc: &PedalDescription) -> &'static [Self] {
                match desc {
                    $(PedalDescription::$pedal(_) => &[$(Self::$knob,)+],)+
                    // Catalog decision: two nested bands have no flat field per knob yet.
                    PedalDescription::ParametricEq(_) => &[],
                }
            }

            pub fn label(self) -> &'static str {
                match self { $($(Self::$knob => $label,)+)+ }
            }

            pub fn pedal_name(self) -> &'static str {
                match self { $($(Self::$knob)|+ => $name,)+ }
            }

            /// Inclusive bounds in the same units as the stored parameter.
            pub fn range(self) -> (f32, f32) {
                match self { $($(Self::$knob => ($min, $max),)+)+ }
            }

            pub fn value(self, desc: &PedalDescription) -> Option<f32> {
                match (self, desc) {
                    $($((Self::$knob, PedalDescription::$pedal(p)) => Some(p.$field.read()),)+)+
                    _ => None,
                }
            }

            /// Clamp a finite native value, then round if the field is integral.
            /// Returns true only if this knob actually changed on this pedal.
            pub fn set(self, desc: &mut PedalDescription, v: f32) -> bool {
                if !v.is_finite() { return false; }
                match (self, desc) {
                    $($((Self::$knob, PedalDescription::$pedal(p)) => p.$field.set_native(v.clamp($min, $max)),)+)+
                    _ => false,
                }
            }
        }
    };
}

// One row per rotary control in frontend/ui/pedals.rs. The exhaustive
// for_pedal match makes a new pedal kind require an explicit catalog decision.
pedal_knobs! {
    Amp("Amp") {
        AmpGain: gain, "Gain", 0.0, 5.0;
        AmpBass: bass, "Bass", -12.0, 12.0;
        AmpMid: mid, "Mid", -12.0, 12.0;
        AmpTreble: treble, "Treble", -12.0, 12.0;
    }
    Delay("Delay") {
        DelayTime: delay_ms, "Time", 1.0, 2000.0;
        DelayFeedback: feedback, "Feedback", 0.0, 0.99;
        DelayMix: mix, "Mix", 0.0, 1.0;
        DelayLevel: gain, "Level", 0.0, 1.0;
        DelayDamping: damping, "Damping", 0.0, 0.99;
        DelayTaps: taps, "Taps", 1.0, 8.0;
    }
    Reverb("Reverb") {
        ReverbRoom: room_size, "Room", 0.0, 0.99;
        ReverbMix: mix, "Mix", 0.0, 1.0;
        ReverbDamping: damping, "Damping", 0.0, 0.99;
    }
    LowPass("Low Pass") {
        LowPassCutoff: frequency, "Cutoff", 50.0, 10_000.0;
    }
    Flanger("Flanger") {
        FlangerRange: delay_range, "Range", 0.0, 10.0;
        FlangerRate: delay_rate, "Rate", 0.0, 5.0;
        FlangerDepth: gain, "Depth", 0.0, 1.0;
    }
    WahWah("WahWah") {
        WahWahFrequency: frequency, "Freq", 100.0, 8000.0;
        WahWahResonance: resonance, "Q", 0.1, 10.0;
        WahWahMix: mix, "Mix", 0.0, 1.0;
        WahWahRate: lfo_rate, "Rate", 0.1, 10.0;
        WahWahDepth: lfo_depth, "Depth", 0.0, 1.0;
    }
    Distortion("Distortion") {
        DistortionDrive: drive, "Drive", 0.0, 10.0;
        DistortionTone: tone, "Tone", 0.0, 1.0;
        DistortionLevel: level, "Level", 0.0, 2.0;
        DistortionMix: mix, "Mix", 0.0, 1.0;
        DistortionBias: bias, "Bias", -1.0, 1.0;
    }
    NoiseGate("Noise Gate") {
        NoiseGateThreshold: threshold, "Threshold", 0.001, 0.5;
        NoiseGateAttack: attack_ms, "Attack", 0.1, 50.0;
        NoiseGateRelease: release_ms, "Release", 1.0, 1000.0;
        NoiseGateHold: hold_ms, "Hold", 0.0, 500.0;
    }
    Compressor("Compressor") {
        CompressorThreshold: threshold, "Threshold", 0.0, 1.0;
        CompressorRatio: ratio, "Ratio", 1.0, 20.0;
        CompressorAttack: attack_ms, "Attack", 0.1, 100.0;
        CompressorRelease: release_ms, "Release", 1.0, 1000.0;
        CompressorMakeup: makeup_gain, "Makeup", 0.0, 5.0;
    }
    Tremolo("Tremolo") {
        TremoloRate: rate_hz, "Rate", 0.5, 10.0;
        TremoloDepth: depth, "Depth", 0.0, 1.0;
    }
    Chorus("Chorus") {
        ChorusDelay: delay_ms, "Delay", 5.0, 40.0;
        ChorusDepth: depth_ms, "Depth", 0.0, 15.0;
        ChorusRate: rate_hz, "Rate", 0.1, 5.0;
        ChorusMix: mix, "Mix", 0.0, 1.0;
    }
    Eq("EQ") {
        EqLow: low_gain_db, "Low", -12.0, 12.0;
        EqMid: mid_gain_db, "Mid", -12.0, 12.0;
        EqHigh: high_gain_db, "High", -12.0, 12.0;
    }
    Phaser("Phaser") {
        PhaserRate: rate_hz, "Rate", 0.05, 5.0;
        PhaserDepth: depth, "Depth", 0.0, 1.0;
        PhaserFeedback: feedback, "Feedback", 0.0, 0.95;
        PhaserMix: mix, "Mix", 0.0, 1.0;
    }
    Octaver("Octaver") {
        OctaverOctave: octave_down_mix, "Octave", 0.0, 1.0;
        OctaverDry: dry_mix, "Dry", 0.0, 1.0;
        OctaverTone: tone, "Tone", 0.0, 1.0;
    }
    PitchShift("Pitch Shifter") {
        PitchShiftSemitones: semitones, "Shift", -12.0, 12.0;
        PitchShiftMix: mix, "Mix", 0.0, 1.0;
        PitchShiftGrain: grain_size_ms, "Grain", 20.0, 200.0;
    }
    Looper("Looper") {
        LooperMaxLength: max_loop_seconds, "Max length", 1.0, 60.0;
    }
    Cabinet("Cabinet") {
        CabinetMix: mix, "Mix", 0.0, 1.0;
    }
    Nam("NAM Model") {
        NamInput: input_gain_db, "Input", -24.0, 24.0;
        NamOutput: output_gain_db, "Output", -24.0, 24.0;
    }
    // Ranges copy the pedal cards in frontend/ui/pedals/analog.rs.
    Fuzz("Fuzz") {
        FuzzSustain: sustain, "Sustain", 0.0, 1.0;
        FuzzBias: bias, "Bias", -1.0, 1.0;
        FuzzTone: tone, "Tone", 0.0, 1.0;
        FuzzLevel: level, "Level", 0.0, 1.0;
    }
    HarmonicTremolo("Harmonic Tremolo") {
        HarmonicTremoloRate: rate_hz, "Rate", 0.2, 12.0;
        HarmonicTremoloDepth: depth, "Depth", 0.0, 1.0;
        HarmonicTremoloCrossover: crossover_hz, "Crossover", 150.0, 2400.0;
    }
    EnvelopeFilter("Envelope Filter") {
        EnvelopeFilterSensitivity: sensitivity, "Sens", 0.0, 1.0;
        EnvelopeFilterBase: base_hz, "Base", 100.0, 1000.0;
        EnvelopeFilterResonance: resonance, "Q", 0.6, 3.5;
        EnvelopeFilterRelease: release_ms, "Release", 30.0, 600.0;
        EnvelopeFilterMix: mix, "Mix", 0.0, 1.0;
    }
    TapeEcho("Tape Echo") {
        TapeEchoTime: time_ms, "Time", 35.0, 650.0;
        TapeEchoFeedback: feedback, "Feedback", 0.0, 0.85;
        TapeEchoWow: wow, "Wow", 0.0, 1.0;
        TapeEchoDrive: drive, "Drive", 0.0, 1.0;
        TapeEchoMix: mix, "Mix", 0.0, 1.0;
    }
    SpringReverb("Spring Reverb") {
        SpringReverbDecay: decay_s, "Decay", 0.35, 3.5;
        SpringReverbDrip: drip, "Drip", 0.0, 1.0;
        SpringReverbTone: tone, "Tone", 0.0, 1.0;
        SpringReverbMix: mix, "Mix", 0.0, 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use strum::IntoEnumIterator;

    #[test]
    fn every_pedal_lists_one_distinct_target_per_numeric_parameter() {
        let mut seen = HashSet::new();
        for desc in PedalDescription::iter() {
            let mut edited = desc.clone();
            for &knob in PedalKnob::for_pedal(&desc) {
                assert!(seen.insert(knob), "duplicate {knob:?}");
                assert_eq!(knob.pedal_name(), desc.name());
                assert!(!knob.label().is_empty());
                let json = serde_json::to_string(&knob).unwrap();
                assert_eq!(serde_json::from_str::<PedalKnob>(&json).unwrap(), knob);

                let default = knob.value(&desc).unwrap();
                let (min, max) = knob.range();
                assert!(min < max && (min..=max).contains(&default), "{knob:?}");
                let different = if default == min { max } else { min };
                assert!(knob.set(&mut edited, different), "{knob:?}");
            }
            // Inspect the actual persisted fields, not a second list derived
            // from the catalog. No numeric field may be missed, and commands,
            // voicing, paths, normalization and attribution must not change.
            let before = serde_json::to_value(&desc).unwrap();
            let after = serde_json::to_value(&edited).unwrap();
            let (kind, params) = before.as_object().unwrap().iter().next().unwrap();
            for (field, old) in params.as_object().unwrap() {
                // The looper's bar count is a discrete choice (free, 1, 2 or 4 bars), not a
                // rotary: a CC sweep would pass through the invalid 3.
                if (kind.as_str(), field.as_str()) == ("Looper", "bars") { continue; }
                assert_eq!(
                    old != &after[kind][field],
                    old.is_number(),
                    "{kind}.{field}"
                );
            }
        }
    }

    #[test]
    fn all_knobs_clamp_in_native_units_and_ignore_mismatches_and_noops() {
        for owner in PedalDescription::iter() {
            for &knob in PedalKnob::for_pedal(&owner) {
                let (min, max) = knob.range();
                for mut desc in PedalDescription::iter() {
                    let before = desc.clone();
                    if owner.name() != desc.name() {
                        assert_eq!(knob.value(&desc), None);
                        assert!(!knob.set(&mut desc, min));
                        assert_eq!(desc, before);
                        continue;
                    }
                    let current = knob.value(&desc).unwrap();
                    for ignored in [current, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                        assert!(!knob.set(&mut desc, ignored));
                    }
                    assert_eq!(desc, before);
                    assert_eq!(knob.set(&mut desc, f32::MIN), current != min);
                    assert_eq!(knob.value(&desc), Some(min));
                    assert!(knob.set(&mut desc, f32::MAX));
                    assert_eq!(knob.value(&desc), Some(max));
                    assert!(!knob.set(&mut desc, max));
                }
            }
        }
    }

    #[test]
    fn taps_round_but_display_precision_does_not_quantize_float_knobs() {
        let mut delay = PedalDescription::Delay(Default::default());
        let taps = PedalKnob::DelayTaps;
        assert_eq!(taps.range(), (1.0, 8.0));
        assert!(taps.set(&mut delay, 5.49));
        assert_eq!(taps.value(&delay), Some(5.0));
        assert!(!taps.set(&mut delay, 5.1));
        assert!(taps.set(&mut delay, 5.5));
        assert_eq!(taps.value(&delay), Some(6.0));
        let time = PedalKnob::DelayTime;
        assert!(time.set(&mut delay, 321.25));
        assert_eq!(time.value(&delay), Some(321.25));
    }
}
