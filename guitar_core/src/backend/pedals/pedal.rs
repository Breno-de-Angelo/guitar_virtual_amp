use crate::{
    backend::pedals::{
        amp::Amp, cabinet::Cabinet, chorus::Chorus, compressor::Compressor, delay::Delay,
        distortion::Distortion, eq::EqPedal, flanger::Flanger, looper::Looper, low_pass::LowPass,
        nam::NamPedal, noise_gate::NoiseGate, octaver::Octaver, phaser::Phaser, pitch_shifter::PitchShifter,
        reverb::Reverb, tremolo::Tremolo, wah_wah::WahWah,
        envelope_filter::EnvelopeFilter, fuzz::Fuzz, harmonic_tremolo::HarmonicTremolo, tape_echo::TapeEcho,
    },
    shared::pedals::{PedalDescription, PedalInstance},
};

pub use super::looper::{LooperIssue, LooperSession, LooperStatus};

/// An actual metronome beat-one sample, not a frame-rate/UI prediction.
#[derive(Clone, Copy)]
pub struct Downbeat {
    pub(crate) rate: u32,
    pub(crate) bpm: f32,
    pub(crate) beats: u32,
    /// Fractional ideal frame minus the frame at which this click was emitted.
    pub(crate) residual: f64,
}

pub trait Pedal: Send {
    fn apply_effect(&mut self, input: i16) -> i16;

    /// Processes a block of consecutive samples in place. The default runs
    /// `apply_effect` per sample, so it's identical to calling it in a loop.
    /// Pedals whose DSP is faster on blocks (e.g. `NamPedal`) override it to
    /// get the speed-up without buffering, so they add no latency.
    fn process_block(&mut self, samples: &mut [i16]) {
        for sample in samples.iter_mut() {
            *sample = self.apply_effect(*sample);
        }
    }

    /// At the first sample of a metronome bar, start a queued punch.
    /// Other pedals have no clocked transport.
    fn downbeat(&mut self, _beat: Downbeat) {}

    /// Attempts to apply `description`'s params to this pedal in place,
    /// preserving internal DSP state (delay lines, loop buffers, LFO phase,
    /// etc.) instead of the caller reconstructing the pedal from scratch.
    /// Returns `true` if applied, `false` to tell the caller to fall back to
    /// full reconstruction (the default for stateless or cheaply rebuilt pedals).
    ///
    /// This exists because `PedalChain` used to be rebuilt wholesale from
    /// `Vec<PedalInstance>` on *every* chain edit -- including edits to a
    /// pedal's own transport/parameters, not just other pedals in the chain.
    /// For most pedals a fresh instance is harmless (a knob tweak
    /// legitimately restarting an LFO phase or clearing a delay tail isn't
    /// noticeable), but for `Looper` it was a correctness bug: clicking
    /// "Play" right after "Record" sent an updated chain description, which
    /// rebuilt the `Looper` from scratch and silently threw away the just-
    /// recorded buffer before a single loop iteration ever played back.
    fn update_in_place(&mut self, _description: &PedalDescription) -> bool {
        false
    }
}

mod live;
pub(crate) use live::LiveBoardUpdates;

/// Looper transport edges are deliberately not preset parameters (they don't
/// take part in `LooperParams` equality), so a looper slot always gets the new
/// description; other pedals only when their settings changed.
pub(super) fn slot_changed(old: &PedalDescription, new: &PedalDescription) -> bool {
    matches!(new, PedalDescription::Looper(_)) || old != new
}

pub struct PedalChain {
    pedals: Vec<PedalEntry>,
    // The applied settings, not a second set of DSP instances. Keeping the
    // incoming Vec lets a knob edit skip every unchanged pedal on the board.
    description: Vec<PedalInstance>,
    // Only the explicitly prepared mono renderer may check out live loop audio.
    live_loopers: bool,
}

/// One live pedal in the chain: whether it's bypassed, the discriminant of
/// the `PedalDescription` variant it was built from (used by
/// `apply_description` to detect a pedal-type change without needing
/// downcasting/`Any`), and the pedal instance itself.
struct PedalEntry {
    enabled: bool,
    kind: std::mem::Discriminant<PedalDescription>,
    pedal: Box<dyn Pedal>,
}

