//! The opening guitar rig in a Guitar Pro track. RSE plug-ins and speaker IRs aren't
//! available to the app: these are editable approximations using our own DSP, not
//! a copy of Guitar Pro's audio engine. Never interpret a tab string as a file path.

mod gpif;

use crate::shared::pedals::*;

/// One nonempty slot, in signal order. Keep unsupported names and bypassed pedals
/// so the player can inspect exactly what was (and wasn't) brought over.
#[derive(Clone, Debug)]
pub struct Slot {
    pub name: String,
    pub enabled: bool,
    pub pedal: Option<PedalDescription>,
}

#[derive(Clone, Debug)]
pub enum Issue {
    MissingSound(String),
    Unreadable,
    TooManySlots,
}

#[derive(Clone, Debug, Default)]
pub struct FileTone {
    pub sound: String,
    pub slots: Vec<Slot>,
    pub issue: Option<Issue>,
}

impl FileTone {
    /// Don't displace a useful fallback with an empty board, all-bypassed gear,
    /// or a chain that could not be read safely.
    pub fn has_active_pedals(&self) -> bool {
        self.issue.is_none() && self.slots.iter().any(|s| s.enabled && s.pedal.is_some())
    }

    /// Offer a dry template only if the author bypassed *every* slot and
    /// there's something to edit. An active unknown model isn't a dry rig.
    pub fn is_bypassed_rig(&self) -> bool {
        self.issue.is_none()
            && self.slots.iter().all(|s| !s.enabled)
            && self.slots.iter().any(|s| s.pedal.is_some())
    }

    /// The primary suggestion. A dry template must not displace the GM guess.
    pub fn chain(&self) -> Option<Vec<PedalInstance>> {
        self.has_active_pedals().then(|| self.mapped_slots())
    }

    /// Only for the explicit “Use bypassed board” action in rig details.
    pub fn bypassed_chain(&self) -> Option<Vec<PedalInstance>> {
        self.is_bypassed_rig().then(|| self.mapped_slots())
    }

    fn mapped_slots(&self) -> Vec<PedalInstance> {
        self.slots
            .iter()
            .filter_map(|s| {
                Some(PedalInstance {
                    enabled: s.enabled,
                    description: s.pedal.clone()?,
                })
            })
            .collect()
    }
}

/// The selected sound's real MIDI program (also useful for the GM fallback),
/// and optional amp settings. Positional, like the GPIF-to-Song conversion.
#[derive(Clone, Default)]
pub(super) struct TrackSound {
    pub program: Option<u8>,
    pub tone: Option<FileTone>,
}

pub(super) fn track_sounds(xml: &str, n_tracks: usize) -> Vec<TrackSound> {
    match gpif::opening_sounds(xml) {
        Ok(sounds) if sounds.len() == n_tracks => sounds.into_iter().map(map_sound).collect(),
        // Reading effects is optional: never hide the notes because a newer
        // writer used a shape we don't understand, or attach tones to wrong IDs.
        _ => vec![
            TrackSound {
                program: None,
                tone: Some(FileTone {
                    issue: Some(Issue::Unreadable),
                    ..Default::default()
                }),
            };
            n_tracks
        ],
    }
}

fn map_sound(sound: gpif::OpeningSound) -> TrackSound {
    // Real rails have a handful of slots. Don't instantiate an unbounded
    // number of delay lines in the live callback at a file author's request.
    const MAX_SLOTS: usize = 16;
    let issue = sound
        .missing_sound
        .map(Issue::MissingSound)
        .or_else(|| (sound.effects.len() > MAX_SLOTS).then_some(Issue::TooManySlots));
    let tone = (issue.is_some() || !sound.effects.is_empty()).then(|| FileTone {
        sound: sound.label,
        issue,
        slots: sound
            .effects
            .into_iter()
            .take(MAX_SLOTS)
            .map(|gear| Slot {
                pedal: map_gear(&gear.id, &Knobs::parse(&gear.parameters)),
                name: gear.id.chars().take(128).collect(),
                enabled: !gear.bypassed,
            })
            .collect(),
    });
    TrackSound {
        program: sound.program,
        tone,
    }
}

/// GPIF uses a space-separated vector of normalized knob positions, NOT
/// percentages, dB or Hz. A missing/invalid position uses that knob's default;
/// skipping a bad token must not shift every subsequent knob one place left.
struct Knobs([Option<f32>; 16]);

