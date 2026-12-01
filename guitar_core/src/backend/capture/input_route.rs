//! Route one physical input jack into the existing mono signal path. The optional
//! setup survey retains only raw peaks, never audio from unselected jacks.

use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};

/// Limit extra work on high-channel-count interfaces. Manual selection is not limited.
pub(crate) const SURVEY_CHANNELS: usize = 16;

#[derive(Debug, Default)]
pub(crate) struct InputRoute {
    count: AtomicU16,
    selected: AtomicU16, // zero-based
    surveying: AtomicBool,
    peaks: [AtomicU16; SURVEY_CHANNELS],
}

impl InputRoute {
    /// Set before starting this stream. An out-of-range saved jack falls back to
    /// the first one, not the last (which might be an unrelated loopback pair).
    pub(crate) fn configure(&self, channels: u16) {
        if self.selected.load(Ordering::Relaxed) >= channels {
            self.selected.store(0, Ordering::Relaxed);
        }
        self.count.store(channels, Ordering::Release);
    }

    pub fn count(&self) -> u16 {
        self.count.load(Ordering::Acquire)
    }
    pub fn selected(&self) -> u16 {
        self.selected.load(Ordering::Relaxed)
    }
    pub fn restore(&self, preferred: u16) {
        let n = self.count();
        self.selected
            .store(if n == 0 || preferred < n { preferred } else { 0 }, Ordering::Relaxed);
    }
    pub fn select(&self, channel: u16) -> bool {
        if channel >= self.count() {
            return false;
        }
        self.selected.store(channel, Ordering::Relaxed);
        true
    }
    pub fn survey(&self, active: bool) {
        if self.surveying.load(Ordering::Relaxed) != active {
            for p in &self.peaks {
                p.store(0, Ordering::Relaxed);
            }
            self.surveying.store(active, Ordering::Relaxed);
        }
    }
    pub fn take_peaks(&self) -> [u16; SURVEY_CHANNELS] {
        std::array::from_fn(|i| self.peaks[i].swap(0, Ordering::Relaxed))
    }

    /// One selection read per callback. With the wizard closed, only convert
    /// the selected sample of each frame. The route itself takes no locks,
    /// allocates nothing, and publishes no per-sample diagnostics.
    pub(super) fn capture<T: Copy>(
        &self,
        data: &[T],
        channels: u16,
        convert: impl Fn(T) -> i16,
        mut send: impl FnMut(i16),
    ) {
        let width = usize::from(channels.max(1));
        let requested = usize::from(self.selected());
        let selected = if requested < width { requested } else { 0 };
        let frames = data.chunks_exact(width);
        if width == 1 || !self.surveying.load(Ordering::Relaxed) {
            for f in frames {
                send(convert(f[selected]));
            }
            return;
        }
        let n = width.min(SURVEY_CHANNELS);
        let mut peaks = [0; SURVEY_CHANNELS];
        for f in frames {
            let mono = convert(f[selected]);
            send(mono);
            for (i, p) in peaks[..n].iter_mut().enumerate() {
                let s = if i == selected { mono } else { convert(f[i]) };
                *p = (*p).max(s.unsigned_abs());
            }
        }
        for (p, v) in self.peaks.iter().zip(&peaks[..n]) {
            if *v != 0 {
                p.fetch_max(*v, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::capture::{AudioSetup, OfflineOutput};

    #[test]
    fn onboarding_jack_selection_recovers_the_second_input_at_the_speakers_and_tuner() {
        const N: usize = 48_000;
        let reference: Vec<i16> = (0..N)
            .map(|i| (8192.0 * (std::f64::consts::TAU * 220.0 * i as f64 / N as f64).sin()) as i16)
            .collect();
        // Baseline and new route see exactly the same input blocks and empty board.
        for jack in [0, 1] {
            let stereo: Vec<i16> = reference
                .iter()
                .flat_map(|&s| if jack == 0 { [s, 0] } else { [0, s] })
                .collect();
            let (analysis, rx) = crossbeam::channel::bounded(N);
            let setup = AudioSetup::without_audio(analysis);
            let mut mixer = OfflineOutput::new(&setup, Vec::new());
            let route = InputRoute::default();
            route.configure(2);
            route.survey(true);
            for selected in [0, jack] {
                assert!(route.select(selected));
                let mut squared = 0.0;
                let mut peak = 0i16;
                for chunk in stereo.chunks(256 * 2) {
                    route.capture(chunk, 2, |v| v, |s| setup.input_tx.try_send(s).unwrap());
                    for &sample in mixer.render(chunk.len() / 2) {
                        let pcm = (sample * f32::from(i16::MAX)).round() as i16;
                        squared += f64::from(pcm).powi(2);
                        peak = peak.max(pcm.saturating_abs());
                    }
                }
                let rms = (squared / N as f64).sqrt();
                println!(
                    "jack {}, selected {}: peak {peak}, RMS {rms:.3} PCM, {N} frames",
                    jack + 1,
                    selected + 1
                );
                if selected == jack {
                    assert!(rx.try_iter().eq(reference.iter().copied()));
                    assert_eq!(peak, 8192);
                    assert!((rms - 5792.168).abs() < 0.01);
                } else {
                    assert!(rx.try_iter().eq(std::iter::repeat_n(0, N)));
                    assert_eq!(peak, 0);
                }
                let peaks = route.take_peaks();
                assert_eq!(peaks[jack as usize], 8192);
                assert_eq!(peaks[1 - jack as usize], 0);
            }
        }
    }

    #[test]
    fn onboarding_route_never_mixes_channels_and_only_surveys_on_request() {
        let r = InputRoute::default();
        r.restore(23);
        r.configure(24);
        let frame = std::array::from_fn::<i16, 24, _>(|i| i as i16 + 1);
        r.capture(&frame, 24, |s| s, |s| assert_eq!(s, 24));
        assert_eq!(r.take_peaks(), [0; SURVEY_CHANNELS]);
        r.survey(true);
        r.capture(&frame, 24, |s| s, |s| assert_eq!(s, 24));
        assert_eq!(r.take_peaks()[15], 16);
        assert_eq!(r.take_peaks(), [0; SURVEY_CHANNELS]);
        r.configure(2); // host now offers just two channels
        assert_eq!(r.selected(), 0);
        assert!(!r.select(2));
        let mut sent = Vec::new();
        r.capture(&[i16::MIN, 1400, -99, 1700, 123], 2, |s| s, |s| sent.push(s));
        assert_eq!(sent, [i16::MIN, -99]); // no unselected bleed; ignore an incomplete frame
        assert_eq!(&r.take_peaks()[..2], &[32768, 1700]);
    }
}
