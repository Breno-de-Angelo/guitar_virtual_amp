use serde::{Deserialize, Serialize};
use strum_macros::EnumIter;

use crate::shared::i18n::tr;

mod parametric;
pub use parametric::{EqBandParams, ParametricEqParams};
mod analog;
pub use analog::{EnvelopeFilterParams, FuzzParams, HarmonicTremoloParams, SpringReverbParams, TapeEchoParams};

#[derive(Clone, Debug, PartialEq, EnumIter, Serialize, Deserialize)]
pub enum PedalDescription {
    Amp(AmpParams),
    Delay(DelayParams),
    Reverb(ReverbParams),
    LowPass(LowPassParams),
    Flanger(FlangerParams),
    WahWah(WahWahParams),
    Distortion(DistortionParams),
    NoiseGate(NoiseGateParams),
    Compressor(CompressorParams),
    Tremolo(TremoloParams),
    Chorus(ChorusParams),
    Eq(EqParams),
    Phaser(PhaserParams),
    Octaver(OctaverParams),
    PitchShift(PitchShifterParams),
    Looper(LooperParams),
    Cabinet(CabinetParams),
    Nam(NamParams),
    EnvelopeFilter(EnvelopeFilterParams),
    TapeEcho(TapeEchoParams),
    Fuzz(FuzzParams),
    HarmonicTremolo(HarmonicTremoloParams),
    SpringReverb(SpringReverbParams),
    ParametricEq(ParametricEqParams),
}

/// One entry in a pedal chain: a [`PedalDescription`] plus whether it's
/// currently bypassed. Bypassing keeps the pedal in the chain (and, once
/// rebuilt, its instance in memory) without removing it -- matching the real
/// pedalboard workflow of stomping a footswitch instead of unplugging a pedal.
///
/// Serialized with `#[serde(flatten)]` on `description` so existing preset
/// JSON files (which serialize a bare `PedalDescription`, e.g. `{"Amp": {...}}`)
/// still deserialize: `enabled` defaults to `true` when absent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PedalInstance {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(flatten)]
    pub description: PedalDescription,
}

fn default_enabled() -> bool {
    true
}

impl PedalInstance {
    pub fn new(description: PedalDescription) -> Self {
        Self {
            enabled: true,
            description,
        }
    }
}

impl From<PedalDescription> for PedalInstance {
    fn from(description: PedalDescription) -> Self {
        Self::new(description)
    }
}

