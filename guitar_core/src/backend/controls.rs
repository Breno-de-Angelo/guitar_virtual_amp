//! Live controls and meters shared by the UI thread and the realtime output
//! callback (`backend::capture`).
//!
//! Controls are atomics; a bounded lock-free queue returns old board messages
//! for disposal on the UI thread. The audio thread reads the controls
//! once per callback and publishes peak levels, the UI writes the controls
//! and reads (and resets) the peaks once per frame. Floats are stored as
//! `f32::to_bits`. Peaks are non-negative, and for non-negative floats the
//! bit patterns sort like the values, so `fetch_max` on the bits keeps the
//! largest peak without a compare-and-swap loop.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Highest input gain, linear: +24 dB, the top of the Settings page's
/// input gain control (some USB interfaces deliver a guitar at -44 dBFS).
pub const MAX_INPUT_GAIN: f32 = 15.85;

/// What the output callback sends to the recorder (see `backend::recorder`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordSource {
    /// Both the gained DI and the guitar after the chain, without any backing or master volume.
    Guitar,
    /// Guitar, metronome and song mixed together, before the speaker volume/mute.
    Mix,
}

#[derive(Debug)]
pub struct AudioControls {
    output_volume: AtomicU32,
    input_gain: AtomicU32,
    muted: AtomicBool,
    metronome_volume: AtomicU32,
    /// Beats per bar for the metronome accent; 0 or 1 = no accent.
    metronome_beats_per_bar: AtomicU32,
    /// Beat of the bar the metronome clicked last (0-based), for the UI.
    metronome_beat: AtomicU32,
    /// Incremented on every metronome click, so the UI can flash in sync
    /// with what is heard instead of keeping its own clock.
    metronome_clicks: AtomicU32,
    input_peak: AtomicU32,
    output_peak: AtomicU32,
    /// Producer opts in to reclaiming control messages outside the callback.
    /// Raw/headless channel users need not install a return consumer.
    pub(crate) defer_board_drops: AtomicBool,
    pub(crate) retired_boards: crossbeam::queue::ArrayQueue<Vec<crate::shared::pedals::PedalInstance>>,
    /// Generation in the high bits. Low two: off, guitar, mix, or owned but
    /// disarmed (a worker is being prepared or its final drain is in progress).
    record_state: AtomicU64,
    record_callbacks: AtomicU32,
    record_overflow: AtomicBool,
    /// Send the guitar *before* the pedal chain to the UI (tuner, practice,
    /// analyzer), so effects don't fool the pitch detection.
    analysis_dry: AtomicBool,
    /// Separate pre-pedal packets for the opt-in articulation coach only.
    pub(crate) practice_input: super::practice_input::PracticeInput,
    /// Samples the output callback has sent to the UI channel so far.
    analysis_sent: AtomicU64,
    /// A latency-test pulse was requested / the `analysis_sent` count at
    /// which the last one went out.
    pulse_requested: AtomicBool,
    /// Wizard loopback test: send only calibration pulses to speakers, never the
    /// returned input, and listen to the unprocessed tap regardless of UI prefs.
    probe_monitor: AtomicBool,
    pulse_sent_at: AtomicU64,
}

impl Default for AudioControls {
    fn default() -> Self {
        Self {
            output_volume: AtomicU32::new(1.0f32.to_bits()),
            input_gain: AtomicU32::new(1.0f32.to_bits()),
            muted: AtomicBool::new(false),
            metronome_volume: AtomicU32::new(1.0f32.to_bits()),
            metronome_beats_per_bar: AtomicU32::new(4),
            metronome_beat: AtomicU32::new(0),
            metronome_clicks: AtomicU32::new(0),
            input_peak: AtomicU32::new(0),
            output_peak: AtomicU32::new(0),
            defer_board_drops: AtomicBool::new(false),
            // Input holds at most eight board updates; the UI reclaims the
            // previous batch on every send and each frame.
            retired_boards: crossbeam::queue::ArrayQueue::new(16),
            record_state: AtomicU64::new(0),
            record_callbacks: AtomicU32::new(0),
            record_overflow: AtomicBool::new(false),
            analysis_dry: AtomicBool::new(true),
            practice_input: Default::default(),
            analysis_sent: AtomicU64::new(0),
            pulse_requested: AtomicBool::new(false),
            probe_monitor: AtomicBool::new(false),
            pulse_sent_at: AtomicU64::new(u64::MAX),
        }
    }
}

fn load_f32(atomic: &AtomicU32) -> f32 {
    f32::from_bits(atomic.load(Ordering::Relaxed))
}

fn store_f32(atomic: &AtomicU32, value: f32) {
    atomic.store(value.to_bits(), Ordering::Relaxed);
}

