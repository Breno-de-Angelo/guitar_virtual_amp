//! Diagnostics and the speaker check for a single output stream. Nothing here
//! is shared between device/buffer rebuilds, including pending tone requests.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence};

/// Monotonic counters for one output stream. Take two snapshots on either
/// side of a measurement window; never subtract counters across `stream_id`s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputTelemetrySnapshot {
    pub stream_id: u64,
    /// Negotiated output rate, not the app's nominal DSP rate.
    pub sample_rate: u32,
    /// Completed, nonempty hardware callbacks and their actual frame count.
    pub callbacks: u64,
    pub frames: u64,
    /// Total wall time spent processing those callbacks (not process CPU time).
    pub work_ns: u64,
    pub last_frames: u32,
    pub last_callback_ns: u64,
    /// Callbacks whose work took longer than their own frames / sample rate.
    /// A deadline-risk indicator, not a driver-reported underrun.
    pub over_budget_callbacks: u64,
    /// Callbacks that had to substitute silence for at least one missing
    /// input frame, and the number of frames substituted. Silent *received*
    /// samples do not count. This measures our queue, not the output driver.
    pub starved_callbacks: u64,
    pub starved_frames: u64,
    /// Explicit output-side CPAL `ErrorKind::Xrun` reports only. Zero means
    /// none *reported*: not all hosts surface xruns. Errors are asynchronous.
    pub driver_xruns: u64,
    /// Other output-stream error notifications; never counted as xruns.
    pub other_stream_errors: u64,
}

impl OutputTelemetrySnapshot {
    /// Frame-weighted callback load, in percent of the available playback
    /// time. `None` for different streams or no new frames (not "0% CPU").
    pub fn load_percent_since(&self, earlier: &Self) -> Option<f64> {
        if self.stream_id != earlier.stream_id
            || self.sample_rate == 0
            || self.frames <= earlier.frames
        {
            return None;
        }
        let ns = self.work_ns.checked_sub(earlier.work_ns)?;
        let frames = self.frames - earlier.frames;
        let budget_ns = frames as f64 * 1_000_000_000.0 / f64::from(self.sample_rate);
        Some(100.0 * ns as f64 / budget_ns)
    }
}

static NEXT_STREAM_ID: AtomicU64 = AtomicU64::new(1);

/// Allocated before the stream starts. The data callback is the sole writer
/// of the sequenced fields; CPAL's error callback owns separate counters.
#[derive(Default)]
pub(super) struct OutputProbe {
    id: u64,
    rate: u32,
    tone_requested: AtomicBool,
    /// Odd during publication, otherwise twice the completed callback count.
    sequence: AtomicU64,
    frames: AtomicU64,
    work_ns: AtomicU64,
    last_frames: AtomicU32,
    last_callback_ns: AtomicU64,
    over_budget: AtomicU64,
    starved_callbacks: AtomicU64,
    starved_frames: AtomicU64,
    driver_xruns: AtomicU64,
    other_stream_errors: AtomicU64,
}

impl OutputProbe {
    pub(super) fn new(rate: u32) -> Self {
        Self {
            id: NEXT_STREAM_ID.fetch_add(1, Ordering::Relaxed),
            rate,
            ..Self::default()
        }
    }

    pub(super) fn request_test_tone(&self) {
        self.tone_requested.store(true, Ordering::Relaxed);
    }

    pub(super) fn take_test_tone_request(&self) -> bool {
        self.tone_requested.swap(false, Ordering::Relaxed)
    }

    /// Called once per output buffer, never per sample. The release fence
    /// orders the odd marker before the payload writes; publishing the even
    /// marker with Release makes the entire new snapshot visible at once.
    pub(super) fn finish_callback(&self, frames: usize, work_ns: u64, missing: usize) {
        if frames == 0 {
            return;
        }
        let seq = self.sequence.load(Ordering::Relaxed);
        self.sequence.store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        self.frames.fetch_add(frames as u64, Ordering::Relaxed);
        self.work_ns.fetch_add(work_ns, Ordering::Relaxed);
        self.last_frames.store(frames as u32, Ordering::Relaxed);
        self.last_callback_ns.store(work_ns, Ordering::Relaxed);
        if u128::from(work_ns) * u128::from(self.rate) > frames as u128 * 1_000_000_000 {
            self.over_budget.fetch_add(1, Ordering::Relaxed);
        }
        if missing != 0 {
            self.starved_callbacks.fetch_add(1, Ordering::Relaxed);
            self.starved_frames
                .fetch_add(missing as u64, Ordering::Relaxed);
        }
        self.sequence.store(seq.wrapping_add(2), Ordering::Release);
    }

