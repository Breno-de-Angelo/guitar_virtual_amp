//! Convert the actually traversed score interval of each UI batch to the
//! continuous sample clock. A pass boundary is queued behind its last beat:
//! an input buffer arriving after the wrap still belongs to the right pass.

use std::collections::VecDeque;

use super::{ExpectedBeat, HISTORY_SECS, PracticeSession, PracticeSettings, SEEK_JUMP_SECS, TimingSummary};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LoopClock {
    pub start: f64,
    pub end: f64,
    /// The audio player's wrap counter, not the UI's last scored pass.
    pub passes: u32,
}

#[derive(Clone, Copy)]
pub(super) struct DueBeat {
    pub index: usize,
    /// Ideal attack time on the input clock, including device latency.
    pub center: f64,
    pub tolerance: f64,
    /// Input samples per score second around this beat (speed and sync included).
    pub slope: f64,
    /// The loop end (score seconds) when looping: audio past it is the next pass.
    pub loop_end: Option<f64>,
    /// Identifies the played occurrence when a contour outlives a wrap.
    pub pass: u64,
}

impl DueBeat {
    /// The input sample index at which score time `secs` was (or will be) played,
    /// latency included: this beat's own position plus `slope` samples per score second.
    pub(super) fn index_of(self, beat_secs: f64, secs: f64, slope: f64) -> f64 {
        self.center + (secs - beat_secs) * slope
    }
}

impl DueBeat {
    /// Diagnose attacks just outside the scoring window, not arbitrary
    /// notes elsewhere in the song. Adds at most 80 ms of real look-ahead.
    pub(super) fn observation_radius(self, rate: f64) -> f64 {
        self.tolerance + 0.080 * rate
    }
}

#[derive(Clone, Copy)]
enum Event {
    Beat(DueBeat),
    EndPass(u32),
}

/// A traversed piece of one pass, before adding input latency. Keep these only
/// for expressive grading: releases, link arrivals and ghost references can
/// be in a different sync segment from the attack.
struct ContourSpan {
    pass: u64,
    start_score: f64,
    end_score: f64,
    end_sample: f64,
    slope: f64,
}

#[derive(Default)]
pub(super) struct Clock {
    pass: u64,
    contours: VecDeque<ContourSpan>,
    last_score: Option<f64>,
    last_loop: Option<LoopClock>,
    next: usize,
    /// Last score anchor, expected input index there (latency included),
    /// samples/score-second, and the current tolerance in samples.
    projection: Option<(f64, f64, f64, f64)>,
    first_in_loop: Option<f64>,
    pending: VecDeque<Event>,
    finished: VecDeque<(u32, Option<f32>)>,
    /// Score end of the latest wrap (also inferred ones, without a declared loop).
    last_wrap_end: Option<f64>,
}

impl Clock {
    /// The latest measured samples per score second (the first batch only guesses speed).
    pub(super) fn current_slope(&self) -> Option<f64> {
        self.projection.map(|p| p.2)
    }

    /// The end of the pass a not-yet-closed beat belongs to, once a wrap is queued after it.
    pub(super) fn pending_wrap_end(&self) -> Option<f64> {
        self.pending.iter().any(|e| matches!(e, Event::EndPass(_))).then_some(self.last_wrap_end).flatten()
    }
    fn seek(&mut self, beats: &[ExpectedBeat], secs: f64) {
        self.next = beats.partition_point(|b| b.secs < secs - 1e-8);
    }

    /// Interpolate within the requested pass. For a future deadline, project
    /// from the *end* of its last observed span, never from the note's attack.
    fn contour_frame(&self, pass: u64, secs: f64) -> Option<f64> {
        let i = self.contours.partition_point(|s| (s.pass, s.end_score) < (pass, secs));
        let span = match self.contours.get(i) {
            Some(s) if s.pass == pass => s,
            _ => self.contours.get(i.checked_sub(1)?)?,
        };
        (span.pass == pass && secs >= span.start_score - 1e-8)
            .then(|| span.end_sample + (secs - span.end_score) * span.slope)
    }
}