impl AudioControls {
    /// Non-audio producer only: opt in to bounded control-message returns
    /// and retire previously consumed boards on this thread. The GUI calls
    /// this every frame and before sending; no allocator lock on a punch.
    pub fn reclaim_board_updates(&self) {
        self.defer_board_drops.store(true, Ordering::Relaxed);
        while self.retired_boards.pop().is_some() {}
    }

    /// Master output volume, linear (1.0 = unity).
    pub fn output_volume(&self) -> f32 {
        load_f32(&self.output_volume)
    }
    pub fn set_output_volume(&self, volume: f32) {
        store_f32(&self.output_volume, volume.clamp(0.0, 4.0));
    }
    /// Gain applied to the guitar before the pedal chain, linear.
    pub fn input_gain(&self) -> f32 {
        load_f32(&self.input_gain)
    }
    /// Clamped to [`MAX_INPUT_GAIN`] (+24 dB, the top of the input gain
    /// control).
    pub fn set_input_gain(&self, gain: f32) {
        store_f32(&self.input_gain, gain.clamp(0.0, MAX_INPUT_GAIN));
    }
    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }
    /// Volume the speakers get: 0 while muted.
    pub fn effective_volume(&self) -> f32 {
        if self.muted() { 0.0 } else { self.output_volume() }
    }

    pub fn metronome_volume(&self) -> f32 {
        load_f32(&self.metronome_volume)
    }
    pub fn set_metronome_volume(&self, volume: f32) {
        store_f32(&self.metronome_volume, volume.clamp(0.0, 2.0));
    }
    pub fn metronome_beats_per_bar(&self) -> u32 {
        self.metronome_beats_per_bar.load(Ordering::Relaxed)
    }
    pub fn set_metronome_beats_per_bar(&self, beats: u32) {
        self.metronome_beats_per_bar.store(beats.min(16), Ordering::Relaxed);
    }
    /// `(beat of the bar, click count)` of the latest metronome click.
    pub fn metronome_position(&self) -> (u32, u32) {
        (
            self.metronome_beat.load(Ordering::Relaxed),
            self.metronome_clicks.load(Ordering::Relaxed),
        )
    }
    pub(crate) fn publish_metronome_click(&self, beat: u32) {
        self.metronome_beat.store(beat, Ordering::Relaxed);
        self.metronome_clicks.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_input_peak(&self, peak: f32) {
        self.input_peak.fetch_max(peak.abs().to_bits(), Ordering::Relaxed);
    }
    pub(crate) fn record_output_peak(&self, peak: f32) {
        self.output_peak.fetch_max(peak.abs().to_bits(), Ordering::Relaxed);
    }
    /// Largest input sample (0..1, before the input gain) since the last call.
    pub fn take_input_peak(&self) -> f32 {
        f32::from_bits(self.input_peak.swap(0, Ordering::Relaxed))
    }
    /// Largest output sample (0..1, what the speakers get) since the last call.
    pub fn take_output_peak(&self) -> f32 {
        f32::from_bits(self.output_peak.swap(0, Ordering::Relaxed))
    }

    pub fn analysis_dry(&self) -> bool {
        self.analysis_dry.load(Ordering::Relaxed)
    }
    pub fn set_analysis_dry(&self, dry: bool) {
        self.analysis_dry.store(dry, Ordering::Relaxed);
    }
    pub(crate) fn count_analysis_samples(&self, n: u64) {
        self.analysis_sent.fetch_add(n, Ordering::Relaxed);
    }
    /// Samples sent to the UI channel since the stream started (the UI
    /// compares it with how many it received to place the latency pulse).
    pub fn analysis_sent(&self) -> u64 {
        self.analysis_sent.load(Ordering::Relaxed)
    }
    pub(crate) fn probe_monitor(&self) -> bool {
        self.probe_monitor.load(Ordering::Acquire)
    }
    pub(crate) fn set_probe_monitor(&self, on: bool) {
        // Do not let a cancelled pulse request reach a replacement stream.
        self.pulse_requested.store(false, Ordering::Release);
        self.probe_monitor.store(on, Ordering::Release);
    }
    /// Asks the output callback to play one latency-test pulse.
    pub fn request_pulse(&self) {
        self.pulse_sent_at.store(u64::MAX, Ordering::Relaxed);
        // Release: the audio thread that sees the request also sees the
        // reset above, so its `mark_pulse_sent` can't be overwritten by it.
        self.pulse_requested.store(true, Ordering::Release);
    }
    /// Takes a pending pulse request (audio thread).
    pub(crate) fn take_pulse_request(&self) -> bool {
        self.pulse_requested.swap(false, Ordering::Acquire)
    }
    pub(crate) fn mark_pulse_sent(&self, at: u64) {
        self.pulse_sent_at.store(at, Ordering::Relaxed);
    }
    /// `analysis_sent` count when the last pulse started, once it has.
    pub fn pulse_sent_at(&self) -> Option<u64> {
        match self.pulse_sent_at.load(Ordering::Relaxed) {
            u64::MAX => None,
            at => Some(at),
        }
    }

    pub fn record_source(&self) -> Option<RecordSource> {
        record_source(self.record_state.load(Ordering::Relaxed))
    }

    pub(crate) fn claim_record_queue(&self) -> bool {
        let state = self.record_state.load(Ordering::SeqCst);
        state & 3 == 0 && self.record_state.compare_exchange(state, state | 3, Ordering::SeqCst, Ordering::SeqCst).is_ok()
    }

    /// Disarm producers but keep ownership until the worker's final drain.
    pub(crate) fn close_record_queue(&self) { self.record_state.fetch_or(3, Ordering::SeqCst); }

    pub fn set_record_source(&self, source: Option<RecordSource>) {
        let mode = match source {
            None => 0,
            Some(RecordSource::Guitar) => 1,
            Some(RecordSource::Mix) => 2,
        };
        if source.is_some() {
            self.record_overflow.store(false, Ordering::Relaxed);
        }
        let mut state = self.record_state.load(Ordering::SeqCst);
        loop {
            let next = (state & !3).wrapping_add(4) | mode;
            match self.record_state.compare_exchange_weak(state, next, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => break,
                Err(actual) => state = actual,
            }
        }
    }

    /// Admit a whole callback or none of it. The generation rejects an old
    /// callback which raced a complete stop/start, even into the same mode.
    /// SeqCst orders registration against stop's check on a *different* atomic.
    pub(crate) fn record_block(&self) -> Option<RecordBlock<'_>> {
        let state = self.record_state.load(Ordering::SeqCst);
        let source = record_source(state)?;
        if self.record_overflowed() { return None; }
        self.record_callbacks.fetch_add(1, Ordering::SeqCst);
        let block = RecordBlock { controls: self, source };
        (self.record_state.load(Ordering::SeqCst) == state).then_some(block)
    }

    pub(crate) fn record_callbacks_done(&self) -> bool {
        self.record_callbacks.load(Ordering::SeqCst) == 0
    }

    pub(crate) fn record_overflowed(&self) -> bool {
        self.record_overflow.load(Ordering::Acquire)
    }
}

