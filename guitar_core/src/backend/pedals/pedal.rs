use crate::{
    backend::pedals::{
        amp::Amp, cabinet::Cabinet, chorus::Chorus, compressor::Compressor, delay::Delay,
        distortion::Distortion, eq::EqPedal, flanger::Flanger, looper::Looper, low_pass::LowPass,
        nam::NamPedal, noise_gate::NoiseGate, octaver::Octaver, phaser::Phaser, pitch_shifter::PitchShifter,
        reverb::Reverb, tremolo::Tremolo, wah_wah::WahWah,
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
    /// full reconstruction (the default, and today's behavior for every
    /// pedal except `Looper`).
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

pub struct PedalChain {
    pedals: Vec<PedalEntry>,
    // Only the explicitly prepared mono renderer may check out live loop audio.
    live_loopers: bool,
}

/// Keep the last description so a transport/layer edit does not reset or
/// reallocate an unrelated delay, amp or cabinet on the audio thread.
struct PedalEntry {
    enabled: bool,
    description: PedalDescription,
    pedal: Box<dyn Pedal>,
}

impl Default for PedalChain {
    fn default() -> Self {
        Self::new()
    }
}

impl PedalChain {
    pub fn new() -> Self {
        PedalChain { pedals: Vec::new(), live_loopers: false }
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

    fn build(description: Vec<PedalInstance>, live_loopers: bool) -> Self {
        PedalChain {
            live_loopers,
            pedals: description
                .into_iter()
                .map(|instance| PedalEntry {
                    enabled: instance.enabled,
                    pedal: Self::build_pedal(instance.description.clone(), live_loopers),
                    description: instance.description,
                })
                .collect(),
        }
    }

    /// Applies an updated chain description to an already-running chain,
    /// preferring in-place updates (see `Pedal::update_in_place`) over
    /// reconstruction so pedals with meaningful session state (the `Looper`)
    /// survive edits to *other* pedals in the chain, or to their own
    /// transport/parameters. Falls back to a full rebuild (`from_description`)
    /// if the chain's length changed (a pedal was added/removed/reordered),
    /// since positions no longer line up 1:1 with the previous chain.
    pub fn apply_description(&mut self, mut description: Vec<PedalInstance>) {
        self.exchange_description(&mut description);
    }

    /// As `apply_description`, but leave replaced descriptions and the Vec's
    /// allocation with the caller. A live stream returns them to the sender
    /// instead of invoking the allocator's free path on a transport edit.
    pub fn exchange_description(&mut self, description: &mut Vec<PedalInstance>) {
        if description.len() != self.pedals.len() {
            *self = Self::build(std::mem::take(description), self.live_loopers);
            return;
        }

        for (entry, instance) in self.pedals.iter_mut().zip(description) {
            entry.enabled = instance.enabled;
            let next = &mut instance.description;
            // Looper's transport edges are deliberately not preset parameters.
            if !matches!(next, PedalDescription::Looper(_)) && entry.description == *next {
                continue;
            }
            if std::mem::discriminant(next) != std::mem::discriminant(&entry.description)
                || !entry.pedal.update_in_place(next)
            {
                entry.pedal = Self::build_pedal(next.clone(), self.live_loopers);
            }
            std::mem::swap(&mut entry.description, next);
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
    /// `from_description` creates isolated DSP, including a private loop per
    /// channel; it cannot attach to the UI's mono recording session.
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
}