impl PracticeSession {
    /// Map every crossed beat, rather than waiting to reconstruct its score
    /// time later (when speed, backing sync or even loop pass may differ).
    fn queue_span(
        &mut self,
        start: (f64, f64),
        until: f64,
        slope: f64,
        exclusive: bool,
        loop_end: Option<f64>,
    ) {
        let latency = self.settings.latency_secs * self.sample_rate;
        let tolerance = self.settings.tolerance_secs.max(0.0) * self.sample_rate;
        let clock = &mut self.clock;
        if self.techniques.enabled() && until > start.0
            && clock.contours.back().is_none_or(|s| s.pass != clock.pass || until > s.end_score)
        {
            clock.contours.push_back(ContourSpan {
                pass: clock.pass,
                start_score: start.0,
                end_score: until,
                end_sample: start.1 + (until - start.0) * slope,
                slope,
            });
        }
        while let Some(b) = self.beats.get(clock.next) {
            let past_end = if exclusive {
                b.secs >= until - 1e-8
            } else {
                b.secs > until + 1e-8
            };
            if past_end {
                break;
            }
            let center = start.1 + latency + (b.secs - start.0) * slope;
            clock.pending.push_back(Event::Beat(DueBeat {
                index: clock.next,
                center,
                tolerance,
                slope,
                loop_end,
                pass: clock.pass,
            }));
            clock.next += 1;
        }
    }

    /// Apply the measured interval to the original latency-compensated attack.
    pub(super) fn contour_index(&self, due: DueBeat, secs: f64) -> Option<f64> {
        let source = self.clock.contour_frame(due.pass, self.beats[due.index].secs)?;
        let target = self.clock.contour_frame(due.pass, secs)?;
        Some(due.center + (target - source))
    }
}

impl Clock {
    /// Anticipate a neighboring beat whose *early* credit window can
    /// already be audible, even if its score time hasn't crossed a UI
    /// anchor yet (notably with a large negative latency correction).
    pub(super) fn next_window(&self, beats: &[ExpectedBeat]) -> Option<(f64, f64)> {
        if let Some(queued) = self.pending.iter().find_map(|e| match e {
            Event::Beat(b) => Some(*b),
            Event::EndPass(_) => None,
        }) {
            return Some((queued.center, queued.tolerance));
        }
        let (score, sample, slope, tolerance) = self.projection?;
        let mut secs = beats.get(self.next).map(|b| b.secs);
        if let Some(l) = self.last_loop
            && score < l.end
            && secs.is_none_or(|s| s >= l.end - 1e-8)
        {
            secs = self.first_in_loop.map(|first| l.end + first - l.start);
        }
        let center = sample + (secs? - score) * slope;
        Some((center, tolerance))
    }

    /// Neighboring expectations for the same string sound share a border
    /// at their midpoint. One attack on beat two isn't also a late beat one.
    pub(super) fn next_competitor(&self, beats: &[ExpectedBeat], pitch: u8, before: f64) -> Option<f64> {
        for event in &self.pending {
            if let Event::Beat(b) = event {
                if b.center >= before {
                    break;
                }
                if beats[b.index]
                    .notes
                    .iter()
                    .any(|&(_, p)| p == pitch || p == super::RHYTHM_ONLY || pitch == super::RHYTHM_ONLY)
                {
                    return Some(b.center);
                }
            }
        }
        None
    }
}

impl PracticeSession {
    /// Entries become available in order, only after all audible notes up
    /// to the exclusive loop end have been judged. No wall-clock timeout.
    pub(crate) fn take_finished_pass(&mut self) -> Option<(u32, Option<f32>)> {
        self.clock.finished.pop_front()
    }

    /// A loop has wrapped but some of that pass's input has yet to arrive.
    pub fn settling(&self) -> bool {
        self.drums.as_ref().is_some_and(|d| d.settling())
            || self.clock.pending.iter().any(|e| matches!(e, Event::EndPass(_)))
    }

    /// Supply the transport's actual range/counter, so `feed` can tell a
    /// real wrap from a backward seek. Speed is a hint for the first batch;
    /// later batches use the actual score and sample positions.
    pub(crate) fn set_transport(&mut self, speed: f64, looping: Option<LoopClock>) {
        if self.transport.and_then(|(_, l)| l).map(|l| (l.start, l.end)) != looping.map(|l| (l.start, l.end)) {
            self.last_pass = None;
            self.comparison.latest = None;
        }
        self.transport = Some((speed, looping));
    }

