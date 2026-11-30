//! Practice analysis only: subtract the part of the dry microphone that is
//! predictable from the actual, volume-scaled mono speaker feed. Neither the
//! audible guitar nor the playback signal should go through this filter.
//! Searches up to 200 ms for the dominant path; fits early reflections in a
//! 20 ms window around it (capped at 1536 taps). Very late reverb, clipping
//! and an unrelated speaker source cannot be reconstructed from this reference.

/// A mirrored ring gives the filter and the delay search contiguous windows,
/// including at startup (when samples before time zero are silence).
struct History {
    data: Vec<f32>,
    capacity: usize,
    next: usize,
}

impl History {
    fn new(capacity: usize) -> Self {
        Self {
            data: vec![0.0; 2 * capacity],
            capacity,
            next: 0,
        }
    }

    fn push(&mut self, value: f32) {
        self.data[self.next] = value;
        self.data[self.next + self.capacity] = value;
        self.next += 1;
        if self.next == self.capacity {
            self.next = 0;
        }
    }

    fn recent(&self, len: usize, lag: usize) -> &[f32] {
        debug_assert!(len + lag <= self.capacity);
        let end = self.next + self.capacity - lag;
        &self.data[end - len..end]
    }
}

#[derive(Clone, Copy)]
struct Path {
    lag: usize,
    gain: f32,
}

/// Normalized cross-correlation. Subsample *time*, not candidate delays: a
/// short probe sees every possible lag on the original sample grid. Jitter
/// within evenly spaced cells avoids regularly sampling the same music phase.
struct DelaySearch {
    window: usize,
    max_lag: usize,
    neighborhood: usize,
    probes: Vec<usize>,
    cross: Vec<f32>,
    power: Vec<f32>,
}

impl DelaySearch {
    fn new(rate: usize) -> Self {
        let window = (rate * 128 / 1000).max(1);
        let max_lag = rate / 5; // up to 200 ms of combined driver + room delay
        let count = 256.min(window);
        let mut jitter = 12345u32;
        let probes = (0..count)
            .map(|i| {
                jitter = jitter.wrapping_mul(1664525).wrapping_add(1013904223);
                let start = i * window / count;
                start + (jitter >> 16) as usize % ((i + 1) * window / count - start)
            })
            .collect();
        Self {
            window,
            max_lag,
            neighborhood: (rate / 1000).max(1),
            probes,
            cross: vec![0.0; max_lag + 1],
            power: vec![0.0; max_lag + 1],
        }
    }

    fn find(&mut self, mic: &History, reference: &History) -> Option<Path> {
        let x = reference.recent(self.window + self.max_lag, 0);
        let d = mic.recent(self.window, 0);
        let floor = 1e-10 * self.probes.len() as f32;
        let mic_power: f32 = self.probes.iter().map(|&t| d[t] * d[t]).sum();
        if mic_power < floor || !x.iter().any(|s| s.abs() > 1e-5) {
            return None;
        }
        self.cross.fill(0.0);
        self.power.fill(0.0);
        for &t in &self.probes {
            // Inner loop over contiguous candidate delays, from longest to zero.
            for ((xy, xx), &v) in self.cross.iter_mut().zip(&mut self.power).zip(&x[t..]) {
                *xy += d[t] * v;
                *xx += v * v;
            }
        }
        let mut best = 0;
        let mut gain = 0.0;
        let mut peak = 0.0;
        for (i, (xy, &xx)) in self.cross.iter_mut().zip(&self.power).enumerate() {
            let g = *xy / xx.max(floor);
            *xy *= g / mic_power; // squared correlation, accepts inverted paths
            if *xy > peak {
                peak = *xy;
                best = i;
                gain = g;
            }
        }
        // A single sustained pitch can have a great correlation at dozens of
        // delays. Wait for a transient/chord change rather than fitting it.
        let ambiguous = self
            .cross
            .iter()
            .enumerate()
            .any(|(i, &s)| i.abs_diff(best) > self.neighborhood && s > 0.92 * peak);
        (peak > 0.25 && !ambiguous).then_some(Path {
            lag: self.max_lag - best,
            gain,
        })
    }
}

