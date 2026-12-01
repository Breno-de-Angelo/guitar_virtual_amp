//! Mono looper. The callback owns the transport, not the allocation. Prepared
//! sessions can travel through chain rebuilds without copying any sample data.
mod export;
mod session;
#[cfg(test)]
mod tests;

use crate::backend::pedals::pedal::Pedal;
use crate::shared::pedals::{
    LOOPER_LAYERS, LOOPER_MAX_SECONDS, LooperCommand as Cmd, LooperParams, PedalDescription,
};
use session::Storage;
pub use session::{LooperIssue, LooperSession, LooperStatus};

#[derive(Clone, Copy, Default)]
struct Span {
    start: usize,
    written: usize,
}

impl Span {
    // A punch visits consecutive frames in a circle. No bitmap, zero-fill or
    // old-take subtraction is needed, even when reusing a discarded redo slot.
    fn contains(self, frame: usize, len: usize) -> bool {
        self.written == len
            || (if frame >= self.start {
                frame - self.start
            } else {
                len - self.start + frame
            }) < self.written
    }
}

#[derive(Clone, Copy)]
struct View {
    status: LooperStatus,
    spans: [Span; LOOPER_LAYERS],
    fade: usize,
}

impl Default for View {
    fn default() -> Self {
        Self {
            status: LooperStatus::default(),
            spans: [Span::default(); LOOPER_LAYERS],
            fade: 0,
        }
    }
}

impl View {
    fn first_phase(&self) -> usize {
        if self.status.reverse {
            self.status.length_samples.saturating_sub(1) * 2
        } else {
            0
        }
    }

    // Integer half-frame units: no fractional drift, including at the seam.
    fn advance(&self, phase: usize) -> usize {
        let period = 2 * self.status.length_samples;
        let step = if self.status.half_speed { 1 } else { 2 };
        if self.status.reverse {
            if phase >= step {
                phase - step
            } else {
                phase + period - step
            }
        } else {
            let next = phase + step;
            if next >= period { next - period } else { next }
        }
    }

    fn at_frame(&self, storage: &Storage, frame: usize) -> f64 {
        let s = &self.status;
        let mut sum = 0.0;
        for k in 0..s.layers {
            if k == 0 || self.spans[k].contains(frame, s.length_samples) {
                sum += storage.read(k, frame) as f64 * f64::from(s.levels[k]);
            }
        }
        let edge = frame.min(s.length_samples - 1 - frame);
        if edge < self.fade {
            sum * edge as f64 / self.fade as f64
        } else {
            sum
        }
    }

    fn wet(&self, storage: &Storage, phase: usize) -> f64 {
        let frame = phase / 2;
        let mut wet = self.at_frame(storage, frame);
        if phase % 2 != 0 {
            let next = if frame + 1 == self.status.length_samples {
                0
            } else {
                frame + 1
            };
            wet = (wet + self.at_frame(storage, next)) * 0.5;
        }
        wet
    }

    fn mix(&self, storage: &Storage, phase: usize, dry: i16) -> i16 {
        // Clamp once, *after* summing every layer and the dry monitor.
        (self.wet(storage, phase) + f64::from(dry))
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
    }
}

#[derive(Clone, Copy)]
struct Punch {
    timing: (u32, f32, u32),
    bars: u8,
    frames: usize,
}

#[derive(Default)]
struct Engine {
    view: View,
    pending: Option<Punch>,
    phase: usize,
    last_transport: Option<(Cmd, u64)>,
    last_edit: u64,
}

fn recording_target(p: &LooperParams) -> Result<usize, LooperIssue> {
    let (rate, bpm, beats) = p.timing;
    if rate == 0 {
        return Err(LooperIssue::SampleRate);
    }
    if p.bars == 0 {
        let seconds = if p.max_loop_seconds.is_finite() {
            p.max_loop_seconds
        } else {
            30.0
        };
        let n =
            (f64::from(seconds.clamp(0.0, LOOPER_MAX_SECONDS as f32)) * f64::from(rate)).round();
        return Ok((n as usize).max(1));
    }
    if !matches!(p.bars, 1 | 2 | 4) || !bpm.is_finite() || bpm <= 0.0 || beats == 0 {
        return Err(LooperIssue::Meter);
    }
    let n = 60.0 * f64::from(rate) * f64::from(beats) * f64::from(p.bars) / f64::from(bpm);
    if n.round() > f64::from(LOOPER_MAX_SECONDS) * f64::from(rate) {
        return Err(LooperIssue::TooLong);
    }
    Ok((n.round() as usize).max(1))
}