    /// Feeds the analysis samples ending at `score`. With just a score
    /// clock, backwards jumps are treated as wraps, as in the original API.
    pub fn feed(&mut self, samples: &[f32], score: f64, playing: bool) {
        // A drum track has its own attack clock (no pitch, no onset engine).
        if let Some(mut drums) = self.drums.take() {
            drums.feed(self, samples, score, playing);
            self.drums = Some(drums);
            return;
        }
        let infer_wrap = self.transport.is_none();
        let (speed, looping) = self.transport.unwrap_or((1.0, None));
        if !playing || !score.is_finite() {
            if self.clock.last_score.is_some() {
                self.clear_history();
            }
            return;
        }
        if samples.is_empty() {
            return;
        }
        let rate = self.sample_rate;
        let dt = samples.len() as f64 / rate * speed.clamp(0.05, 8.0);
        let previous = self.clock.last_score;
        let range = |l: LoopClock| (l.start, l.end);
        let changed = looping.map(range) != self.clock.last_loop.map(range);
        let mut wrap = looping.and_then(|l| {
            let old = self.clock.last_loop?;
            let n = l.passes.checked_sub(old.passes)?;
            (!changed && n > 0 && l.end > l.start).then_some((l, n))
        });
        if infer_wrap
            && let Some(last) = previous
            && score < last - 0.05
        {
            wrap = Some((
                LoopClock {
                    start: score,
                    end: last + dt,
                    passes: 1,
                },
                1,
            ));
        }
        // A seek jumps in score time with no matching distance on the sample
        // clock. Don't score the skipped section, or splice audio across it.
        let traveled = previous.map(|last| score - last + wrap.map_or(0.0, |(l, n)| (l.end - l.start) * f64::from(n)));
        if changed || traveled.is_some_and(|d| d < -0.0001 || d > SEEK_JUMP_SECS + 2.0 * dt) {
            self.clear_history();
            wrap = None;
        }
        self.comparison.configure(looping.map(|l| (l.start, l.end, speed, self.settings)), looping.map_or(0, |l| l.passes));
        let mut start = self.clock.last_score.unwrap_or(score - dt);
        if self.clock.last_score.is_none() {
            self.clock.seek(&self.beats, start);
            self.clock.first_in_loop = looping.and_then(|l| {
                let i = self.beats.partition_point(|b| b.secs < l.start - 1e-8);
                self.beats.get(i).filter(|b| b.secs < l.end - 1e-8).map(|b| b.secs)
            });
            self.pass_timing = TimingSummary::default();
        }
        let mut at = (self.first_index + self.samples.len() as u64) as f64;
        let distance = score - start + wrap.map_or(0.0, |(l, n)| (l.end - l.start) * f64::from(n));
        let slope = if distance > 1e-8 {
            samples.len() as f64 / distance
        } else {
            rate / speed.max(0.05)
        };
        let PracticeSettings {
            latency_secs,
            tolerance_secs,
            ..
        } = self.settings;
        let tolerance = tolerance_secs.max(0.0) * rate;
        if let Some((l, _)) = wrap {
            self.clock.last_wrap_end = Some(l.end);
        }
        if let Some((l, n)) = wrap {
            for pass in l.passes - (n - 1)..=l.passes {
                self.queue_span((start, at), l.end, slope, true, Some(l.end));
                self.clock.pending.push_back(Event::EndPass(pass));
                self.clock.pass += 1;
                at += (l.end - start) * slope;
                start = l.start;
                self.clock.seek(&self.beats, start);
            }
        }
        self.queue_span((start, at), score, slope, false, looping.map(|l| l.end));
        self.clock.last_score = Some(score);
        self.clock.last_loop = looping;

        self.samples.extend(samples);
        // Long bends and slides need their whole contour in the history.
        let drop = self.samples.len().saturating_sub((HISTORY_SECS.max(self.techniques.history_secs) * rate) as usize);
        self.samples.drain(..drop);
        self.first_index += drop as u64;
        // Spans date playback before round-trip latency; retain them as long
        // as the corresponding delayed audio can still be in the history.
        let oldest = self.first_index as f64 - latency_secs.max(0.0) * rate;
        while self.clock.contours.front().is_some_and(|s| s.end_sample < oldest) {
            self.clock.contours.pop_front();
        }
        self.onsets.feed(&self.samples, self.first_index);
        let end = (self.first_index + self.samples.len() as u64) as f64;
        self.clock.projection = Some((score, end + latency_secs * rate, slope, tolerance));
        while self.finish_advice(end) {
            let Some(&event) = self.clock.pending.front() else { break };
            match event {
                Event::Beat(b) => {
                    if self.ready_at(b) > end {
                        break;
                    }
                    self.clock.pending.pop_front();
                    if b.center + b.tolerance >= self.first_index as f64 {
                        self.judge(b);
                    }
                }
                Event::EndPass(pass) => {
                    self.clock.pending.pop_front();
                    let summary = std::mem::take(&mut self.pass_timing);
                    let accuracy = (summary.judged > 0).then(|| summary.matched as f32 / summary.judged as f32);
                    self.last_pass = Some(summary);
                    self.run.comparison = self.comparison.finish(pass);
                    // The UI drains this every feed. Also bound it for API
                    // callers that only inspect marks and never run a trainer.
                    if self.clock.finished.len() == 32 {
                        self.clock.finished.pop_front();
                    }
                    self.clock.finished.push_back((pass, accuracy));
                }
            }
        }
    }
}