/// Selected-coordinate block NLMS. Musical spectra can leave hundreds of FIR
/// coefficients underdetermined: a fast sample-wise update can perfectly fit
/// one chord yet predict entirely the wrong thing on the next. Fit only the
/// most strongly excited tap in each iteration. Keep the proposal *inaudible*
/// until it reduces the residual on fresh data, not its own training probes.
struct RoomFir {
    width: usize,
    current: Vec<(usize, f32)>, // offsets in an oldest-to-newest reference window
    trial: Vec<(usize, f32)>,
    error: Vec<f32>,
    cross: Vec<f32>,
    power: Vec<f32>,
}

impl RoomFir {
    fn new(width: usize, probes: usize) -> Self {
        Self {
            width,
            current: Vec::with_capacity(width),
            trial: Vec::with_capacity(width),
            error: vec![0.0; probes],
            cross: vec![0.0; width],
            power: vec![0.0; width],
        }
    }

    fn reset(&mut self, direct: usize, gain: f32) {
        self.current.clear();
        self.current.push((direct, gain));
        self.trial.clone_from(&self.current);
    }

    fn update(&mut self, probes: &[usize], d: &[f32], x: &[f32]) {
        let predict = |t: usize, kernel: &[(usize, f32)]| -> f32 {
            kernel.iter().map(|&(k, w)| w * x[t + k]).sum()
        };
        let mut old = [0.0; 2];
        let mut new = [0.0; 2];
        let floor = 1e-9 * probes.len() as f32;
        for (i, &t) in probes.iter().enumerate() {
            let half = usize::from(i >= probes.len() / 2);
            self.error[i] = d[t] - predict(t, &self.current);
            old[half] += self.error[i].powi(2);
            new[half] += (d[t] - predict(t, &self.trial)).powi(2);
        }
        // Protect double-talk: a trial that learned some of the player's note
        // should not improve on *both* halves of another 128 ms of music.
        if new[0] + new[1] < 0.98 * (old[0] + old[1])
            && (0..2).all(|h| new[h] <= old[h] * 1.02 + floor)
        {
            std::mem::swap(&mut self.current, &mut self.trial);
            for (e, &t) in self.error.iter_mut().zip(probes) {
                *e = d[t] - predict(t, &self.current);
            }
        }
        self.trial.clone_from(&self.current);
        // One block-power denominator per possible lag. A silent tail after a
        // pick cannot cause a giant step as it could with sample-wise NLMS.
        self.power.fill(floor);
        for &t in probes {
            for (p, &v) in self.power.iter_mut().zip(&x[t..]) {
                *p += v * v;
            }
        }
        for _ in 0..8 {
            let residual: f32 = self.error.iter().map(|e| e * e).sum();
            if residual < floor {
                break;
            }
            self.cross.fill(0.0);
            for (&e, &t) in self.error.iter().zip(probes) {
                for (c, &v) in self.cross.iter_mut().zip(&x[t..]) {
                    *c += e * v;
                }
            }
            let (mut best, mut peak, mut step) = (0, 0.0, 0.0);
            for (k, (xy, &xx)) in self.cross.iter_mut().zip(&self.power).enumerate() {
                let gain = *xy / xx;
                *xy *= gain; // predicted reduction in residual power
                if *xy > peak {
                    (best, peak, step) = (k, *xy, 0.85 * gain);
                }
            }
            // Don't chase mic noise, or a sustained unison whose correction
            // fits at many unrelated lags. No evidence => keep the old room.
            if peak < 0.08 * residual
                || self.cross.iter().filter(|&&s| s > 0.8 * peak).count() > (self.width / 12).max(2)
            {
                break;
            }
            if let Some((_, w)) = self.trial.iter_mut().find(|(k, _)| *k == best) {
                *w += step;
            } else {
                self.trial.push((best, step));
            }
            for (e, &t) in self.error.iter_mut().zip(probes) {
                *e -= step * x[t + best];
            }
        }
    }
}