impl Engine {
    fn reset_audio(&mut self) {
        let s = &mut self.view.status;
        s.length_samples = 0;
        s.layers = 0;
        s.redo_layers = 0;
        s.target_samples = 0;
        s.bars = 0;
        self.view.fade = 0;
        self.phase = 0;
    }

    fn seal_base(&mut self) {
        let s = &mut self.view.status;
        // Leave diagnostic/tiny loops in exact sample order; otherwise fade
        // both ends in place *at read time*, never shortening the period.
        self.view.fade = if s.length_samples < 8 {
            0
        } else {
            ((f64::from(s.sample_rate) * 0.004).round() as usize)
                .max(1)
                .min((s.length_samples - 1) / 2)
        };
        s.layers = usize::from(s.length_samples > 0);
        self.phase = self.view.first_phase();
    }

    fn begin_take(&mut self, punch: Punch) {
        self.reset_audio();
        self.view.status.armed = false;
        let s = &mut self.view.status;
        (s.sample_rate, s.bpm, s.beats_per_bar) = punch.timing;
        s.target_samples = punch.frames;
        s.bars = punch.bars;
        s.command = Cmd::Record;
        s.issue = None;
    }

    fn transport(
        &mut self,
        next: Cmd,
        p: &LooperParams,
        capacity: usize,
    ) -> Result<(), LooperIssue> {
        let prev = self.view.status.command;
        if next == Cmd::Record {
            // Validate *before* replacing a good loop. Fixed bars may exceed
            // the free-length knob, but never get silently cut at 60 seconds.
            let target = recording_target(p)?;
            if target > capacity {
                return Err(LooperIssue::Capacity);
            }
            let punch = Punch {
                timing: p.timing,
                bars: p.bars,
                frames: target,
            };
            if p.bars != 0 && p.next_bar {
                // Do not consume pre-roll or erase an existing bank just to arm.
                self.pending = Some(punch);
                self.view.status.armed = true;
            } else {
                self.pending = None;
                self.begin_take(punch);
            }
            return Ok(());
        }
        if self.pending.take().is_some() {
            self.view.status.armed = false;
            // Stop while armed is Cancel: leave the previous transport alone.
            if next == Cmd::Stop {
                return Ok(());
            }
        }
        if next == Cmd::Clear {
            self.reset_audio();
            self.view.status.command = Cmd::Idle;
            return Ok(());
        }
        if next == Cmd::Overdub && (self.view.status.reverse || self.view.status.half_speed) {
            return Err(LooperIssue::OverdubMode);
        }
        if prev == Cmd::Record {
            if self.view.status.bars != 0 {
                if matches!(next, Cmd::Play | Cmd::Overdub) {
                    return Err(LooperIssue::FixedInProgress);
                }
                self.reset_audio(); // Stop/Idle explicitly cancels an unfinished fixed take.
            } else {
                self.seal_base();
                self.view.status.command = Cmd::Play;
            }
        }
        if prev == Cmd::Overdub && next != Cmd::Overdub {
            let k = self.view.status.layers - 1;
            if self.view.spans[k].written == 0 {
                self.view.status.layers -= 1;
            }
        }
        if matches!(next, Cmd::Play | Cmd::Overdub) && !matches!(prev, Cmd::Play | Cmd::Overdub) {
            self.phase = self.view.first_phase();
        }
        let s = &mut self.view.status;
        if next == Cmd::Overdub {
            if prev == Cmd::Overdub {
                return Ok(());
            }
            if s.layers == 0 {
                return Err(LooperIssue::Empty);
            }
            if s.layers == LOOPER_LAYERS {
                return Err(LooperIssue::Full);
            }
            // Switching from half speed may leave the playhead on a half frame.
            self.phase &= !1;
            self.view.spans[s.layers] = Span {
                start: self.phase / 2,
                written: 0,
            };
            s.layers += 1;
            s.redo_layers = 0;
        }
        s.command = if next == Cmd::Play && s.layers == 0 {
            Cmd::Idle
        } else {
            next
        };
        Ok(())
    }

    fn edit(&mut self, redo: bool) -> Result<(), LooperIssue> {
        let s = &mut self.view.status;
        if s.is_writing() {
            return Err(LooperIssue::Writing);
        }
        if redo {
            if s.redo_layers == 0 {
                return Err(LooperIssue::NoRedo);
            }
            s.layers += 1;
            s.redo_layers -= 1;
            if s.command == Cmd::Idle {
                s.command = Cmd::Play;
                self.phase = self.view.first_phase();
            }
        } else {
            if s.layers == 0 {
                return Err(LooperIssue::Empty);
            }
            s.layers -= 1;
            s.redo_layers += 1;
            if s.layers == 0 {
                s.command = Cmd::Idle;
                self.phase = 0;
            }
        }
        Ok(())
    }