impl PedalDescription {
    pub fn name(&self) -> &'static str {
        match self {
            PedalDescription::Amp(_) => "Amp",
            PedalDescription::Delay(_) => "Delay",
            PedalDescription::Reverb(_) => "Reverb",
            PedalDescription::LowPass(_) => "Low Pass",
            PedalDescription::Flanger(_) => "Flanger",
            PedalDescription::WahWah(_) => "WahWah",
            PedalDescription::Distortion(_) => "Distortion",
            PedalDescription::NoiseGate(_) => "Noise Gate",
            PedalDescription::Compressor(_) => "Compressor",
            PedalDescription::Tremolo(_) => "Tremolo",
            PedalDescription::Chorus(_) => "Chorus",
            PedalDescription::Eq(_) => "EQ",
            PedalDescription::Phaser(_) => "Phaser",
            PedalDescription::Octaver(_) => "Octaver",
            PedalDescription::PitchShift(_) => "Pitch Shifter",
            PedalDescription::Looper(_) => "Looper",
            PedalDescription::Cabinet(_) => "Cabinet",
            PedalDescription::Nam(_) => "NAM Model",
            PedalDescription::EnvelopeFilter(_) => "Envelope Filter",
            PedalDescription::TapeEcho(_) => "Tape Echo",
            PedalDescription::Fuzz(_) => "Fuzz",
            PedalDescription::HarmonicTremolo(_) => "Harmonic Tremolo",
            PedalDescription::SpringReverb(_) => "Spring Reverb",
            PedalDescription::ParametricEq(_) => "Parametric EQ",
        }
    }

    /// What kind of effect this is, for grouping the "add pedal" menu and
    /// coloring pedal cards.
    pub fn category(&self) -> PedalCategory {
        match self {
            PedalDescription::Compressor(_) | PedalDescription::NoiseGate(_) => PedalCategory::Dynamics,
            PedalDescription::Distortion(_) => PedalCategory::Drive,
            PedalDescription::Amp(_) | PedalDescription::Nam(_) | PedalDescription::Cabinet(_) => {
                PedalCategory::Amp
            }
            PedalDescription::Eq(_) | PedalDescription::LowPass(_) | PedalDescription::WahWah(_) => {
                PedalCategory::Filter
            }
            PedalDescription::Chorus(_)
            | PedalDescription::Flanger(_)
            | PedalDescription::Phaser(_)
            | PedalDescription::Tremolo(_) => PedalCategory::Modulation,
            PedalDescription::Octaver(_) | PedalDescription::PitchShift(_) => PedalCategory::Pitch,
            PedalDescription::Delay(_) | PedalDescription::Reverb(_) => PedalCategory::Time,
            PedalDescription::Looper(_) => PedalCategory::Utility,
            PedalDescription::EnvelopeFilter(_) | PedalDescription::ParametricEq(_) => PedalCategory::Filter,
            PedalDescription::TapeEcho(_) | PedalDescription::SpringReverb(_) => PedalCategory::Time,
            PedalDescription::Fuzz(_) => PedalCategory::Drive,
            PedalDescription::HarmonicTremolo(_) => PedalCategory::Modulation,
        }
    }

    /// One line describing the effect, shown in the "add pedal" menu.
    pub fn blurb(&self) -> &'static str {
        match self {
            PedalDescription::Amp(_) => tr(
                "Preamp with Clean/Crunch/Lead voicings and a tone stack",
                "Pré-amp com voicings Clean/Crunch/Lead e equalização",
            ),
            PedalDescription::Delay(_) => tr(
                "Echoes with feedback, several taps and damping",
                "Ecos com feedback, várias repetições e amortecimento",
            ),
            PedalDescription::SpringReverb(_) => tr(
                "A two-spring tank: turn up Drip for a falling splash on muted picks",
                "Tanque de duas molas: aumente o Drip para ouvir o som metálico nas palhetadas abafadas",
            ),
            PedalDescription::Reverb(_) => tr("Room ambience", "Ambiência de sala"),
            PedalDescription::LowPass(_) => tr("Cuts the highs above a frequency", "Corta os agudos acima de uma frequência"),
            PedalDescription::Flanger(_) => tr(
                "Jet-like sweep from a short modulated delay",
                "Efeito de jato de um delay curto modulado",
            ),
            PedalDescription::WahWah(_) => tr(
                "Resonant filter swept by an LFO (auto-wah)",
                "Filtro ressonante varrido por um LFO (auto-wah)",
            ),
            PedalDescription::Distortion(_) => tr(
                "Overdrive / distortion with tone and bias",
                "Overdrive / distorção com tone e bias",
            ),
            PedalDescription::NoiseGate(_) => tr("Silences hum and hiss between notes", "Silencia ruído e chiado entre as notas"),
            PedalDescription::Compressor(_) => tr("Evens out the dynamics, adds sustain", "Equilibra a dinâmica e dá sustain"),
            PedalDescription::Tremolo(_) => tr("Pulsing volume", "Volume pulsante"),
            PedalDescription::Chorus(_) => tr(
                "Thickens the sound with a detuned copy",
                "Encorpa o som com uma cópia desafinada",
            ),
            PedalDescription::Eq(_) => tr("Three-band equalizer", "Equalizador de três bandas"),
            PedalDescription::ParametricEq(_) => tr("Cut a resonance or boost presence with two sweepable bells", "Corte uma ressonância ou realce a presença com duas bandas ajustáveis"),
            PedalDescription::Phaser(_) => tr(
                "Swirling notches from all-pass filters",
                "Ondulação de filtros passa-tudo",
            ),
            PedalDescription::Octaver(_) => tr("Adds the octave below", "Adiciona a oitava abaixo"),
            PedalDescription::PitchShift(_) => tr(
                "Shifts the pitch up or down by semitones",
                "Sobe ou desce o tom em semitons",
            ),
            PedalDescription::Looper(_) => tr(
                "Records a loop and plays along with it",
                "Grava um loop para você tocar junto",
            ),
            PedalDescription::Cabinet(_) => tr(
                "Speaker cabinet from an impulse response (.wav)",
                "Gabinete de alto-falante a partir de uma resposta ao impulso (.wav)",
            ),
            PedalDescription::EnvelopeFilter(_) => tr(
                "Touch wah: pick harder to open the filter, then let it fall back",
                "Wah sensível ao toque: palhete com mais força para abrir o filtro",
            ),
            PedalDescription::Fuzz(_) => tr(
                "Two clipping stages for long sustain; Bias changes the bite of the note",
                "Dois estágios de saturação prolongam a nota; Bias muda a aspereza do som",
            ),
            PedalDescription::HarmonicTremolo(_) => tr(
                "Bass and treble take turns pulsing around the Split frequency",
                "Graves e agudos pulsam alternadamente, separados pela frequência de Split",
            ),
            PedalDescription::TapeEcho(_) => tr(
                "Tape repeats that darken and wobble; turn up Drive for softer peaks",
                "Ecos de fita que escurecem e oscilam; aumente o Drive para suavizar os picos",
            ),
            PedalDescription::Nam(_) => tr(
                "Neural Amp Modeler capture (.nam) of a real amp or pedal",
                "Captura do Neural Amp Modeler (.nam) de um amp ou pedal real",
            ),
        }
    }
}