impl Knobs {
    fn parse(text: &str) -> Self {
        let mut values = [None; 16];
        for (v, token) in values.iter_mut().zip(text.split_whitespace()) {
            *v = token
                .parse::<f32>()
                .ok()
                .filter(|n| n.is_finite())
                .map(|n| n.clamp(0.0, 1.0));
        }
        Self(values)
    }

    fn at(&self, i: usize, default: f32) -> f32 {
        self.0[i].unwrap_or(default)
    }

    /// Center-detent tone controls: noon is neutral, not a 50% boost.
    fn tone(&self, i: usize) -> f32 {
        (self.at(i, 0.5) - 0.5) * 16.0
    }
}

/// Model layouts differ: the channel-select stacks put a switch before gain;
/// the bass stack has switches before its EQ. Ignore switches, master volume
/// and unmodelled knobs rather than applying them as huge gains. Gain spans
/// our UI range, with noon close to our clean / crunch / lead factory presets.
fn amp(k: &Knobs, voicing: AmpVoicing, gain: usize, eq_start: usize) -> PedalDescription {
    let (lo, span) = match voicing {
        AmpVoicing::Clean => (0.25, 1.5),
        AmpVoicing::Crunch => (0.4, 2.8),
        AmpVoicing::Lead => (1.0, 4.0),
    };
    PedalDescription::Amp(AmpParams {
        voicing,
        gain: lo + span * k.at(gain, 0.5),
        bass: k.tone(eq_start),
        mid: k.tone(eq_start + 1),
        treble: k.tone(eq_start + 2),
    })
}

fn drive(k: &Knobs, max_drive: f32, mix: f32) -> PedalDescription {
    PedalDescription::Distortion(DistortionParams {
        drive: max_drive * k.at(0, 0.5),
        tone: k.at(1, 0.5),
        level: 1.3 * k.at(2, 0.65),
        mix,
        bias: 0.0,
    })
}

/// Seven graphic bands (last control is level), or ten after three header
/// controls. Average **bands**, leaving master level out of the three shelves.
fn graphic_eq(k: &Knobs, first: usize, bands: usize) -> PedalDescription {
    let band = |start: usize, end: usize| {
        (start..end)
            .map(|i| (k.at(first + i, 0.5) - 0.5) * 24.0)
            .sum::<f32>()
            / (end - start) as f32
    };
    let (a, b) = if bands == 10 { (3, 7) } else { (2, 5) };
    PedalDescription::Eq(EqParams {
        low_gain_db: band(0, a),
        mid_gain_db: band(a, b),
        high_gain_db: band(b, bands),
    })
}