    fn sync(&mut self, p: &LooperParams, store: &Storage) {
        let transport = (p.command, p.transport_id);
        let new_transport = self.last_transport.is_none_or(|(cmd, id)| {
            p.transport_id > id || (id == 0 && p.transport_id == 0 && p.command != cmd)
        });
        let new_edit = p.edit.0 > self.last_edit;
        let levels = std::array::from_fn(|i| {
            let x = p.levels[i];
            if p.muted[i] {
                0.0
            } else if x.is_finite() {
                x.clamp(0.0, 2.0)
            } else {
                1.0
            }
        });
        let s = &self.view.status;
        if !new_transport
            && !new_edit
            && (s.half_speed, s.reverse, s.levels) == (p.half_speed, p.reverse, levels)
        {
            return;
        }
        store.begin_edit();
        let s = &mut self.view.status;
        // Do not keep blending adjacent frames forever after leaving half speed
        // on an odd half-frame. Normal playback always visits original samples.
        if s.half_speed && !p.half_speed {
            self.phase &= !1;
        }
        s.levels = levels;
        s.reverse = p.reverse;
        s.half_speed = p.half_speed;
        s.issue = None;
        if s.command == Cmd::Overdub && (p.reverse || p.half_speed) {
            // Changing playback mode punches out first. Never write backwards.
            let _ = self.transport(Cmd::Play, p, store.capacity);
        }
        if new_transport {
            self.last_transport = Some(transport);
            let capacity = if p.next_bar && p.bars > 0 {
                p.session.as_ref().map_or(store.capacity, |s| s.0.capacity)
            } else {
                store.capacity
            };
            let result = self.transport(p.command, p, capacity);
            self.view.status.issue = result.err();
        }
        if new_edit {
            self.last_edit = p.edit.0;
            let result = self.edit(p.edit.1);
            self.view.status.issue = result.err();
        }
        store.publish_phase(self.phase);
        store.finish_edit(&self.view);
    }

    fn sample(&mut self, input: i16, store: &Storage) -> i16 {
        let s = &mut self.view.status;
        match s.command {
            Cmd::Record => {
                store.write(0, s.length_samples, i64::from(input));
                s.length_samples += 1;
                if s.length_samples == s.target_samples {
                    store.begin_edit();
                    self.seal_base();
                    self.view.status.command = Cmd::Play;
                    self.view.status.issue = None;
                    store.finish_edit(&self.view);
                } else {
                    store.set_length(s.length_samples);
                }
                input
            }
            Cmd::Play | Cmd::Overdub if s.layers > 0 => {
                let output = self.view.mix(store, self.phase, input);
                let s = &self.view.status;
                if s.command == Cmd::Overdub {
                    let k = s.layers - 1;
                    let frame = self.phase / 2;
                    let span = &mut self.view.spans[k];
                    let prior = if span.written == s.length_samples {
                        store.read(k, frame)
                    } else {
                        span.written += 1;
                        0
                    };
                    // Preserve headroom inside a take, not just between takes.
                    store.write(k, frame, prior.saturating_add(i64::from(input)));
                }
                self.phase = self.view.advance(self.phase);
                output
            }
            _ => input,
        }
    }
}

pub struct Looper {
    params: LooperParams,
    session: Option<LooperSession>,
    engine: Option<Engine>,
    live: bool,
}

impl Looper {
    /// Live attach never allocates; a missing preparation is dry pass-through.
    /// Offline instances have independent storage, even for a live description.
    pub(super) fn new(mut params: LooperParams, live: bool) -> Self {
        if !live {
            params.session = None;
            params.take_session = None;
            params.next_bar = false; // an isolated/offline chain has no metronome
        }
        let session = if live {
            params
                .current_session()
                .or(params.session.as_ref())
                .cloned()
        } else {
            None
        };
        let mut this = Self {
            params,
            session,
            engine: None,
            live,
        };
        this.configure();
        this
    }

    fn configure(&mut self) {
        if !self.live
            && self.params.command == Cmd::Record
            && self
                .engine
                .as_ref()
                .is_none_or(|e| e.last_transport != Some((Cmd::Record, self.params.transport_id)))
            && let Ok(frames) = recording_target(&self.params)
            && self.session.as_ref().is_none_or(|s| s.0.capacity < frames)
        {
            // Offline Record setup only; reserve the requested take, not a
            // minute for every render/channel. Never resize in apply_effect.
            self.detach();
            self.session = LooperSession::isolated(&self.params);
        }
        self.attach();
        if let (Some(session), Some(engine)) = (&self.session, &mut self.engine) {
            engine.sync(&self.params, &session.0);
        }
    }