/// Effect families, in signal-chain order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, strum_macros::EnumIter)]
pub enum PedalCategory {
    Dynamics,
    Filter,
    Drive,
    Amp,
    Modulation,
    Pitch,
    Time,
    Utility,
}

impl PedalCategory {
    pub fn label(self) -> &'static str {
        match self {
            PedalCategory::Dynamics => tr("Dynamics", "Dinâmica"),
            PedalCategory::Filter => tr("Filter & EQ", "Filtro e EQ"),
            PedalCategory::Drive => "Drive",
            PedalCategory::Amp => tr("Amp & Cabinet", "Amp e gabinete"),
            PedalCategory::Modulation => tr("Modulation", "Modulação"),
            PedalCategory::Pitch => "Pitch",
            PedalCategory::Time => tr("Delay & Reverb", "Delay e reverb"),
            PedalCategory::Utility => "Looper",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReverbParams {
    pub room_size: f32, // Feedback / duração do reverb (0.0 a 0.99)
    pub mix: f32,       // 0.0 = só dry, 1.0 = só wet
    pub damping: f32,   // Decaimento das altas frequências (0.0 a 0.99)
}

impl Default for ReverbParams {
    fn default() -> Self {
        Self {
            room_size: 0.5,
            mix: 0.3,
            damping: 0.3,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AmpVoicing {
    Clean,
    Crunch,
    Lead,
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AmpParams {
    pub gain: f32,
    #[serde(default = "default_amp_voicing")]
    pub voicing: AmpVoicing,
    #[serde(default = "default_amp_bass")]
    pub bass: f32,
    #[serde(default = "default_amp_mid")]
    pub mid: f32,
    #[serde(default = "default_amp_treble")]
    pub treble: f32,
}

fn default_amp_voicing() -> AmpVoicing {
    AmpVoicing::Clean
}

fn default_amp_bass() -> f32 {
    0.0
}

fn default_amp_mid() -> f32 {
    0.0
}

fn default_amp_treble() -> f32 {
    0.0
}

impl Default for AmpParams {
    fn default() -> Self {
        Self {
            gain: 1.0,
            voicing: default_amp_voicing(),
            bass: default_amp_bass(),
            mid: default_amp_mid(),
            treble: default_amp_treble(),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LowPassParams {
    pub frequency: f32,
}

impl Default for LowPassParams {
    fn default() -> Self {
        Self { frequency: 8000.0 }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DelayParams {
    pub delay_ms: f32, // tempo do delay principal em ms
    pub feedback: f32, // quanto do sinal volta ao buffer (0.0 a 0.99)
    pub gain: f32,     // volume do delay na saída (0.0 a 1.0)
    pub mix: f32,      // wet/dry mix (0.0 dry, 1.0 wet)
    pub taps: usize,   // número de ecos (taps)
    pub damping: f32,  // filtro passa-baixa no feedback (0.0 a 1.0)
}

impl Default for DelayParams {
    fn default() -> Self {
        Self {
            delay_ms: 500.0,
            feedback: 0.5,
            gain: 0.8,
            mix: 0.5,
            taps: 4,
            damping: 0.3,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FlangerParams {
    pub delay_range: f32,
    pub delay_rate: f32,
    pub gain: f32,
}

impl Default for FlangerParams {
    fn default() -> Self {
        Self {
            delay_range: 2.0,
            delay_rate: 0.5,
            gain: 0.5,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WahWahParams {
    pub frequency: f32,    // Center frequency of the wah filter (Hz)
    pub resonance: f32,    // Q factor / resonance (0.1 to 10.0)
    pub mix: f32,          // Wet/dry mix (0.0 dry, 1.0 wet)
    pub lfo_rate: f32,     // LFO rate for auto-wah (Hz)
    pub lfo_depth: f32,    // LFO depth (0.0 to 1.0)
}

impl Default for WahWahParams {
    fn default() -> Self {
        Self {
            frequency: 1000.0,
            resonance: 2.0,
            mix: 0.5,
            lfo_rate: 2.0,
            lfo_depth: 0.5,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DistortionParams {
    pub drive: f32,        // Amount of distortion/saturation (0.0 to 10.0)
    pub tone: f32,         // Tone control - high frequency rolloff (0.0 to 1.0)
    pub level: f32,        // Output level (0.0 to 2.0)
    pub mix: f32,          // Wet/dry mix (0.0 dry, 1.0 wet)
    pub bias: f32,         // DC bias offset (-1.0 to 1.0)
}

impl Default for DistortionParams {
    fn default() -> Self {
        Self {
            drive: 3.0,
            tone: 0.5,
            level: 0.8,
            mix: 0.7,
            bias: 0.0,
        }
    }
}

pub use crate::backend::pedals::pedal::{LooperIssue, LooperSession, LooperStatus};

/// A base take plus at most three independent overdubs, in punch order.
pub const LOOPER_LAYERS: usize = 4;
pub const LOOPER_MAX_SECONDS: u32 = 60;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LooperCommand {
    #[default]
    Idle,
    /// Capture always runs forwards at the live rate; speed/direction apply on playback.
    /// Begin a replacement base take, never append to a previous recording.
    Record,
    /// Monitor live input plus the sealed layers.
    Play,
    /// Punch a new layer at the playhead (normal speed, forward only).
    Overdub,
    Stop,
    Clear,
}

/// Persist preferences, not sample data, pending edits or metronome snapshots.
/// An unprepared description is cheap to construct, clone and deserialize.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LooperParams {
    /// Free recording limit. Fixed bars override this preference, not the 60 s physical limit.
    pub max_loop_seconds: f32,
    /// Read old presets, but never save a pending transport action in a new one.
    #[serde(skip_serializing)]
    pub command: LooperCommand,
    /// First-take length: 0 = free, or exactly 1, 2 or 4 whole bars.
    pub bars: u8,
    /// Arm fixed-length first takes on the metronome's next beat one.
    #[serde(default)]
    pub next_bar: bool,
    pub half_speed: bool,
    pub reverse: bool,
    /// Linear playback gains, 0 (mute) through 2; 1 is unity.
    pub levels: [f32; LOOPER_LAYERS],
    /// Drop or restore a single layer without losing its independent gain.
    pub muted: [bool; LOOPER_LAYERS],
    #[serde(skip)]
    pub session: Option<LooperSession>,
    /// The previous audible bank while a larger replacement waits for beat one.
    #[doc(hidden)]
    #[serde(skip)]
    pub take_session: Option<LooperSession>,
    #[doc(hidden)]
    #[serde(skip)]
    pub timing: (u32, f32, u32), // actual stream Hz, metronome BPM and beats/bar
    #[doc(hidden)]
    #[serde(skip)]
    pub transport_id: u64,
    #[doc(hidden)]
    #[serde(skip)]
    pub edit: (u64, bool), // edge id, true = redo
}

// Preset dirty state and board edit history compare *settings*. Recording,
// editing a layer and attaching its sample bank are not preset edits.
impl PartialEq for LooperParams {
    fn eq(&self, other: &Self) -> bool {
        self.max_loop_seconds == other.max_loop_seconds && self.bars == other.bars && self.next_bar == other.next_bar
            && self.reverse == other.reverse && self.half_speed == other.half_speed
            && self.levels == other.levels && self.muted == other.muted
    }
}

fn next_loop_action() -> u64 {
    // Board undo or an A/B snapshot can bring back old params. A fresh button
    // press must always be newer than those, even after restoring a snapshot.
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Default for LooperParams {
    fn default() -> Self {
        Self {
            max_loop_seconds: 30.0,
            command: LooperCommand::Idle,
            bars: 0,
            next_bar: false,
            half_speed: false,
            reverse: false,
            levels: [1.0; LOOPER_LAYERS],
            muted: [false; LOOPER_LAYERS],
            session: None,
            take_session: None,
            timing: (crate::shared::config::GLOBAL_CONFIG.sample_rate as u32, 120.0, 4),
            transport_id: 0,
            edit: (0, false),
        }
    }
}

impl LooperParams {
    /// Read current sample rate, BPM and meter when the next take is armed.
    /// Ordinary edits reuse the session. Duplicates must clear both bank handles.
    pub fn prepare_live(&mut self, sample_rate: u32, bpm: f32, beats_per_bar: u32) -> Result<(), &'static str> {
        LooperSession::prepare(self, sample_rate, bpm, beats_per_bar)?;
        self.take_session = self.session.clone();
        Ok(())
    }

    /// The bank which actually owns the audible take, including a larger
    /// replacement that has just punched in (before the next UI edit).
    pub fn current_session(&self) -> Option<&LooperSession> {
        match &self.session {
            Some(next) if next.punched() => Some(next),
            _ => self.take_session.as_ref(),
        }
    }

    /// Arm a first take on the UI thread. Only allocate what this take could
    /// actually use; an idle pedal or a preset in the browser needs no bank.
    pub fn arm_take(&mut self, rate: u32, bpm: f32, beats: u32) -> Result<(), &'static str> {
        let old = self.current_session().cloned();
        LooperSession::arm(self, rate, bpm, beats)?;
        self.take_session = if self.next_bar && self.bars > 0 { old.or_else(|| self.session.clone()) } else { self.session.clone() };
        Ok(())
    }

    /// Also works for repeated requests for the same command, e.g. Record after
    /// the previous first take automatically entered Play. Resending params alone is inert.
    pub fn press_transport(&mut self, command: LooperCommand) -> Result<(), &'static str> {
        if command == LooperCommand::Record {
            let (rate, bpm, beats) = self.timing;
            self.arm_take(rate, bpm, beats)?;
        }
        self.set_transport(command);
        Ok(())
    }

    pub fn set_transport(&mut self, command: LooperCommand) {
        if command != LooperCommand::Record {
            let current = self.current_session().cloned();
            self.session = current.clone();
            self.take_session = current;
        }
        self.command = command;
        if command == LooperCommand::Record { self.edit = (0, false); }
        self.transport_id = next_loop_action();
    }

    pub fn undo(&mut self) {
        self.edit = (next_loop_action(), false);
    }

    pub fn redo(&mut self) {
        self.edit = (next_loop_action(), true);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CabinetParams {
    /// Path to a `.wav` impulse response file, loaded (and re-loaded on every
    /// chain rebuild) by the `Cabinet` pedal's constructor. `None` means no IR
    /// is loaded, in which case the pedal passes audio through unchanged.
    pub ir_path: Option<String>,
    /// Wet/dry mix (0.0 dry/bypassed tone, 1.0 fully cabinet-voiced).
    pub mix: f32,
    /// Set when the IR was downloaded from TONE3000, so the pedal can show
    /// its creator and license. `None` for files the user loaded by hand.
    #[serde(default)]
    pub source: Option<Tone3000Source>,
}

impl Default for CabinetParams {
    fn default() -> Self {
        Self {
            ir_path: None,
            mix: 1.0,
            source: None,
        }
    }
}

/// Where a downloaded model or IR came from on TONE3000. Stored in the pedal
/// params (and therefore in presets) so attribution and license travel with
/// the file, and so a preset opened on another machine can fetch the same
/// tone again through the TONE3000 "load tone" flow.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tone3000Source {
    pub tone_id: u64,
    pub model_id: u64,
    pub tone_title: String,
    pub model_name: String,
    /// Creator's display name (or username when they have none).
    pub creator: String,
    pub creator_username: String,
    /// Gear type as TONE3000 reports it, e.g. `amp`, `amp-cab`, `pedal`.
    pub gear: String,
    /// Tone format, `nam` or `ir`.
    pub format: String,
    /// License chosen by the creator, e.g. `t3k`, `cc-by`.
    pub license: String,
    pub tone_url: String,
    #[serde(default)]
    pub image_url: Option<String>,
}

/// Neural Amp Modeler capture (`.nam`): an amp, pedal or full rig modeled by
/// a neural network. See `backend::pedals::nam`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NamParams {
    /// Path to the `.nam` file. `None` passes audio through unchanged.
    pub model_path: Option<String>,
    /// Gain applied before the model, in dB. Captures react to input level
    /// the way the real amp reacts to a hotter or weaker guitar signal.
    pub input_gain_db: f32,
    /// Gain applied after the model (and after normalization), in dB.
    pub output_gain_db: f32,
    /// Scale the output so every model plays back at a similar loudness,
    /// using the loudness value stored in the `.nam` file.
    pub normalize: bool,
    #[serde(default)]
    pub source: Option<Tone3000Source>,
}

impl Default for NamParams {
    fn default() -> Self {
        Self {
            model_path: None,
            input_gain_db: 0.0,
            output_gain_db: 0.0,
            normalize: true,
            source: None,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PitchShifterParams {
    pub semitones: f32,     // Pitch shift amount in semitones (-12.0 to +12.0), 0.0 = no shift
    pub mix: f32,           // Wet/dry mix (0.0 dry, 1.0 wet)
    pub grain_size_ms: f32, // Overlap-add grain/window size in ms (~50-100ms typical)
}

impl Default for PitchShifterParams {
    fn default() -> Self {
        Self {
            semitones: 0.0,
            mix: 0.5,
            grain_size_ms: 80.0,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OctaverParams {
    pub octave_down_mix: f32, // how much of the octave-down (rectified) signal to mix in (0.0 to 1.0)
    pub dry_mix: f32,        // how much of the original dry signal to keep (0.0 to 1.0)
    pub tone: f32,           // low-pass tone control on the octave-down signal (0.0 to 1.0)
}

impl Default for OctaverParams {
    fn default() -> Self {
        Self {
            octave_down_mix: 0.5,
            dry_mix: 0.7,
            tone: 0.5,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EqParams {
    pub low_gain_db: f32,  // Bass shelf gain (~100Hz), -12.0 to +12.0 dB
    pub mid_gain_db: f32,  // Mid peak gain (~1000Hz), -12.0 to +12.0 dB
    pub high_gain_db: f32, // Treble shelf gain (~5000Hz), -12.0 to +12.0 dB
}

impl Default for EqParams {
    fn default() -> Self {
        Self {
            low_gain_db: 0.0,
            mid_gain_db: 0.0,
            high_gain_db: 0.0,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChorusParams {
    pub delay_ms: f32, // base delay time (ms)
    pub depth_ms: f32, // how much the LFO modulates the delay time (ms)
    pub rate_hz: f32,  // LFO rate (Hz)
    pub mix: f32,      // wet/dry mix (0.0 dry, 1.0 wet)
}

impl Default for ChorusParams {
    fn default() -> Self {
        Self {
            delay_ms: 20.0,
            depth_ms: 5.0,
            rate_hz: 1.0,
            mix: 0.5,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PhaserParams {
    pub rate_hz: f32,  // LFO sweep rate (Hz)
    pub depth: f32,    // How much the LFO sweeps the all-pass center frequency (0.0 to 1.0)
    pub feedback: f32, // Resonance feeding filtered signal back for a stronger effect (0.0 to 0.95)
    pub mix: f32,      // Wet/dry mix (0.0 dry, 1.0 wet)
}

impl Default for PhaserParams {
    fn default() -> Self {
        Self {
            rate_hz: 0.5,
            depth: 0.7,
            feedback: 0.3,
            mix: 0.5,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TremoloParams {
    pub rate_hz: f32, // LFO frequency (0.5 to 10.0 Hz)
    pub depth: f32,   // 0.0 = no effect, 1.0 = full modulation down to silence
}

impl Default for TremoloParams {
    fn default() -> Self {
        Self {
            rate_hz: 5.0,
            depth: 0.5,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompressorParams {
    pub threshold: f32,   // Linear amplitude above which gain reduction kicks in (0.0 to 1.0)
    pub ratio: f32,       // Compression ratio (1.0 = no compression, 4.0 = 4:1, etc.)
    pub attack_ms: f32,   // Envelope attack time in ms (how fast gain reduction engages)
    pub release_ms: f32,  // Envelope release time in ms (how fast gain reduction recovers)
    pub makeup_gain: f32, // Linear gain applied after compression to restore overall level
}

impl Default for CompressorParams {
    fn default() -> Self {
        Self {
            threshold: 0.5,
            ratio: 4.0,
            attack_ms: 5.0,
            release_ms: 100.0,
            makeup_gain: 1.5,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoiseGateParams {
    pub threshold: f32, // Linear amplitude below which the gate closes (0.0 to 1.0)
    pub attack_ms: f32, // How fast the gate opens once the signal rises above threshold
    pub release_ms: f32, // How fast the gate closes once the signal drops below threshold (after hold)
    pub hold_ms: f32, // How long to stay open after dropping below threshold before releasing
}

impl Default for NoiseGateParams {
    fn default() -> Self {
        Self {
            threshold: 0.02,
            attack_ms: 1.0,
            release_ms: 100.0,
            hold_ms: 50.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_pedal_eq(a: &PedalDescription, b: &PedalDescription) {
        match (a, b) {
            (PedalDescription::Amp(a), PedalDescription::Amp(b)) => {
                assert_eq!(a.gain, b.gain);
            }
            (PedalDescription::Delay(a), PedalDescription::Delay(b)) => {
                assert_eq!(a.delay_ms, b.delay_ms);
                assert_eq!(a.feedback, b.feedback);
                assert_eq!(a.gain, b.gain);
                assert_eq!(a.mix, b.mix);
                assert_eq!(a.taps, b.taps);
                assert_eq!(a.damping, b.damping);
            }
            (PedalDescription::Reverb(a), PedalDescription::Reverb(b)) => {
                assert_eq!(a.room_size, b.room_size);
                assert_eq!(a.mix, b.mix);
                assert_eq!(a.damping, b.damping);
            }
            (PedalDescription::LowPass(a), PedalDescription::LowPass(b)) => {
                assert_eq!(a.frequency, b.frequency);
            }
            (PedalDescription::Flanger(a), PedalDescription::Flanger(b)) => {
                assert_eq!(a.delay_range, b.delay_range);
                assert_eq!(a.delay_rate, b.delay_rate);
                assert_eq!(a.gain, b.gain);
            }
            (PedalDescription::WahWah(a), PedalDescription::WahWah(b)) => {
                assert_eq!(a.frequency, b.frequency);
                assert_eq!(a.resonance, b.resonance);
                assert_eq!(a.mix, b.mix);
                assert_eq!(a.lfo_rate, b.lfo_rate);
                assert_eq!(a.lfo_depth, b.lfo_depth);
            }
            (PedalDescription::Distortion(a), PedalDescription::Distortion(b)) => {
                assert_eq!(a.drive, b.drive);
                assert_eq!(a.tone, b.tone);
                assert_eq!(a.level, b.level);
                assert_eq!(a.mix, b.mix);
                assert_eq!(a.bias, b.bias);
            }
            _ => panic!("pedal variant mismatch"),
        }
    }

    #[test]
    fn every_pedal_has_a_category_and_blurb() {
        use strum::IntoEnumIterator;
        for pedal in PedalDescription::iter() {
            assert!(!pedal.blurb().is_empty(), "{}", pedal.name());
            let _ = pedal.category();
        }
        assert!(PedalCategory::iter().all(|c| !c.label().is_empty()));
    }

    #[test]
    fn pedal_chain_round_trips_through_json() {
        let chain: Vec<PedalDescription> = vec![
            PedalDescription::Amp(AmpParams {
                gain: 2.5,
                ..Default::default()
            }),
            PedalDescription::Delay(DelayParams::default()),
            PedalDescription::Distortion(DistortionParams::default()),
            PedalDescription::WahWah(WahWahParams::default()),
        ];

        let json = serde_json::to_string(&chain).expect("serialize chain");
        let round_tripped: Vec<PedalDescription> =
            serde_json::from_str(&json).expect("deserialize chain");

        assert_eq!(round_tripped.len(), chain.len());
        for (original, restored) in chain.iter().zip(round_tripped.iter()) {
            assert_pedal_eq(original, restored);
        }
    }
}