fn record_source(state: u64) -> Option<RecordSource> {
    match state & 3 {
        1 => Some(RecordSource::Guitar),
        2 => Some(RecordSource::Mix),
        _ => None,
    }
}

pub(crate) struct RecordBlock<'a> {
    controls: &'a AudioControls,
    pub(crate) source: RecordSource,
}

impl RecordBlock<'_> {
    pub(crate) fn mark_overflow(&self) {
        self.controls.record_overflow.store(true, Ordering::Release);
    }
}

impl Drop for RecordBlock<'_> {
    fn drop(&mut self) {
        self.controls.record_callbacks.fetch_sub(1, Ordering::SeqCst);
    }
}

/// dB (full scale) to a linear gain.
pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Linear gain to dB, floored at -120 dB for silence.
pub fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1e-6).log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peaks_keep_the_maximum_until_taken() {
        let controls = AudioControls::default();
        controls.record_input_peak(0.25);
        controls.record_input_peak(-0.75);
        controls.record_input_peak(0.5);
        assert_eq!(controls.take_input_peak(), 0.75);
        assert_eq!(controls.take_input_peak(), 0.0);
    }

    #[test]
    fn mute_zeroes_the_effective_volume() {
        let controls = AudioControls::default();
        controls.set_output_volume(0.5);
        assert_eq!(controls.effective_volume(), 0.5);
        controls.set_muted(true);
        assert_eq!(controls.effective_volume(), 0.0);
        assert_eq!(controls.output_volume(), 0.5);
    }

    #[test]
    fn record_source_round_trips() {
        let controls = AudioControls::default();
        assert_eq!(controls.record_source(), None);
        controls.set_record_source(Some(RecordSource::Mix));
        assert_eq!(controls.record_source(), Some(RecordSource::Mix));
        controls.set_record_source(None);
        assert_eq!(controls.record_source(), None);
    }

    #[test]
    fn decibel_conversions_invert() {
        assert!((db_to_gain(-6.0) - 0.501).abs() < 0.001);
        assert!((gain_to_db(db_to_gain(3.5)) - 3.5).abs() < 1e-4);
        assert_eq!(gain_to_db(0.0), -120.0);
    }
}