    fn attach(&mut self) {
        // Rebuilds construct the replacement before dropping its predecessor.
        // Checkout is bounded/nonblocking; an overlapping renderer never writes.
        if self.engine.is_none()
            && let Some(session) = &self.session
        {
            self.engine = session.0.engines.pop();
            if let Some(engine) = &mut self.engine {
                engine.sync(&self.params, &session.0);
            }
        }
    }

    fn detach(&mut self) {
        if let (Some(session), Some(engine)) = (&self.session, self.engine.take()) {
            let result = session.0.engines.push(engine);
            debug_assert!(result.is_ok());
        }
    }
}

impl Drop for Looper {
    fn drop(&mut self) {
        self.detach();
    }
}

impl Pedal for Looper {
    fn downbeat(&mut self, beat: crate::backend::pedals::pedal::Downbeat) {
        let crate::backend::pedals::pedal::Downbeat {
            rate,
            bpm,
            beats,
            residual,
        } = beat;
        self.attach();
        if self.params.next_bar && self.params.bars > 0 && self.session != self.params.session {
            // New storage was prepared off-thread for a longer replacement.
            // Keep the previous writer (and audio) right up to this sample;
            // only transfer to the larger bank if the punch is accepted.
            if let (Some(engine), Some(old)) = (&mut self.engine, &self.session)
                && engine
                    .pending
                    .is_some_and(|p| p.timing == (rate, bpm, beats))
            {
                old.0.begin_edit();
                engine.pending = None;
                engine.view.status.armed = false;
                old.0.finish_edit(&engine.view);
                self.detach();
                self.session = self.params.session.clone();
                self.attach();
            }
        }
        let (Some(engine), Some(session)) = (&mut self.engine, &self.session) else {
            return;
        };
        let Some(mut punch) = engine.pending.take() else {
            return;
        };
        let store = &session.0;
        store.begin_edit();
        if (rate, bpm, beats) == punch.timing {
            let exact =
                f64::from(rate) * 60.0 * f64::from(beats) * f64::from(punch.bars) / f64::from(bpm);
            punch.frames = (exact + residual).round().clamp(1.0, store.capacity as f64) as usize;
            engine.begin_take(punch);
        } else {
            // Prepared storage and displayed bar count referred to another clock.
            // Never silently start a clipped or differently timed replacement.
            engine.view.status.armed = false;
            engine.view.status.issue = Some(LooperIssue::ClockChanged);
        }
        store.finish_edit(&engine.view);
    }

    fn apply_effect(&mut self, input: i16) -> i16 {
        if self.engine.is_none() {
            self.attach();
        }
        match (&mut self.engine, &self.session) {
            (Some(engine), Some(s)) => {
                let output = engine.sample(input, &s.0);
                s.0.publish_phase(engine.phase);
                output
            }
            _ => input,
        }
    }

    fn process_block(&mut self, block: &mut [i16]) {
        // Transport can change only at a description boundary, except for
        // Record automatically sealing during a block. Idle/bypassed banks
        // need no per-frame branch or atomic read at all.
        if self.engine.is_none() {
            self.attach();
        }
        let (Some(engine), Some(session)) = (&mut self.engine, &self.session) else {
            return;
        };
        if matches!(
            engine.view.status.command,
            Cmd::Idle | Cmd::Stop | Cmd::Clear
        ) {
            return;
        }
        for sample in block {
            *sample = engine.sample(*sample, &session.0);
        }
        // The UI sees the real playhead at each rendered block, not a wall clock.
        session.0.publish_phase(engine.phase);
    }

    fn update_in_place(&mut self, description: &PedalDescription) -> bool {
        let PedalDescription::Looper(p) = description else {
            return false;
        };
        // Same discriminant at the same index does not imply the same pedal.
        let target_session = p.current_session().or(p.session.as_ref());
        if self.live && target_session != self.session.as_ref() {
            // Arming/growing the bank or swapping two loopers doesn't require
            // a new boxed pedal in the callback. Take the prepared writer.
            self.detach();
            self.session = target_session.cloned();
        }
        self.params = p.clone();
        if !self.live {
            self.params.session = None;
            self.params.take_session = None;
            self.params.next_bar = false;
        }
        self.configure();
        true
    }
}
