//! Controller profiles and native-unit mappings. Only these settings are saved; bank latches,
//! clock timestamps, pressed switches and expression ramps belong to one live connection.

pub mod knob;
pub mod router;
pub mod wire;

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::shared::i18n::tr;
use crate::trf;
use knob::PedalKnob;

/// Wire numbers are zero-based; only the displayed channel and setlist slot are one-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MidiTrigger {
    ControlChange { channel: u8, controller: u8 },
    Note { channel: u8, note: u8 },
    ProgramChange { channel: u8 },
}

impl MidiTrigger {
    pub fn label(self) -> String {
        match self {
            Self::ControlChange { channel, controller } => trf!(
                "CC {controller} (ch {})",
                "CC {controller} (canal {})",
                u16::from(channel) + 1
            ),
            Self::Note { channel, note } => {
                trf!("Note {note} (ch {})", "Nota {note} (canal {})", u16::from(channel) + 1)
            }
            Self::ProgramChange { channel } => trf!(
                "Program change (ch {})",
                "Program change (canal {})",
                u16::from(channel) + 1
            ),
        }
    }

    pub fn valid(self) -> bool {
        match self {
            Self::ControlChange { channel, controller } => channel < 16 && controller < 128,
            Self::Note { channel, note } => channel < 16 && note < 128,
            Self::ProgramChange { channel } => channel < 16,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MidiAction {
    TogglePedal(usize),
    NextPreset,
    PreviousPreset,
    SetlistSlot,
    ToggleMute,
    TapTempo,
    ToggleMetronome,
    OutputVolume,
    LooperCycle,
    InputGain,
    Tempo,
    PedalKnob { slot: usize, knob: PedalKnob },
}

impl MidiAction {
    pub const GLOBAL: [Self; 10] = [
        Self::NextPreset,
        Self::PreviousPreset,
        Self::SetlistSlot,
        Self::ToggleMute,
        Self::TapTempo,
        Self::ToggleMetronome,
        Self::OutputVolume,
        Self::InputGain,
        Self::Tempo,
        Self::LooperCycle,
    ];

    pub fn label(self) -> String {
        match self {
            Self::TogglePedal(i) => trf!("Pedal #{} on/off", "Pedal #{} ligado/desligado", i.saturating_add(1)),
            Self::NextPreset => tr("Next preset", "Próximo preset").into(),
            Self::PreviousPreset => tr("Previous preset", "Preset anterior").into(),
            Self::SetlistSlot => tr(
                "Setlist slot by program number",
                "Item da setlist por número do programa",
            )
            .into(),
            Self::ToggleMute => tr("Mute / unmute", "Silenciar / reativar").into(),
            Self::TapTempo => tr("Tap tempo", "Marcar o tempo (tap)").into(),
            Self::ToggleMetronome => tr("Start / stop metronome", "Iniciar / parar metrônomo").into(),
            Self::OutputVolume => tr("Master volume (dB)", "Volume geral (dB)").into(),
            Self::InputGain => tr("Input gain (dB)", "Ganho de entrada (dB)").into(),
            Self::Tempo => tr("Tempo (BPM)", "Andamento (BPM)").into(),
            Self::LooperCycle => tr("Looper: record / play / overdub", "Looper: gravar / tocar / sobrepor").into(),
            Self::PedalKnob { slot, knob } => {
                format!("#{} {} · {}", slot.saturating_add(1), knob.pedal_name(), knob.label())
            }
        }
    }

    pub fn range(self) -> Option<(f32, f32)> {
        match self {
            Self::OutputVolume => Some((-60.0, 12.0)),
            Self::InputGain => Some((-24.0, 24.0)),
            Self::Tempo => Some((30.0, 300.0)),
            Self::PedalKnob { knob, .. } => Some(knob.range()),
            _ => None,
        }
    }

    pub fn can_hold(self) -> bool {
        matches!(self, Self::TogglePedal(_) | Self::ToggleMute | Self::ToggleMetronome)
    }

    pub fn accepts(self, trigger: MidiTrigger) -> bool {
        if self.range().is_some() {
            matches!(trigger, MidiTrigger::ControlChange { .. })
        } else if self == Self::SetlistSlot {
            matches!(trigger, MidiTrigger::ProgramChange { .. })
        } else {
            true
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwitchMode {
    #[default]
    Rising,
    AnyValue,
    Momentary,
}

impl SwitchMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rising => tr("Rising edge", "Ao pressionar"),
            Self::AnyValue => tr("Every value (latching)", "Qualquer valor (alternante)"),
            Self::Momentary => tr("Momentary (hold)", "Momentâneo (segurar)"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Curve {
    #[default]
    Linear,
    Log,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Expression {
    pub min: f32,
    pub max: f32,
    #[serde(default)]
    pub curve: Curve,
    /// Time for a complete ramp from the current value to a stationary target. Zero is immediate.
    #[serde(default)]
    pub smoothing_ms: u16,
}

impl Expression {
    pub const MAX_SMOOTHING_MS: u16 = 1000;

    pub fn for_action(action: MidiAction) -> Option<Self> {
        let (min, mut max) = action.range()?;
        if action == MidiAction::OutputVolume {
            max = 0.0; // Don't boost above unity on the first pedal sweep.
        }
        let curve = if min > 0.0 && max / min >= 100.0 {
            Curve::Log
        } else {
            Curve::Linear
        };
        Some(Self {
            min,
            max,
            curve,
            smoothing_ms: 0,
        })
    }

    fn valid(self, action: MidiAction) -> bool {
        action
            .range()
            .is_some_and(|(lo, hi)| (lo..=hi).contains(&self.min) && (lo..=hi).contains(&self.max))
            && self.smoothing_ms <= Self::MAX_SMOOTHING_MS
    }

    /// Inverted endpoints are useful for toe-down fades. Positive log ranges interpolate by
    /// ratio (e.g. 100..10,000 Hz); across zero use a 10:1 taper with well-defined endpoints.
    pub fn value(self, cc: u8) -> f32 {
        let t = f32::from(cc.min(127)) / 127.0;
        if t == 0.0 {
            return self.min;
        }
        if t == 1.0 {
            return self.max;
        }
        if self.curve == Curve::Log && self.min > 0.0 && self.max > 0.0 {
            return self.min * (self.max / self.min).powf(t);
        }
        let t = if self.curve == Curve::Log {
            (10.0_f32.powf(t) - 1.0) / 9.0
        } else {
            t
        };
        self.min + (self.max - self.min) * t
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MidiBinding {
    pub trigger: MidiTrigger,
    pub action: MidiAction,
    #[serde(default)]
    pub mode: SwitchMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<Expression>,
}

impl MidiBinding {
    pub fn new(trigger: MidiTrigger, action: MidiAction) -> Self {
        Self {
            trigger,
            action,
            mode: SwitchMode::Rising,
            expression: Expression::for_action(action),
        }
    }

    /// Old volume bindings (no expression settings in their JSON) keep their audio taper.
    pub fn expression_value(self, value: u8) -> Option<(f32, u16)> {
        if self.expression.is_none() && self.action == MidiAction::OutputVolume {
            let gain = (f32::from(value.min(127)) / 127.0).powi(2);
            return Some(((20.0 * gain.log10()).max(-60.0), 0));
        }
        let e = self.expression.or_else(|| Expression::for_action(self.action))?;
        e.valid(self.action).then(|| (e.value(value), e.smoothing_ms))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProgramAddress {
    pub channel: u8,
    pub msb: u8,
    pub lsb: u8,
    pub program: u8,
}

impl ProgramAddress {
    pub fn index(self) -> usize {
        ((usize::from(self.msb) * 128 + usize::from(self.lsb)) * 128) + usize::from(self.program)
    }

    pub fn label(self) -> String {
        trf!(
            "ch {} · bank {}:{} · PC {}",
            "canal {} · banco {}:{} · PC {}",
            u16::from(self.channel) + 1,
            self.msb,
            self.lsb,
            self.program
        )
    }

    fn valid(self) -> bool {
        self.channel < 16 && self.msb < 128 && self.lsb < 128 && self.program < 128
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramMap {
    pub address: ProgramAddress,
    /// Zero-based index into the same order used by the top-bar preset switcher.
    pub slot: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncDivision {
    #[default]
    Off,
    Quarter,
    Eighth,
    DottedEighth,
    TripletEighth,
}

impl SyncDivision {
    pub const ALL: [Self; 5] = [
        Self::Off,
        Self::Quarter,
        Self::Eighth,
        Self::DottedEighth,
        Self::TripletEighth,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => tr("Off", "Desligado"),
            Self::Quarter => tr("Quarter", "Semínima"),
            Self::Eighth => tr("Eighth", "Colcheia"),
            Self::DottedEighth => tr("Dotted eighth", "Colcheia pontuada"),
            Self::TripletEighth => tr("Triplet eighth", "Colcheia em tercina"),
        }
    }
    pub fn quarters(self) -> Option<f32> {
        match self {
            Self::Off => None,
            Self::Quarter => Some(1.0),
            Self::Eighth => Some(0.5),
            Self::DottedEighth => Some(0.75),
            Self::TripletEighth => Some(1.0 / 3.0),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MidiProfile {
    pub bindings: Vec<MidiBinding>,
    pub programs: Vec<ProgramMap>,
    pub program_fallback: bool,
    pub follow_clock: bool,
    pub sync: SyncDivision,
}

impl Default for MidiProfile {
    fn default() -> Self {
        Self {
            bindings: Vec::new(),
            programs: Vec::new(),
            program_fallback: true,
            follow_clock: false,
            sync: SyncDivision::Off,
        }
    }
}

impl MidiProfile {
    pub fn bind(&mut self, trigger: MidiTrigger, action: MidiAction) {
        if let Some(b) = self.bindings.iter_mut().find(|b| b.action == action) {
            b.trigger = trigger; // Relearning keeps the range, ramp time and switch mode.
            if matches!(trigger, MidiTrigger::ProgramChange { .. }) {
                b.mode = SwitchMode::Rising;
            }
        } else {
            self.bindings.push(MidiBinding::new(trigger, action));
        }
    }

    pub fn map_program(&mut self, address: ProgramAddress, slot: usize) {
        if let Some(m) = self.programs.iter_mut().find(|m| m.address == address) {
            m.slot = slot;
        } else {
            self.programs.push(ProgramMap { address, slot });
        }
    }

    /// Multiple destinations for a control are allowed, but the editor must make this visible.
    pub fn conflicts(&self, trigger: MidiTrigger, except: MidiAction) -> impl Iterator<Item = MidiAction> + '_ {
        self.bindings
            .iter()
            .filter(move |b| b.trigger == trigger && b.action != except)
            .map(|b| b.action)
    }

    pub const MAX_JSON_BYTES: usize = 256 * 1024;

    /// A named/versioned envelope prevents importing a preset or app settings as an empty map.
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(&ProfileFile {
            version: 1,
            midi_profile: self.clone(),
        })
        .map_err(|e| e.to_string())
    }

    pub fn from_json(json: &str) -> Result<Self, String> {
        if json.len() > Self::MAX_JSON_BYTES {
            return Err(tr("Profile exceeds 256 KiB", "O perfil excede 256 KiB").into());
        }
        let f: ProfileFile = serde_json::from_str(json).map_err(|e| e.to_string())?;
        if f.version != 1 {
            return Err(tr("Unsupported MIDI profile version", "Versão do perfil MIDI incompatível").into());
        }
        let p = f.midi_profile;
        let mut targets = HashSet::new();
        for b in &p.bindings {
            if !b.trigger.valid()
                || !b.action.accepts(b.trigger)
                || !targets.insert(b.action)
                || b.expression.is_some_and(|e| !e.valid(b.action))
                || (b.mode == SwitchMode::Momentary
                    && (!b.action.can_hold() || matches!(b.trigger, MidiTrigger::ProgramChange { .. })))
            {
                return Err(trf!(
                    "Invalid or duplicate mapping: {}",
                    "Mapeamento inválido ou duplicado: {}",
                    b.action.label()
                ));
            }
        }
        let mut addresses = HashSet::new();
        for m in &p.programs {
            if !m.address.valid() || !addresses.insert(m.address) {
                return Err(trf!(
                    "Invalid or duplicate program: {}",
                    "Programa inválido ou duplicado: {}",
                    m.address.label()
                ));
            }
        }
        Ok(p)
    }
}

#[derive(Serialize, Deserialize)]
struct ProfileFile {
    version: u32,
    midi_profile: MidiProfile,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MidiPrefs {
    pub input_port: Option<String>,
    /// Flattening retains the old `midi.bindings` location. A new device starts with these
    /// defaults; editing it forks a private profile, never edits another controller's maps.
    #[serde(flatten)]
    pub base: MidiProfile,
    pub profiles: BTreeMap<String, MidiProfile>,
}

impl MidiPrefs {
    pub fn profile(&self) -> &MidiProfile {
        self.input_port
            .as_ref()
            .and_then(|port| self.profiles.get(port))
            .unwrap_or(&self.base)
    }

    pub fn profile_mut(&mut self) -> &mut MidiProfile {
        match &self.input_port {
            None => &mut self.base,
            Some(port) => self.profiles.entry(port.clone()).or_insert_with(|| self.base.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_legacy_volume_taper_and_bindings_survive_a_device_profile_roundtrip() {
        let json = r#"{"input_port":"Board A","bindings":[{"trigger":{"ControlChange":{"channel":3,"controller":12}},"action":"OutputVolume"}]}"#;
        let mut prefs: MidiPrefs = serde_json::from_str(json).unwrap();
        let old = prefs.profile().bindings[0];
        assert_eq!(old.mode, SwitchMode::Rising);
        assert_eq!(old.expression_value(0), Some((-60.0, 0)));
        assert!((old.expression_value(64).unwrap().0 + 11.90).abs() < 0.02);
        let addr = ProgramAddress {
            msb: 1,
            lsb: 2,
            program: 3,
            ..Default::default()
        };
        prefs.profile_mut().map_program(addr, 4);
        prefs.profile_mut().map_program(addr, 5);
        prefs.input_port = Some("Board B".into());
        assert!(prefs.profile().programs.is_empty());
        assert_eq!(prefs.profile().bindings, [old]);
        prefs
            .profile_mut()
            .bind(MidiTrigger::Note { channel: 0, note: 45 }, MidiAction::TapTempo);
        prefs.input_port = Some("Board A".into());
        assert_eq!(prefs.profile().bindings, [old]);
        assert_eq!(prefs.profile().programs, [ProgramMap { address: addr, slot: 5 }]);
        assert_eq!(
            prefs,
            serde_json::from_str(&serde_json::to_string(&prefs).unwrap()).unwrap()
        );
    }

    #[test]
    fn midi_expression_supports_reversed_endpoints_log_frequency_and_zero_crossings() {
        let mut e = Expression {
            min: 2000.0,
            max: 20.0,
            curve: Curve::Log,
            smoothing_ms: 25,
        };
        assert_eq!((e.value(0), e.value(127)), (2000.0, 20.0));
        assert!((e.value(63) - 200.0).abs() < 4.0);
        e.min = -12.0;
        for cc in 0..127 {
            assert!(e.value(cc).is_finite() && e.value(cc) < e.value(cc + 1));
        }
        e.curve = Curve::Linear;
        assert_eq!(e.value(64), e.min + (e.max - e.min) * 64.0 / 127.0);
    }

    #[test]
    fn midi_profile_import_is_portable_versioned_and_rejects_invalid_ranges_or_addresses() {
        let mut p = MidiProfile::default();
        let cc = MidiTrigger::ControlChange {
            channel: 1,
            controller: 7,
        };
        p.bind(cc, MidiAction::OutputVolume);
        p.bind(cc, MidiAction::ToggleMute);
        p.map_program(ProgramAddress::default(), 3);
        let json = p.to_json().unwrap();
        assert_eq!(p, MidiProfile::from_json(&json).unwrap());
        assert_eq!(
            p.conflicts(cc, MidiAction::ToggleMute).collect::<Vec<_>>(),
            [MidiAction::OutputVolume]
        );
        for bad in [
            "{}",
            "null",
            &json.replace("\"version\": 1", "\"version\": 2"),
            &json.replace("-60.0", "-600.0"),
            &json.replace("\"msb\": 0", "\"msb\": 128"),
        ] {
            assert!(MidiProfile::from_json(bad).is_err(), "{bad}");
        }
        p.programs.push(p.programs[0]);
        assert!(MidiProfile::from_json(&p.to_json().unwrap()).is_err());
    }
}