/// A causal bulk delay plus a short room FIR learned by prewhitened NLMS.
/// Construct on the UI thread at the *output* stream rate. Re-create after
/// a discontinuity in the paired sample stream or a device/rate change.
/// No calibration signal, score information or knowledge of the lag is used.
pub struct BleedCanceller {
    block: usize,
    mic: Vec<f32>,
    reference: History,
    white_reference: History,
    white_mic: History,
    prev_x: f32,
    prev_d: f32,
    emphasis: f32,
    search: DelaySearch,
    blocks_to_search: usize,
    /// Age of the latest unambiguous observation of the fitted path. The
    /// filter may keep predicting through silence, but timing advice may not.
    verified_blocks_ago: usize,
    candidate: Option<Path>,
    path: Option<Path>,
    base_lag: usize,
    fir: RoomFir,
    blocks_to_fit: usize,
}

impl BleedCanceller {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1) as usize;
        let block = (rate / 100).max(1); // roughly 10 ms, independent of UI batches
        let search = DelaySearch::new(rate);
        // Allow a little energy before the largest peak, and early room
        // reflections after it. Bound the convolution cost at high rates.
        let taps = (rate / 50).clamp(8, 1536);
        let fir_history = search.max_lag + block + taps;
        let fir = RoomFir::new(taps, search.probes.len());
        Self {
            block,
            mic: Vec::with_capacity(block),
            reference: History::new(fir_history),
            white_reference: History::new(search.max_lag + search.window + taps),
            white_mic: History::new(search.window.max(block)),
            prev_x: 0.0,
            prev_d: 0.0,
            emphasis: (-std::f32::consts::TAU * 180.0 / rate as f32).exp(),
            blocks_to_search: search.window.div_ceil(block),
            verified_blocks_ago: usize::MAX,
            search,
            candidate: None,
            path: None,
            base_lag: 0,
            fir,
            blocks_to_fit: 1,
        }
    }

    /// The dominant playback-to-mic lag, not the FIR's start (which leaves
    /// space for earlier reflections). Allow a short gap for double-talk or
    /// rests, but don't recommend a stale measurement after losing an input.
    pub(crate) fn measured_lag(&self) -> Option<usize> {
        self.path
            .filter(|_| self.verified_blocks_ago < 150)
            .map(|p| p.lag)
    }

    /// Count of newest input samples not yet emitted. If the input ends at
    /// time T, the appended output ends at T - pending_samples / sample_rate
    /// (in real seconds; scale by playback speed for score time).
    pub fn pending_samples(&self) -> usize {
        self.mic.len()
    }

    /// Append complete, input-aligned blocks to `output`. Both slices must
    /// describe the same frames, including zeros while playback is muted.
    /// An empty batch is a no-op. Never call on the audio callback.
    pub fn process(&mut self, mic: &[f32], reference: &[f32], output: &mut Vec<f32>) {
        assert_eq!(
            mic.len(),
            reference.len(),
            "mic and speaker frames must be paired"
        );
        for (&d, &x) in mic.iter().zip(reference) {
            self.mic.push(d);
            self.reference.push(x);
            self.white_reference.push(x - self.emphasis * self.prev_x);
            self.white_mic.push(d - self.emphasis * self.prev_d);
            self.prev_x = x;
            self.prev_d = d;
            if self.mic.len() == self.block {
                self.process_block(output);
                self.mic.clear();
            }
        }
    }

    fn track_delay(&mut self) {
        self.verified_blocks_ago = self.verified_blocks_ago.saturating_add(1);
        self.blocks_to_search -= 1;
        if self.blocks_to_search != 0 {
            return;
        }
        if let Some(p) = self.search.find(&self.white_mic, &self.white_reference) {
            let close = |a: Path| a.lag.abs_diff(p.lag) <= self.search.neighborhood;
            if !self.path.is_some_and(close)
                && self
                    .candidate
                    .is_some_and(|last| close(last) && last.gain * p.gain > 0.0)
            {
                // Require agreement on non-overlapping windows before using
                // the mic to identify the path. Never subtract a search probe.
                self.path = Some(p);
                let pre = self.search.neighborhood.min(self.fir.width / 4);
                self.base_lag = p.lag.saturating_sub(pre);
                self.fir
                    .reset(self.fir.width - 1 - (p.lag - self.base_lag), p.gain);
                self.blocks_to_fit = 1;
            }
            // A *different* observed path invalidates the timing offer at
            // once; the replacement itself still needs two agreeing probes.
            self.verified_blocks_ago = if self.path.is_some_and(close) {
                0
            } else {
                usize::MAX
            };
            self.candidate = Some(p);
        } else {
            self.candidate = None;
        }
        // Keep tracking possible path changes, less often once acquired.
        self.blocks_to_search = if self.path.is_some() { 52 } else { 14 };
    }

    fn process_block(&mut self, output: &mut Vec<f32>) {
        self.track_delay();
        if self.path.is_none() {
            output.extend_from_slice(&self.mic);
            return;
        }
        let span = self.block + self.fir.width - 1;
        let x = self.reference.recent(span, self.base_lag);
        let start = output.len();
        output.extend_from_slice(&self.mic);
        // Use delayed history, NOT present speaker level: after mute there
        // may still be a real echo in flight. No excitation => exact bypass.
        if !x.iter().any(|v| v.abs() > 1e-7) {
            return;
        }
        let cleaned = &mut output[start..];
        for &(k, w) in &self.fir.current {
            for (y, &v) in cleaned.iter_mut().zip(&x[k..]) {
                *y -= w * v;
            }
        }
        // Don't inject an inverted backing into a dead mic or on losing the
        // path. Otherwise subtract only the prediction; no gain/gate on mic.
        let energy = |s: &[f32]| -> f32 { s.iter().map(|v| v * v).sum() };
        if energy(cleaned) > 1.12 * energy(&self.mic) {
            cleaned.copy_from_slice(&self.mic);
        }
        self.blocks_to_fit -= 1;
        if self.blocks_to_fit == 0 {
            let window = self.search.window;
            let x = self
                .white_reference
                .recent(window + self.fir.width - 1, self.base_lag);
            self.fir
                .update(&self.search.probes, self.white_mic.recent(window, 0), x);
            // Training and validation windows must not overlap.
            self.blocks_to_fit = window.div_ceil(self.block);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::practice::{ExpectedBeat, NoteKey, PracticeSession, PracticeSettings};
    use super::BleedCanceller;
    use std::f32::consts::TAU;

    struct Noise(u32);
    impl Noise {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
            (self.0 >> 8) as f32 / 8_388_608.0 - 1.0
        }
    }

    #[test]
    fn silent_reference_preserves_samples_and_pending_clock() {
        let mut dsp = BleedCanceller::new(44_100);
        let mut out = vec![42.0]; // API appends, including across sub-block batches
        let mut seen = Vec::new();
        let mut noise = Noise(321);
        for n in [0, 1, 439, 2, 1031, 0, 41, 722, 410] {
            let mic: Vec<_> = (0..n).map(|_| 0.7 * noise.next()).collect();
            seen.extend_from_slice(&mic);
            dsp.process(&mic, &vec![0.0; n], &mut out);
            assert_eq!(out.len() - 1 + dsp.pending_samples(), seen.len());
            assert!(dsp.pending_samples() < 441);
            assert_eq!(out[0], 42.0);
            assert_eq!(out[1..], seen[..out.len() - 1]);
        }
    }

    #[test]
    fn locked_filter_respects_mute_tail_and_is_batch_invariant() {
        const RATE: usize = 16_000;
        const LAG: usize = 901;
        let mut rng = Noise(45);
        let mut reference = vec![0.0; 2 * RATE];
        for x in &mut reference[..RATE] {
            *x = rng.next() * 0.3;
        }
        let mut mic = vec![0.0; reference.len()];
        for i in LAG..RATE + LAG {
            mic[i] = -0.6 * reference[i - LAG];
        }
        for d in &mut mic[RATE + LAG..] {
            *d = 0.2 * rng.next();
        }
        let mut whole = Vec::new();
        BleedCanceller::new(RATE as u32).process(&mic, &reference, &mut whole);
        let mut chunks = Vec::new();
        let mut dsp = BleedCanceller::new(RATE as u32);
        for (d, x) in mic.chunks(197).zip(reference.chunks(197)) {
            dsp.process(d, x, &mut chunks);
        }
        assert_eq!(chunks, whole);
        assert_eq!(chunks.len(), mic.len());
        // Reference muted but the last 901 samples are still reaching the mic.
        assert!(chunks[RATE..RATE + LAG].iter().all(|v| v.abs() < 0.001));
        assert_eq!(
            &chunks[RATE + LAG + RATE / 50..],
            &mic[RATE + LAG + RATE / 50..]
        );
        // No anti-backing invented if a live reference never reached the mic.
        let mut dead = Vec::new();
        dsp.process(&vec![0.0; RATE], &reference[..RATE], &mut dead);
        assert!(dead.iter().all(|&d| d == 0.0));
    }

    #[test]
    fn timing_measurement_expires_without_shared_audio_and_requires_relock() {
        const RATE: usize = 12_000;
        let mut rng = Noise(0xac97);
        let r: Vec<_> = (0..RATE).map(|_| 0.2 * rng.next()).collect();
        let echo = |lag: usize| {
            (0..RATE)
                .map(|i| i.checked_sub(lag).map_or(0.0, |k| -0.6 * r[k]))
                .collect::<Vec<_>>()
        };
        let mut dsp = BleedCanceller::new(RATE as u32);
        let mut out = Vec::new();
        assert_eq!(dsp.measured_lag(), None);
        dsp.process(&echo(817), &r, &mut out);
        assert_eq!(dsp.measured_lag(), Some(817));
        // Short gaps are allowed: the button still works during a musical
        // rest. After a longer gap, just one broadband observation must not
        // revive an estimate for a different output/input path.
        // The headphone/muted path mustn't offer calibration indefinitely,
        // even though a learned FIR is still available for the echo's tail.
        let silence = vec![0.0; 2 * RATE];
        dsp.process(&silence, &silence, &mut out);
        assert_eq!(dsp.measured_lag(), None);
        let moved = echo(1433);
        for _ in 0..2 {
            dsp.process(&moved, &r, &mut out);
        }
        assert_eq!(dsp.measured_lag(), Some(1433));
    }

    #[test]
    fn unrelated_input_passes_through_and_a_moved_echo_relocks() {
        const RATE: usize = 12_000;
        let (mut a, mut b) = (Noise(1231), Noise(986));
        let reference: Vec<_> = (0..4 * RATE).map(|_| 0.3 * a.next()).collect();
        let mic: Vec<_> = (0..reference.len())
            .map(|i| {
                if i < RATE {
                    0.2 * b.next()
                }
                // live mic, headphones; no shared signal
                else if i < 2 * RATE {
                    0.5 * reference[i - 317]
                } else {
                    -0.7 * reference[i - 1901]
                }
            })
            .collect();
        let mut out = Vec::new();
        BleedCanceller::new(RATE as u32).process(&mic, &reference, &mut out);
        assert_eq!(&out[..RATE], &mic[..RATE]);
        for end in [2 * RATE, 4 * RATE] {
            assert!(out[end - RATE / 5..end].iter().all(|v| v.abs() < 0.001));
        }
    }

    // Original generated music: a picked melody, bass ostinato and offbeat
    // noise hats. The independent near guitar has its own phase, harmonic
    // mix, detuning, articulation and pick time, even on unison targets.
    const INTRO: usize = 6;
    const TARGETS: usize = 24;
    struct Room {
        rate: u32,
        lag: usize,
        fir: &'static [(usize, f32)], // relative delays in samples, signed gains
        noise: f32,
        seed: u32,
        play_intro: bool,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Played {
        Right,
        Wrong,
        Skipped,
    }

    struct Take {
        reference: Vec<f32>,
        near: Vec<f32>,
        mic: Vec<f32>,
        beats: Vec<ExpectedBeat>,
        labels: Vec<Played>,
        spacing: usize,
    }

    fn key(i: usize) -> NoteKey {
        NoteKey {
            bar: i / 4,
            voice: 0,
            beat: (i % 4) as u16,
            note: 0,
        }
    }

    fn hz(p: u8) -> f32 {
        440.0 * 2f32.powf((p as f32 - 69.0) / 12.0)
    }

    fn take(room: &Room) -> Take {
        let rate = room.rate as usize;
        let spacing = 32 * rate / 100; // eighths at 93.75 BPM
        let len = (INTRO + TARGETS + 2) * spacing;
        let mut reference = vec![0.0; len];
        let mut near = vec![0.0; len];
        let mut rng = Noise(room.seed);
        let mut picks = Noise(room.seed ^ 0xf5bc125a);
        let mut beats = Vec::new();
        let mut labels = Vec::new();
        let pitches = [50, 52, 55, 57, 59, 62, 64, 67, 69];
        for b in 0..INTRO + TARGETS {
            let target = pitches[(rng.0 as usize >> 16) % pitches.len()];
            let phase = rng.next() * 2.0;
            let i = b.saturating_sub(INTRO);
            let label = match i % 4 {
                0 | 2 => Played::Right,
                1 => Played::Wrong,
                _ => Played::Skipped,
            };
            if b >= INTRO {
                beats.push(ExpectedBeat {
                    secs: (b * spacing) as f64 / rate as f64,
                    notes: vec![(key(i), target)],
                });
                labels.push(label);
            }
            // Some right notes compete with a louder fifth. Most wrong and
            // skipped notes have the exact chart pitch playing in the speaker.
            let competing = i.is_multiple_of(4) || matches!(i % 12, 5 | 11);
            let lead = TAU * hz(target + if competing { 7 } else { 0 });
            let bass = TAU * hz([38, 43, 45, 40][b % 4]);
            let volume = [0.88, 0.70, 1.0][(b / 4) % 3];
            let pick_at =
                b * spacing + room.lag + ((0.008 + 0.005 * picks.next()) * rate as f32) as usize;
            let played = if label == Played::Wrong {
                target + 1
            } else {
                target
            };
            let guitar = TAU * hz(played) * (1.0 + picks.next() * 0.003);
            let pick_phase = picks.next() * 2.8;
            let play = if b < INTRO {
                room.play_intro && b % 2 == 1
            } else {
                label != Played::Skipped
            };
            for j in 0..spacing {
                let t = j as f32 / rate as f32;
                let env =
                    (240.0 * t).min(1.0) * (-3.0 * t).exp() * ((0.30 - t) * 25.0).clamp(0.0, 1.0);
                let a = lead * t + phase;
                let melody = 0.39
                    * env
                    * (a.sin()
                        + 0.38 * (2.0 * a + 0.3).sin()
                        + 0.22 * (3.0 * a).sin()
                        + 0.13 * (5.0 * a).sin());
                let low = 0.095 * env * ((bass * t).sin() + 0.3 * (2.0 * bass * t).sin());
                let hat_t = (j % (spacing / 2)) as f32 / rate as f32;
                let hat = 0.16 * (-52.0 * hat_t).exp() * rng.next();
                reference[b * spacing + j] = volume * (melody + low + hat);
                if play && t < 0.25 {
                    let a = guitar * t + pick_phase + 0.11 * (TAU * 5.3 * t).sin();
                    let env =
                        (370.0 * t).min(1.0) * (-4.1 * t).exp() * ((0.25 - t) * 40.0).min(1.0);
                    near[pick_at + j] = 0.135
                        * env
                        * (a.sin() + 0.57 * (2.0 * a - 0.7).sin() + 0.28 * (4.0 * a + 0.4).sin());
                }
            }
        }
        let mut mic = near.clone();
        for (i, d) in mic.iter_mut().enumerate() {
            *d += room.noise * rng.next();
            for &(offset, gain) in room.fir {
                if let Some(j) = i.checked_sub(room.lag + offset) {
                    *d += reference[j] * gain;
                }
            }
        }
        Take {
            reference,
            near,
            mic,
            beats,
            labels,
            spacing,
        }
    }

    #[derive(Default, Debug)]
    struct Counts {
        tp: usize,
        fn_: usize,
        wrong_fp: usize,
        skipped_fp: usize,
        tn: usize,
    }

    fn counts(s: &PracticeSession, labels: &[Played]) -> Counts {
        assert_eq!(s.stats().notes_judged as usize, labels.len());
        let mut c = Counts::default();
        for (i, &label) in labels.iter().enumerate() {
            match (label, s.marks()[&key(i)]) {
                (Played::Right, true) => c.tp += 1,
                (Played::Right, false) => c.fn_ += 1,
                (Played::Wrong, true) => c.wrong_fp += 1,
                (Played::Skipped, true) => c.skipped_fp += 1,
                (_, false) => c.tn += 1,
            }
        }
        c
    }

    fn db(before: f64, after: f64) -> f64 {
        10.0 * (before / after.max(1e-20)).log10()
    }

    fn assess(room: Room) -> (Counts, Counts) {
        let take = take(&room);
        let rate = room.rate as f64;
        let session = || {
            PracticeSession::new(
                take.beats.clone(),
                rate,
                PracticeSettings {
                    latency_secs: room.lag as f64 / rate,
                    tolerance_secs: 0.04,
                    ..Default::default()
                },
            )
        };
        let (mut off, mut on, mut oracle) = (session(), session(), session());
        let mut dsp = BleedCanceller::new(room.rate);
        let mut clean = Vec::with_capacity(take.mic.len());
        let mut seen = 0;
        let mut dsp_time = std::time::Duration::ZERO;
        for n in [331, 997, 1, 613, 2501].into_iter().cycle() {
            let end = (seen + n).min(take.mic.len());
            let begin = clean.len();
            let timer = std::time::Instant::now();
            dsp.process(&take.mic[seen..end], &take.reference[seen..end], &mut clean);
            dsp_time += timer.elapsed();
            let emitted = end - dsp.pending_samples();
            assert_eq!(emitted, clean.len());
            if emitted > begin {
                // Identical anchors, settings, targets and captured microphone
                // for both arms. Only the input to on.feed() is processed.
                let now = emitted as f64 / rate;
                off.feed(&take.mic[begin..emitted], now, true);
                on.feed(&clean[begin..emitted], now, true);
                oracle.feed(&take.near[begin..emitted], now, true);
            }
            seen = end;
            if end == take.mic.len() {
                break;
            }
        }
        let (raw, filtered, isolated) = (
            counts(&off, &take.labels),
            counts(&on, &take.labels),
            counts(&oracle, &take.labels),
        );
        let (mut raw_echo, mut residual, mut near_power, mut near_error, mut near_cross) =
            (0.0, 0.0, 0.0, 0.0, 0.0);
        let (mut cold_echo, mut cold_residual, mut raw_near_error) = (0.0, 0.0, 0.0);
        // Same continuous take and model (no isolated-echo training/rerun).
        // 250 ms from mic arrival on each beat, including the attack. Report
        // skipped-beat ERLE both excluding and including unplayed intro beats.
        for b in 0..INTRO + TARGETS {
            let label = if b >= INTRO {
                take.labels[b - INTRO]
            } else if room.play_intro && b % 2 == 1 {
                continue;
            } else {
                Played::Skipped
            };
            let start = b * take.spacing + room.lag;
            let range = start..start + room.rate as usize / 4;
            for ((&d, &y), &g) in take.mic[range.clone()]
                .iter()
                .zip(&clean[range.clone()])
                .zip(&take.near[range])
            {
                let (d, y, g) = (f64::from(d), f64::from(y), f64::from(g));
                if label == Played::Skipped {
                    assert_eq!(g, 0.0);
                    cold_echo += d * d;
                    cold_residual += y * y;
                    if b >= INTRO {
                        raw_echo += d * d;
                        residual += y * y;
                    }
                } else {
                    near_power += g * g;
                    raw_near_error += (d - g) * (d - g);
                    near_error += (y - g) * (y - g);
                    near_cross += y * g;
                }
            }
        }
        let erle = db(raw_echo, residual);
        let with_intro = db(cold_echo, cold_residual);
        let off_snr = db(near_power, raw_near_error);
        let snr = db(near_power, near_error);
        let gain = near_cross / near_power;
        eprintln!(
            "seed {:#x}, {} Hz, lag {}: off {raw:?}; on {filtered:?}; isolated {isolated:?}; skipped ERLE {erle:.2} dB ({with_intro:.2} dB incl. intro); played SNR {off_snr:.2} -> {snr:.2} dB, gain {gain:.4}; DSP {dsp_time:.1?} / {:.2}s",
            room.seed,
            room.rate,
            room.lag,
            seen as f64 / rate
        );
        assert_eq!(isolated.tp + isolated.tn, TARGETS, "invalid chart fixture");
        assert!(erle > 16.0, "skipped ERLE: {erle:.2} dB");
        assert!(
            snr > 8.0 && (0.82..1.18).contains(&gain),
            "guitar preservation: {snr:.2} dB, gain {gain:.3}"
        );
        assert!(filtered.tp >= TARGETS / 2 - 1 && filtered.tp > raw.tp);
        // A residual can be weak but still pitched: a rest need not improve
        // as much as a wrong played note. Require fewer false credits overall
        // without regressing either subgroup; report them separately above.
        assert!(filtered.wrong_fp <= raw.wrong_fp && filtered.skipped_fp <= raw.skipped_fp);
        assert!(filtered.wrong_fp + filtered.skipped_fp < raw.wrong_fp + raw.skipped_fp);
        assert!(filtered.tp + filtered.tn >= raw.tp + raw.tn + 7);
        (raw, filtered)
    }

    #[test]
    fn musical_room_a_improves_practice_marks() {
        let (off, on) = assess(Room {
            rate: 48_000,
            lag: 2267,
            seed: 0x2dd092f3,
            noise: 0.0008,
            play_intro: false,
            fir: &[
                (0, 0.55),
                (1, 0.23),
                (5, -0.07),
                (91, -0.16),
                (275, 0.09),
                (1163, 0.008),
            ],
        });
        assert!(on.wrong_fp < off.wrong_fp && on.skipped_fp < off.skipped_fp);
    }

    #[test]
    fn musical_room_b_held_out() {
        // Different rate/score/phase, much later inverted/colored path, more
        // mic noise, and a guitarist already playing during half of the intro.
        assess(Room {
            rate: 44_100,
            lag: 6049,
            seed: 0x98bcd607,
            noise: 0.0024,
            play_intro: true,
            fir: &[
                (0, -0.38),
                (2, -0.24),
                (6, -0.09),
                (143, 0.16),
                (307, -0.085),
                (839, 0.014),
            ],
        });
    }
}