    pub(super) fn record_stream_error(&self, xrun: bool) {
        let counter = if xrun {
            &self.driver_xruns
        } else {
            &self.other_stream_errors
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// One attempt, no spinning or consuming. Retry next UI frame if a
    /// publication coincided with the read. Asynchronous error counts need
    /// not correspond to the end of a particular data callback.
    pub(super) fn snapshot(&self) -> Option<OutputTelemetrySnapshot> {
        let seq = self.sequence.load(Ordering::Acquire);
        if seq & 1 != 0 {
            return None;
        }
        let snapshot = OutputTelemetrySnapshot {
            stream_id: self.id,
            sample_rate: self.rate,
            callbacks: seq / 2,
            frames: self.frames.load(Ordering::Relaxed),
            work_ns: self.work_ns.load(Ordering::Relaxed),
            last_frames: self.last_frames.load(Ordering::Relaxed),
            last_callback_ns: self.last_callback_ns.load(Ordering::Relaxed),
            over_budget_callbacks: self.over_budget.load(Ordering::Relaxed),
            starved_callbacks: self.starved_callbacks.load(Ordering::Relaxed),
            starved_frames: self.starved_frames.load(Ordering::Relaxed),
            driver_xruns: self.driver_xruns.load(Ordering::Relaxed),
            other_stream_errors: self.other_stream_errors.load(Ordering::Relaxed),
        };
        // If we saw any payload from the next publication, its odd marker
        // must be visible to this last check (pairs with the release fence).
        fence(Ordering::Acquire);
        (self.sequence.load(Ordering::Relaxed) == seq).then_some(snapshot)
    }
}

/// A 440 Hz, half-second speaker check. Its contribution is capped at
/// 1/32 scale (about -30 dBFS peak) even when the master is above unity.
const TONE_PEAK: f32 = 1.0 / 32.0;

pub(super) struct TestTone {
    position: u32,
    length: u32,
    ramp: u32,
    radians_per_frame: f32,
    gain: f32,
}

impl TestTone {
    pub(super) fn new(rate: u32) -> Self {
        let length = (rate / 2).max(1);
        Self {
            position: length, // silent until requested
            length,
            ramp: (rate / 20).max(1), // 50 ms attack and release
            radians_per_frame: std::f32::consts::TAU * 440.0 / rate.max(1) as f32,
            gain: 0.0,
        }
    }

    pub(super) fn begin_callback(&mut self, requested: bool, master: f32) {
        self.gain = TONE_PEAK * master.clamp(0.0, 1.0);
        if self.gain == 0.0 {
            self.position = self.length; // do not resume a muted request on unmute
        } else if requested && self.position == self.length {
            self.position = 0; // ignore retriggers rather than clicking or extending the burst
        }
    }

    #[inline]
    pub(super) fn next_sample(&mut self) -> f32 {
        if self.position == self.length {
            return 0.0;
        }
        let i = self.position;
        self.position += 1;
        let edge = i.min(self.length - 1 - i);
        let x = (edge as f32 / self.ramp as f32).min(1.0);
        let envelope = x * x * (3.0 - 2.0 * x); // smoothstep: flat slope at both ends
        (i as f32 * self.radians_per_frame).sin() * envelope * self.gain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn onboarding_telemetry_uses_actual_frames_and_rate() {
        let probe = OutputProbe::new(44_100);
        let start = probe.snapshot().unwrap();
        probe.finish_callback(0, 123, 0);
        assert_eq!(probe.snapshot(), Some(start));
        assert_eq!(start.load_percent_since(&start), None);

        // 10 ms and 20 ms of playback, not two identical requested buffers.
        probe.finish_callback(441, 10_000_000, 0); // exactly the budget: no miss
        let middle = probe.snapshot().unwrap();
        assert_eq!(middle.over_budget_callbacks, 0);
        probe.finish_callback(882, 21_000_000, 3);
        let end = probe.snapshot().unwrap();
        assert_eq!(
            (end.callbacks, end.frames, end.work_ns),
            (2, 1323, 31_000_000)
        );
        assert_eq!((end.last_frames, end.last_callback_ns), (882, 21_000_000));
        assert_eq!(
            (
                end.over_budget_callbacks,
                end.starved_callbacks,
                end.starved_frames
            ),
            (1, 1, 3)
        );
        assert_eq!(end.driver_xruns, 0, "neither indicator is a driver xrun");
        assert!((end.load_percent_since(&start).unwrap() - 100.0 * 31.0 / 30.0).abs() < 1e-8);
        assert_eq!(end.load_percent_since(&middle), Some(105.0));
        assert_eq!(middle.load_percent_since(&end), None);
    }

    #[test]
    fn onboarding_telemetry_readers_only_see_complete_callbacks() {
        let probe = OutputProbe::new(48_000);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..4000 {
                    probe.finish_callback(48, 1_000_001, 1);
                }
            });
            for _ in 0..4000 {
                if let Some(s) = probe.snapshot() {
                    assert_eq!(s.frames, 48 * s.callbacks);
                    assert_eq!(s.work_ns, 1_000_001 * s.callbacks);
                    assert_eq!(s.over_budget_callbacks, s.callbacks);
                    assert_eq!(s.starved_frames, s.callbacks);
                }
            }
        });
        assert_eq!(probe.snapshot().unwrap().callbacks, 4000);
    }

    #[test]
    fn onboarding_telemetry_and_requests_belong_to_one_stream() {
        let old = OutputProbe::new(48_000);
        old.request_test_tone();
        old.request_test_tone();
        let new = OutputProbe::new(48_000);
        assert!(!new.take_test_tone_request());
        assert!(old.take_test_tone_request());
        assert!(!old.take_test_tone_request(), "requests coalesce");
        // Even a late callback/error from the old stream cannot update the new one.
        old.finish_callback(48, 2_000_000, 48);
        old.record_stream_error(false);
        assert_eq!(old.snapshot().unwrap().driver_xruns, 0);
        old.record_stream_error(true);
        let a = old.snapshot().unwrap();
        let b = new.snapshot().unwrap();
        assert_eq!((a.driver_xruns, a.other_stream_errors), (1, 1));
        assert_eq!(
            (b.callbacks, b.driver_xruns, b.other_stream_errors),
            (0, 0, 0)
        );
        assert_ne!(a.stream_id, b.stream_id);
        assert_eq!(a.load_percent_since(&b), None);
        old.sequence.store(3, Ordering::Relaxed); // writer midway through publishing
        assert_eq!(old.snapshot(), None, "the reader must not wait");
    }

    #[test]
    fn onboarding_test_tone_tracks_master_and_discards_muted_requests() {
        let mut tone = TestTone::new(48_000);
        let first_block =
            |tone: &mut TestTone| (0..4096).map(|_| tone.next_sample()).collect::<Vec<_>>();
        tone.begin_callback(true, 1.0);
        let unity = first_block(&mut tone);
        tone.begin_callback(true, 0.0);
        assert!(first_block(&mut tone).iter().all(|&v| v == 0.0));
        tone.begin_callback(false, 1.0);
        assert!(first_block(&mut tone).iter().all(|&v| v == 0.0));
        tone.begin_callback(true, 0.25);
        assert!(
            first_block(&mut tone)
                .into_iter()
                .zip(unity)
                .all(|(quiet, full)| quiet == 0.25 * full)
        );
    }

    #[test]
    fn onboarding_test_tone_is_finite_ramped_and_capped() {
        for rate in [44_100, 48_000] {
            let mut tone = TestTone::new(rate);
            assert!((0..256).all(|_| tone.next_sample() == 0.0));
            tone.begin_callback(true, 4.0); // even +12 dB master cannot boost this tone
            let count = rate / 2;
            let samples: Vec<f32> = (0..count)
                .map(|i| {
                    if i == count / 2 {
                        tone.begin_callback(true, 4.0); // cannot restart or prolong an active tone
                    }
                    tone.next_sample()
                })
                .collect();
            assert_eq!((samples[0], samples[count as usize - 1]), (0.0, 0.0));
            let peak = |s: &[f32]| s.iter().fold(0.0f32, |p, x| p.max(x.abs()));
            let ten_ms = rate as usize / 100;
            assert!(peak(&samples[..ten_ms]) < 0.0035);
            assert!(peak(&samples[samples.len() - ten_ms..]) < 0.0035);
            assert!((0.031..=0.03125).contains(&peak(&samples)));
            let cycles = samples
                .windows(2)
                .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
                .count();
            assert_eq!(cycles, 220); // half a second of 440 Hz at either device rate
            assert!((0..count).all(|_| tone.next_sample() == 0.0));
        }
    }
}