impl Default for PedalChain {
    fn default() -> Self {
        Self::new()
    }
}

impl PedalChain {
    pub fn new() -> Self {
        PedalChain { pedals: Vec::new(), description: Vec::new(), live_loopers: false }
    }

    /// Independent instances for reamping, analysis and multichannel processing;
    /// a cloned UI description never grants these renderers a live writer.
    pub fn from_description(description: Vec<PedalInstance>) -> Self {
        Self::build(description, false)
    }

    /// Mono live renderer. Prepared loop sessions follow their identity through
    /// chain edits; unprepared loopers pass the dry signal without allocating.
    pub fn from_live_description(description: Vec<PedalInstance>) -> Self {
        Self::build(description, true)
    }

    pub(super) fn build(description: Vec<PedalInstance>, live_loopers: bool) -> Self {
        let pedals = description.iter().map(|instance| PedalEntry {
            enabled: instance.enabled,
            kind: std::mem::discriminant(&instance.description),
            pedal: Self::build_pedal(instance.description.clone(), live_loopers),
        }).collect();
        Self { pedals, description, live_loopers }
    }

    fn set_enabled(&mut self, next: &[PedalInstance]) {
        for (entry, instance) in self.pedals.iter_mut().zip(next) {
            entry.enabled = instance.enabled;
        }
    }

    /// Bypass changes and a single pedal's knob/transport edits are the
    /// common live path. Examine the whole edit before mutating anything.
    /// Return the previous Vec on success so live output can retire it off-thread.
    fn try_controls(&mut self, next: Vec<PedalInstance>) -> Result<Vec<PedalInstance>, Vec<PedalInstance>> {
        if next.len() != self.pedals.len() {
            return Err(next);
        }
        let mut changed = self.description.iter().zip(&next).enumerate()
            .filter(|(_, (a, b))| slot_changed(&a.description, &b.description));
        if let Some((i, (_, new))) = changed.next() {
            let slot = &mut self.pedals[i];
            if changed.next().is_some() || slot.kind != std::mem::discriminant(&new.description)
                || !slot.pedal.update_in_place(&new.description)
            {
                return Err(next);
            }
        }
        self.set_enabled(&next);
        Ok(std::mem::replace(&mut self.description, next))
    }

    /// As `apply_description`, but a knob/transport/bypass edit leaves the
    /// replaced description Vec with the caller (in `description`), so it is
    /// freed outside a measured or realtime section. Structural edits rebuild.
    pub fn exchange_description(&mut self, description: &mut Vec<PedalInstance>) {
        match self.try_controls(std::mem::take(description)) {
            Ok(old) => *description = old,
            Err(next) => self.apply_description(next),
        }
    }

    /// Synchronous path for offline rendering. Live output uses the same
    /// decision and install logic, but prepares replacements off the callback.
    pub fn apply_description(&mut self, description: Vec<PedalInstance>) {
        if let Err(next) = self.try_controls(description) {
            live::Prepared::new(std::mem::take(&mut self.description), next, self.live_loopers).install(self);
        }
    }