/// Prefer exact model/alias matches, ignoring a GP model prefix (e.g. `A06_`),
/// punctuation and case. Do not mistake a sound's title, bank, or an unknown
/// plug-in that happens to contain 'amp' for actual gear. Parameters are
/// approximate: RSE knob tapers, multi-band EQ and proprietary cabinets differ.
fn map_gear(id: &str, k: &Knobs) -> Option<PedalDescription> {
    use AmpVoicing::{Clean, Crunch, Lead};
    use PedalDescription as P;
    if id.len() > 128 {
        return None;
    }
    let model = id
        .split_once('_')
        .filter(|(prefix, _)| {
            let b = prefix.as_bytes();
            b.len() == 3 && b[0].is_ascii_alphabetic() && b[1..].iter().all(u8::is_ascii_digit)
        })
        .map_or(id, |(_, model)| model);
    let key: String = model
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    Some(match key.as_str() {
        "comboamericanclean" | "fendertwin" | "fendertwinreverb" | "twinreverb"
        | "americanclean" => amp(k, Clean, 0, 1),
        "stackclassic" => amp(k, Clean, 0, 3), // GP's classic bass stack
        "combotop30" | "voxac30" | "ac30" => amp(k, Crunch, 0, 1),
        "stackbritishvintage" => amp(k, Crunch, 0, 2),
        "stackbritishstack" => amp(k, Crunch, 1, 2),
        "marshalljcm" | "marshalljcm800" | "marshalljcm900" | "jcm800" | "jcm900"
        | "marshallplexi" | "plexi" => amp(k, Crunch, 0, 1),
        "stackrecti" | "stackmodern" | "stackoverloud" | "comboeddie" => amp(k, Lead, 1, 2),
        "mesa"
        | "mesaboogie"
        | "mesadualrectifier"
        | "mesaboogiedualrectifier"
        | "dualrectifier"
        | "rectifier" => amp(k, Lead, 0, 1),
        // Cabinet requires a real IR in our Cabinet pedal. Approximate only
        // its speaker roll-off with Low Pass (visible as such in the report).
        "cabinet1x12" | "cabinet112" | "cab1x12" | "1x12" => {
            P::LowPass(LowPassParams { frequency: 6500.0 })
        }
        "cabinet2x12" | "cabinet212" | "cab2x12" | "2x12" => {
            P::LowPass(LowPassParams { frequency: 5600.0 })
        }
        "cabinet4x12" | "cabinet412" | "cab4x12" | "4x12" | "marshall1960" => {
            P::LowPass(LowPassParams { frequency: 4800.0 })
        }
        "overdrivescreamer"
        | "tubescreamer"
        | "ibaneztubescreamer"
        | "ts9"
        | "ts808"
        | "overdriveblues"
        | "overdrivepreamp"
        | "overdriveboverdrive"
        | "overdrive" => drive(k, 6.0, 0.8),
        "distortiongrunge" | "distortiondistoplus" | "distortion" | "fuzzmachine" | "fuzz" => {
            drive(k, 10.0, 1.0)
        }
        "eqgeq" | "eqbeq" => graphic_eq(k, 0, 7),
        "graphiceq10band" => graphic_eq(k, 3, 10),
        "chorusensemble" | "modulationdigitalchorus" | "chorus" => P::Chorus(ChorusParams {
            rate_hz: 0.1 * 40.0_f32.powf(k.at(0, 0.6)),
            depth_ms: 12.0 * k.at(1, 0.4),
            mix: k.at(2, 0.4),
            ..Default::default()
        }),
        "delaytapedelay" | "tapedelay" | "digitaldelay" | "analogdelay" | "delay" => {
            P::Delay(DelayParams {
                delay_ms: 20.0 + 980.0 * k.at(0, 0.32),
                feedback: 0.85 * k.at(1, 0.4),
                mix: k.at(2, 0.3),
                damping: k.at(3, 0.3).min(0.95),
                taps: 1,
                ..Default::default()
            })
        }
        "reverbspring" | "springreverb" | "reverb" => P::Reverb(ReverbParams {
            room_size: 0.2 + 0.74 * k.at(0, 0.4),
            mix: k.at(1, 0.2),
            damping: k.at(2, 0.3).min(0.95),
        }),
        "studioreverbhallconcerthall"
        | "studioreverbroomstudioa"
        | "studioreverbroomambience"
        | "studioreverbplatepercussive" => P::Reverb(ReverbParams {
            // These studio slots include a level ahead of the mix/decay knobs.
            room_size: 0.25 + 0.69 * k.at(2, 0.5),
            mix: k.at(1, 0.22),
            damping: k.at(3, 0.4).min(0.95),
        }),
        // Classic Dynamics has three normalized controls rather than the
        // Analog model's eight. Approximate amount/threshold and ratio;
        // the third is a bounded output trim (unity at noon). Keep envelope
        // times at our compressor's defaults, not imaginary fourth knobs.
        "dynamicclassicdynamic" => P::Compressor(CompressorParams {
            threshold: 0.05 + 0.65 * k.at(0, 0.35),
            ratio: 1.0 + 9.0 * k.at(1, 0.33),
            makeup_gain: 10.0_f32.powf((k.at(2, 0.5) - 0.5) * 0.6), // -6 .. +6 dB
            ..Default::default()
        }),
        "dynamicanalogdynamic" | "compressor" => P::Compressor(CompressorParams {
            threshold: 0.05 + 0.65 * k.at(0, 0.35),
            ratio: 1.0 + 9.0 * k.at(1, 0.33),
            attack_ms: 1.0 + 29.0 * k.at(2, 0.15),
            release_ms: 20.0 + 280.0 * k.at(3, 0.3),
            makeup_gain: 1.0,
        }),
        "wahgwah" | "wah" | "wahwah" => P::WahWah(WahWahParams {
            frequency: 350.0 * 8.0_f32.powf(k.at(0, 0.5)),
            mix: k.at(1, 1.0),
            lfo_depth: 0.0,
            ..Default::default()
        }),
        "flanger" => P::Flanger(FlangerParams {
            delay_rate: 0.1 + 3.9 * k.at(0, 0.25),
            delay_range: 8.0 * k.at(1, 0.4),
            gain: k.at(2, 0.5),
        }),
        "phaser" => P::Phaser(PhaserParams {
            rate_hz: 0.1 + 3.9 * k.at(0, 0.25),
            depth: k.at(1, 0.6),
            mix: k.at(2, 0.5),
            ..Default::default()
        }),
        "tremolo" => P::Tremolo(TremoloParams {
            rate_hz: 0.5 + 9.5 * k.at(0, 0.5),
            depth: k.at(1, 0.5),
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