    fn build_pedal(pedal_description: PedalDescription, live_loopers: bool) -> Box<dyn Pedal> {
        match pedal_description {
                    PedalDescription::Reverb(params) => {
                        Box::new(Reverb::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::Amp(params) => Box::new(Amp::new(params)) as Box<dyn Pedal>,
                    PedalDescription::LowPass(params) => {
                        Box::new(LowPass::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::Delay(params) => {
                        Box::new(Delay::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::Flanger(params) => {
                        Box::new(Flanger::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::WahWah(params) => {
                        Box::new(WahWah::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::Distortion(params) => {
                        Box::new(Distortion::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::NoiseGate(params) => {
                        Box::new(NoiseGate::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::Compressor(params) => {
                        Box::new(Compressor::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::Tremolo(params) => {
                        Box::new(Tremolo::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::Chorus(params) => {
                        Box::new(Chorus::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::Eq(params) => {
                        Box::new(EqPedal::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::Phaser(params) => {
                        Box::new(Phaser::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::Octaver(params) => {
                        Box::new(Octaver::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::PitchShift(params) => {
                        Box::new(PitchShifter::new(params)) as Box<dyn Pedal>
                    }
                    PedalDescription::Looper(params) => {
                        Box::new(Looper::new(params, live_loopers)) as Box<dyn Pedal>
                    }
            PedalDescription::Cabinet(params) => {
                Box::new(Cabinet::new(params)) as Box<dyn Pedal>
            }
            PedalDescription::Nam(params) => Box::new(NamPedal::new(params)) as Box<dyn Pedal>,
            PedalDescription::EnvelopeFilter(params) => Box::new(EnvelopeFilter::new(params)),
            PedalDescription::TapeEcho(params) => Box::new(TapeEcho::new(params)),
            PedalDescription::Fuzz(params) => Box::new(Fuzz::new(params)),
            PedalDescription::HarmonicTremolo(params) => Box::new(HarmonicTremolo::new(params)),
            PedalDescription::SpringReverb(params) => Box::new(super::spring_reverb::SpringReverb::new(params)),
            PedalDescription::ParametricEq(p) => Box::new(super::parametric_eq::ParametricEq::new(p)),
        }
    }

    pub(crate) fn downbeat(&mut self, beat: Downbeat) {
        for entry in self.pedals.iter_mut().filter(|e| e.enabled) { entry.pedal.downbeat(beat); }
    }

    pub fn process_sample(&mut self, mut sample: i16) -> i16 {
        for entry in &mut self.pedals {
            if entry.enabled {
                sample = entry.pedal.apply_effect(sample);
            }
        }
        sample
    }

    /// Runs a block of samples through the chain in place, one pedal at a
    /// time. Pedals are causal and in series, so this gives the same output
    /// as calling `process_sample` on each sample in order.
    pub fn process_block(&mut self, samples: &mut [i16]) {
        for entry in &mut self.pedals {
            if entry.enabled {
                entry.pedal.process_block(samples);
            }
        }
    }
}

/// Routes N independent input channels through N independent mono `PedalChain`
/// instances (one per channel), all built from the same `PedalDescription`s via
/// `PedalChain::from_description`. This is the "least invasive" way to support
/// multi-channel devices without making the `Pedal` trait itself stereo/N-channel
/// aware: each channel simply gets its own fresh copy of the whole chain, so pedal
/// state (delay lines, filter memory, etc.) never leaks between channels.
///
/// With `channel_count == 1` this behaves exactly like a single `PedalChain`
/// (the default/legacy mono path), so existing single-channel behavior is unchanged.
pub struct MultiChannelPedalChain {
    channels: Vec<PedalChain>,
}

impl MultiChannelPedalChain {
    /// Builds `channel_count` independent chains, each freshly constructed from a
    /// clone of `description`. `channel_count` is clamped to at least 1.
    pub fn from_description(description: Vec<PedalInstance>, channel_count: usize) -> Self {
        let channel_count = channel_count.max(1);
        MultiChannelPedalChain {
            channels: (0..channel_count)
                .map(|_| PedalChain::from_description(description.clone()))
                .collect(),
        }
    }

    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    /// Processes one sample through the chain owned by `channel`. `channel` is
    /// wrapped (via modulo) into range so a caller can't panic by passing an
    /// out-of-range index.
    pub fn process_sample(&mut self, channel: usize, sample: i16) -> i16 {
        let idx = channel % self.channels.len();
        self.channels[idx].process_sample(sample)
    }

    /// Processes a full frame (one sample per channel, in channel order) and
    /// returns the processed frame. If `frame` has fewer entries than
    /// `channel_count`, only the first `frame.len()` channels are processed; if it
    /// has more, extra entries are processed via channel index modulo (see
    /// `process_sample`).
    pub fn process_frame(&mut self, frame: &[i16]) -> Vec<i16> {
        frame
            .iter()
            .enumerate()
            .map(|(channel, &sample)| self.process_sample(channel, sample))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::pedals::{AmpParams, LooperCommand, LooperParams, LowPassParams, PedalInstance};

    /// A bypassed pedal must leave the sample untouched even though it's still
    /// instantiated in the chain, proving "soft bypass" (3.1) doesn't just
    /// filter the pedal out at build time.
    #[test]
    fn disabled_pedal_is_skipped_but_stays_in_chain() {
        let mut instance = PedalInstance::new(PedalDescription::Amp(AmpParams {
            gain: 5.0,
            ..Default::default()
        }));
        instance.enabled = false;
        let mut chain = PedalChain::from_description(vec![instance]);

        // Amp with gain=5.0 would clip/change a nonzero sample; bypassed, it
        // must come out exactly as it went in.
        assert_eq!(chain.process_sample(1000), 1000);
    }

    /// Regression test for the reported "loop pedal isn't working" bug: the UI
    /// sends the *entire* updated chain description down `pedal_tx` on every
    /// edit, including the Looper's own transport button clicks. Before
    /// `Pedal::update_in_place`, `apply_description` (like the old
    /// unconditional `from_description`) would reconstruct a fresh, empty
    /// `Looper` the moment the command changed from Record to Play, so the
    /// just-recorded loop never played back. Simulates exactly that sequence.
    #[test]
    fn looper_survives_transport_change_via_apply_description() {
        let mut chain = PedalChain::from_description(vec![PedalInstance::new(
            PedalDescription::Looper(LooperParams {
                max_loop_seconds: 1.0,
                command: LooperCommand::Record,
                ..Default::default()
            }),
        )]);

        let recorded = [100_i16, 200, 300, 400];
        for &sample in &recorded {
            chain.process_sample(sample);
        }

        // This mirrors the UI clicking "Play": a whole new chain description
        // is sent through the same channel `apply_description` consumes.
        chain.apply_description(vec![PedalInstance::new(PedalDescription::Looper(
            LooperParams {
                max_loop_seconds: 1.0,
                command: LooperCommand::Play,
                ..Default::default()
            },
        ))]);

        let played_back: Vec<i16> = recorded.iter().map(|_| chain.process_sample(0)).collect();
        assert_eq!(played_back, recorded);
    }

    /// A pedal elsewhere in the chain being tweaked (a different `PedalInstance`
    /// in the same `Vec` sent down `pedal_tx`) must not reset the Looper's
    /// buffer either -- the bug wasn't specific to the Looper's own transport
    /// changes, any chain-description update triggered the same reconstruction.
    #[test]
    fn looper_survives_unrelated_pedal_update_via_apply_description() {
        let mut chain = PedalChain::from_description(vec![
            PedalInstance::new(PedalDescription::Looper(LooperParams {
                max_loop_seconds: 1.0,
                command: LooperCommand::Record,
                ..Default::default()
            })),
            PedalInstance::new(PedalDescription::Amp(AmpParams::default())),
        ]);

        let recorded = [111_i16, 222, 333];
        for &sample in &recorded {
            chain.process_sample(sample);
        }

        // Tweak the Amp's gain and switch the Looper to Play in the same update,
        // exactly like the UI sending the whole chain after any single edit.
        chain.apply_description(vec![
            PedalInstance::new(PedalDescription::Looper(LooperParams {
                max_loop_seconds: 1.0,
                command: LooperCommand::Play,
                ..Default::default()
            })),
            PedalInstance::new(PedalDescription::Amp(AmpParams {
                gain: 2.0,
                ..Default::default()
            })),
        ]);

        // Amp is unity-ish at low gain so the recorded loop should come back
        // essentially unchanged in sign/order; the key assertion is that it
        // isn't silence (i.e. the buffer wasn't wiped).
        let played_back: Vec<i16> = recorded.iter().map(|_| chain.process_sample(0)).collect();
        assert!(played_back.iter().any(|&s| s != 0));
    }

    #[test]
    fn a_recorded_loop_keeps_its_samples_and_position_through_structural_edits() {
        let looper = |command| PedalInstance::new(PedalDescription::Looper(LooperParams { command, ..Default::default() }));
        let mut amp = PedalInstance::new(PedalDescription::Amp(AmpParams::default()));
        amp.enabled = false;
        let mut chain = PedalChain::from_description(vec![looper(LooperCommand::Record)]);
        for sample in [111, 222, 333, 444] { chain.process_sample(sample); }
        let playing = looper(LooperCommand::Play);
        chain.apply_description(vec![playing.clone()]);
        assert_eq!(chain.process_sample(0), 111);
        chain.apply_description(vec![amp.clone(), playing.clone()]);
        assert_eq!(chain.process_sample(0), 222, "inserting a pedal lost the loop");
        chain.apply_description(vec![playing.clone(), amp.clone()]);
        assert_eq!(chain.process_sample(0), 333, "moving a pedal rewound the loop");
        chain.apply_description(vec![playing.clone()]);
        assert_eq!(chain.process_sample(0), 444, "removing another pedal lost the loop");
        chain.apply_description(vec![amp]);
        chain.apply_description(vec![playing]);
        assert_eq!(chain.process_sample(17), 17, "a genuinely removed loop must not reappear");
    }

    /// A loop of 59 real knob edits vs the fallback (constructing a new DSP object).
    /// The latter would reallocate delay lines or erase the current note on every frame
    /// of a smoothed pedal gesture. No rotary control should request that fallback.
    #[test]
    fn midi_every_knob_updates_live_without_rebuilding_the_processor() {
        use crate::shared::midi::knob::PedalKnob;
        use strum::IntoEnumIterator;
        let mut count = 0;
        for mut desc in PedalDescription::iter() {
            let mut live = PedalChain::build_pedal(desc.clone(), true);
            for &knob in PedalKnob::for_pedal(&desc) {
                let (min, max) = knob.range();
                let end = if knob.value(&desc) == Some(min) { max } else { min };
                assert!(knob.set(&mut desc, end));
                assert!(live.update_in_place(&desc), "{knob:?} resets its processor");
                count += 1;
            }
        }
        eprintln!("{count} MIDI rotary targets updated in place");
        assert!(count >= 59);
    }

    #[test]
    fn midi_expression_sweep_preserves_tail_against_legacy_rebuild() {
        let mut description = vec![
            PedalInstance::new(PedalDescription::Reverb(crate::shared::pedals::ReverbParams {
                mix: 1.0,
                ..Default::default()
            })),
            PedalInstance::new(PedalDescription::Amp(AmpParams::default())),
        ];
        // Editing a bypassed amp cannot change the reference sound.
        description[1].enabled = false;
        let mut reference = PedalChain::from_description(description.clone());
        let mut live = PedalChain::from_description(description.clone());
        let mut audio = vec![0; 8192];
        audio[0] = 16_000;
        let mut expected = audio.clone();
        let mut legacy_nonzero = 0;
        reference.process_block(&mut expected);
        for (n, block) in audio.chunks_mut(256).enumerate() {
            let PedalDescription::Amp(amp) = &mut description[1].description else {
                unreachable!()
            };
            amp.gain = 1.0 + n as f32 / 8.0;
            // Before live parameter updates, these two pedal types were reconstructed on
            // the same snapshot. Replay that baseline on the identical dry block.
            let mut baseline = block.to_vec();
            PedalChain::from_description(description.clone()).process_block(&mut baseline);
            legacy_nonzero += baseline.iter().filter(|&&s| s != 0).count();
            live.apply_description(description.clone());
            live.process_block(block);
        }
        // All comb delays exceed a block: rebuilding on every CC used to
        // silence this entire tail. It must now match the untouched chain.
        assert_eq!(legacy_nonzero, 0);
        let tail = audio.iter().filter(|&&s| s != 0).count();
        eprintln!("8192-sample impulse, 32 edits: legacy {legacy_nonzero} nonzero wet samples, live {tail}");
        assert!(tail > 0);
        assert_eq!(audio, expected);
    }

    #[test]
    fn repeated_looper_snapshots_and_bypass_do_not_restart_playback() {
        let mut slot = PedalInstance::new(PedalDescription::Looper(LooperParams {
            max_loop_seconds: 1.0,
            command: LooperCommand::Record,
            ..Default::default()
        }));
        let mut chain = PedalChain::from_description(vec![slot.clone()]);
        chain.process_block(&mut [100, 200, 300]);
        let PedalDescription::Looper(looper) = &mut slot.description else {
            unreachable!()
        };
        looper.command = LooperCommand::Play;
        chain.apply_description(vec![slot.clone()]);
        assert_eq!(chain.process_sample(0), 100);
        slot.enabled = false;
        chain.apply_description(vec![slot.clone()]);
        assert_eq!(chain.process_sample(1234), 1234);
        slot.enabled = true;
        chain.apply_description(vec![slot.clone()]);
        assert_eq!(chain.process_sample(0), 200);
        chain.apply_description(vec![slot]);
        assert_eq!(chain.process_sample(0), 300);
    }

    /// The output callback processes blocks; it must sound exactly like the
    /// per-sample path for every pedal type.
    #[test]
    fn process_block_matches_process_sample_for_every_pedal() {
        use strum::IntoEnumIterator;
        let description: Vec<PedalInstance> =
            PedalDescription::iter().map(PedalInstance::new).collect();
        let mut per_sample = PedalChain::from_description(description.clone());
        let mut per_block = PedalChain::from_description(description);

        let input: Vec<i16> = (0..4000)
            .map(|i| ((i as f32 * 0.031).sin() * 9000.0) as i16)
            .collect();
        let expected: Vec<i16> = input.iter().map(|&s| per_sample.process_sample(s)).collect();
        let mut actual = input.clone();
        // Uneven block sizes, like real callbacks.
        let mut start = 0;
        for size in [1, 7, 128, 333, 64].iter().cycle() {
            if start >= actual.len() {
                break;
            }
            let end = (start + size).min(actual.len());
            per_block.process_block(&mut actual[start..end]);
            start = end;
        }
        assert_eq!(actual, expected);
    }

    /// Proves that two channels run through `MultiChannelPedalChain` are fully
    /// independent: a `LowPass` pedal has internal state (`last_sample`) that
    /// would leak across channels if they shared a single `PedalChain` instance.
    /// Channel 0 gets a loud alternating signal (known sequence), channel 1 gets
    /// pure silence. If state leaked, channel 1's filtered output would be nudged
    /// away from zero by channel 0's samples.
    #[test]
    fn multi_channel_pedal_chain_keeps_channels_independent() {
        let description = vec![PedalInstance::new(PedalDescription::LowPass(LowPassParams { frequency: 1000.0 }))];
        let mut chain = MultiChannelPedalChain::from_description(description, 2);
        assert_eq!(chain.channel_count(), 2);

        let channel0_input: [i16; 5] = [20000, -20000, 20000, -20000, 20000];
        let channel1_input: [i16; 5] = [0, 0, 0, 0, 0];

        let mut channel0_outputs = Vec::new();
        let mut channel1_outputs = Vec::new();

        for i in 0..channel0_input.len() {
            let frame = [channel0_input[i], channel1_input[i]];
            let processed = chain.process_frame(&frame);
            channel0_outputs.push(processed[0]);
            channel1_outputs.push(processed[1]);
        }

        // Channel 0 (fed a real signal) should show the low-pass filter reacting:
        // its output should not simply be all zeros.
        assert!(channel0_outputs.iter().any(|&s| s != 0));

        // Channel 1 (fed pure silence) must stay exactly silent throughout -- if
        // channel 0's state leaked into channel 1's chain this would fail.
        assert!(channel1_outputs.iter().all(|&s| s == 0));
    }

    /// Proves that with a single channel, `MultiChannelPedalChain` behaves
    /// identically to a plain `PedalChain` -- i.e. the default/legacy mono path
    /// is unaffected by the new multi-channel machinery.
    #[test]
    fn multi_channel_pedal_chain_with_one_channel_matches_plain_chain() {
        let description = vec![PedalInstance::new(PedalDescription::LowPass(LowPassParams { frequency: 1000.0 }))];
        let mut multi = MultiChannelPedalChain::from_description(description.clone(), 1);
        let mut plain = PedalChain::from_description(description);

        let input: [i16; 6] = [1000, -1000, 5000, -5000, 0, 32000];
        for &sample in &input {
            let multi_out = multi.process_sample(0, sample);
            let plain_out = plain.process_sample(sample);
            assert_eq!(multi_out, plain_out);
        }
    }

    #[test]
    fn live_loopers_follow_identity_through_a_swap_and_a_length_change() {
        let pedal = |p: &LooperParams| PedalInstance::new(PedalDescription::Looper(p.clone()));
        let mut a = LooperParams::default();
        a.prepare_live(1000, 120.0, 4).unwrap();
        let mut b = a.clone();
        b.session = None; // duplicate on the UI thread
        b.prepare_live(1000, 120.0, 4).unwrap();
        assert_ne!(a.session, b.session);
        a.set_transport(LooperCommand::Record);
        let mut chain = PedalChain::from_live_description(vec![pedal(&a), pedal(&b)]);
        chain.process_sample(111); chain.process_sample(222);
        a.set_transport(LooperCommand::Stop); b.set_transport(LooperCommand::Record);
        chain.apply_description(vec![pedal(&a), pedal(&b)]);
        chain.process_sample(-33); chain.process_sample(-44);
        b.set_transport(LooperCommand::Play);
        chain.apply_description(vec![pedal(&b), pedal(&a)]);
        assert_eq!([chain.process_sample(0), chain.process_sample(0)], [-33, -44]);
        a.set_transport(LooperCommand::Play);
        chain.apply_description(vec![pedal(&a)]);
        assert_eq!([chain.process_sample(0), chain.process_sample(0)], [111, 222]);
    }

    #[test]
    fn isolated_multichannel_loopers_record_and_wrap_independent_pcm() {
        let p = LooperParams { max_loop_seconds: 0.002, command: LooperCommand::Record, timing: (1000, 120.0, 4), ..Default::default() };
        let mut multi = MultiChannelPedalChain::from_description(vec![PedalInstance::new(PedalDescription::Looper(p))], 2);
        for frame in [[100, -300], [200, -400]] { assert_eq!(multi.process_frame(&frame), frame); }
        assert_eq!(multi.process_frame(&[0, 0]), [100, -300]);
        assert_eq!(multi.process_frame(&[0, 0]), [200, -400]);
    }

    #[test]
    fn offline_and_multichannel_renderers_cannot_take_an_unclaimed_live_session() {
        let pedal = |p: &LooperParams| PedalInstance::new(PedalDescription::Looper(p.clone()));
        let mut p = LooperParams::default();
        p.prepare_live(1000, 120.0, 4).unwrap();
        p.set_transport(LooperCommand::Record);
        let mut live = PedalChain::from_live_description(vec![pedal(&p)]);
        live.process_sample(222); p.set_transport(LooperCommand::Stop);
        live.apply_description(vec![pedal(&p)]);
        drop(live); // isolation cannot depend on the original writer still existing
        p.set_transport(LooperCommand::Record);
        let mut offline = PedalChain::from_description(vec![pedal(&p)]);
        offline.process_sample(-999);
        let mut multi = MultiChannelPedalChain::from_description(vec![pedal(&p)], 2);
        assert_eq!(multi.process_frame(&[33, -44]), [33, -44]);
        let s = p.session.as_ref().unwrap().status();
        assert_eq!((s.command, s.length_samples), (LooperCommand::Stop, 1));
        p.set_transport(LooperCommand::Play);
        offline.apply_description(vec![pedal(&p)]);
        assert_eq!(offline.process_sample(0), -999);
        let mut live = PedalChain::from_live_description(vec![pedal(&p)]);
        assert_eq!(live.process_sample(0), 222);
    }
}
