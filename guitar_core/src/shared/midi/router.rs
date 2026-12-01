//! One controller connection's deterministic state. No device, rig, UI clock or settings writes.
//! Apply commands in order: releases precede dispatch; distinct matches fire in profile order.
//! Learn only proposes an edit. The caller persists it and disarms Learn before the next event.

use std::collections::HashSet;

use super::wire::{ClockTracker, MidiEvent};
use super::{MidiAction, MidiBinding, MidiProfile, MidiTrigger, ProgramAddress, SwitchMode};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Learn {
    Binding(MidiAction),
    Program { slot: usize },
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MidiMonitor {
    /// Last valid event, including real-time traffic, whether or not the profile follows it.
    pub last: Option<MidiEvent>,
    /// Last channel message (including PC); incoming clocks don't overwrite it.
    pub control: Option<(MidiTrigger, u8)>,
    /// Bank as it stood at the last PC, not a prediction based on subsequent bank CCs.
    pub program: Option<ProgramAddress>,
    /// Measured external clock, even in monitor-only mode. None until the tracker locks.
    pub bpm: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Fire(MidiAction),
    Gate(MidiAction, bool),
    LoadSlot(usize),
    /// Native parameter units and ramp duration in milliseconds. No DSP ramp runs here.
    Value(MidiAction, f32, u16),
    Tempo(f32),
    Transport(bool),
    Learned(MidiAction, MidiTrigger),
    Mapped(ProgramAddress, usize),
}

/// A PC is an impulse even when its program number is zero. A note release is always zero
/// (normalized by the decoder), whereas a CC switch splits its range at the midpoint.
fn down(trigger: MidiTrigger, value: u8) -> bool {
    match trigger {
        MidiTrigger::ControlChange { .. } => value >= 64,
        MidiTrigger::Note { .. } => value != 0,
        MidiTrigger::ProgramChange { .. } => true,
    }
}

#[derive(Default)]
struct Switches {
    cc: [u128; 16],
    note: [u128; 16],
}

impl Switches {
    /// One bit per physical switch, not one per destination. Called only with valid input.
    fn rising(&mut self, trigger: MidiTrigger, pressed: bool) -> bool {
        let (bits, number) = match trigger {
            MidiTrigger::ControlChange { channel, controller } => (&mut self.cc[channel as usize], controller),
            MidiTrigger::Note { channel, note } => (&mut self.note[channel as usize], note),
            MidiTrigger::ProgramChange { .. } => return true,
        };
        let mask = 1_u128 << number;
        let was_down = *bits & mask != 0;
        if pressed {
            *bits |= mask;
        } else {
            *bits &= !mask;
        }
        pressed && !was_down
    }
}

struct Held {
    binding: MidiBinding,
    row: usize,
}

impl Held {
    /// An unchanged profile costs one lookup per held target, even on a fast clock stream.
    /// Removing an earlier row (or reordering the editor) isn't itself a pedal release.
    fn still_bound(&mut self, p: &MidiProfile) -> bool {
        if p.bindings.get(self.row) == Some(&self.binding) {
            return true;
        }
        if let Some(row) = p.bindings.iter().position(|b| *b == self.binding) {
            self.row = row;
            return true;
        }
        false
    }
}

#[derive(Default)]
pub struct MidiRouter {
    pub monitor: MidiMonitor,
    bank: [(u8, u8); 16],
    switches: Switches,
    // Only outstanding Gate(true)s, in acquisition order. Never a history of button events.
    held: Vec<Held>,
    last_tap: Option<u64>,
    clock: ClockTracker,
    clocks_to_skip: u8,
    transport: bool,
}

impl MidiRouter {
    /// Release gates before a preset/chain replacement. A still-down switch must come up
    /// before it can gate the new chain. Bank, tap, monitor and clock/transport are untouched.
    pub fn release_held(&mut self) -> Vec<Command> {
        self.held
            .drain(..)
            .map(|h| Command::Gate(h.binding.action, false))
            .collect()
    }

    pub(crate) fn is_held(&self, action: MidiAction) -> bool {
        self.held.iter().any(|h| h.binding.action == action)
    }

    /// A held mute (or click) belongs to the rig, not the old patch. Only release positional
    /// pedal gates before replacing that chain; their eventual note-off must not bypass a new pedal.
    pub fn release_pedals(&mut self) -> Vec<Command> {
        let mut out = Vec::new();
        self.held.retain(|h| {
            if matches!(h.binding.action, MidiAction::TogglePedal(_)) {
                out.push(Command::Gate(h.binding.action, false));
                false
            } else {
                true
            }
        });
        out
    }

    /// Releases assignments that may have been removed without forgetting this device's bank
    /// or interrupting a running external transport when editing an unrelated mapping.
    pub fn profile_edited(&mut self, profile: &MidiProfile) -> Vec<Command> {
        let mut out = self.release_held();
        self.last_tap = None;
        self.clocks_to_skip = 0;
        if self.transport && !profile.follow_clock {
            self.transport = false;
            out.push(Command::Transport(false));
        }
        out
    }

    /// Disconnect/reconnect (including a dropped input generation): do not carry state across
    /// streams or stop a local click that this connection never started.
    pub fn reset(&mut self) -> Vec<Command> {
        let mut out = self.release_held();
        if self.transport {
            out.push(Command::Transport(false));
        }
        *self = Self::default();
        out
    }

    /// `micros` is the event's capture time within this connection, not a polling timestamp.
    /// Invalid public input is discarded before indexing or shifting. Pending releases still
    /// apply on the next call after a profile edit, even if the next message is unrelated.
    pub fn route(&mut self, p: &MidiProfile, micros: u64, event: MidiEvent, learn: Option<Learn>) -> Vec<Command> {
        let mut out = Vec::new();
        self.held.retain_mut(|h| {
            let released = matches!(event, MidiEvent::Input(t, v) if t == h.binding.trigger && !down(t, v));
            let keep = learn.is_none() && !released && h.still_bound(p);
            if !keep {
                out.push(Command::Gate(h.binding.action, false));
            }
            keep
        });
        if self.transport && !p.follow_clock {
            self.transport = false;
            out.push(Command::Transport(false));
        }
        if learn.is_some() {
            self.last_tap = None;
        }
        if matches!(event, MidiEvent::Input(t, v) if !t.valid() || v > 127) {
            return out;
        }

        self.monitor.last = Some(event);
        match event {
            MidiEvent::Input(trigger, value) => self.input(p, micros, trigger, value, learn, &mut out),
            MidiEvent::Clock => self.tick(micros, p.follow_clock && learn.is_none(), &mut out),
            MidiEvent::Start | MidiEvent::Continue if p.follow_clock && learn.is_none() => {
                // Transport messages set a level, never toggle. Reassert it even if a local
                // button changed the click between two Starts, without disturbing clock lock.
                if !self.transport {
                    self.clear_clock();
                }
                self.transport = true;
                out.push(Command::Transport(true));
            }
            MidiEvent::Stop if self.transport || (p.follow_clock && learn.is_none()) => {
                // Stop works even when the click was started locally. During Learn, only
                // finish a transport already started by this connection.
                if self.transport {
                    self.clear_clock();
                }
                self.transport = false;
                out.push(Command::Transport(false));
            }
            MidiEvent::Start | MidiEvent::Continue | MidiEvent::Stop => {}
        }
        out
    }

    fn input(
        &mut self,
        p: &MidiProfile,
        micros: u64,
        trigger: MidiTrigger,
        value: u8,
        learn: Option<Learn>,
        out: &mut Vec<Command>,
    ) {
        self.monitor.control = Some((trigger, value));
        let mut address = None;
        match trigger {
            MidiTrigger::ControlChange { channel, controller: 0 } => self.bank[channel as usize].0 = value,
            MidiTrigger::ControlChange {
                channel,
                controller: 32,
            } => self.bank[channel as usize].1 = value,
            MidiTrigger::ProgramChange { channel } => {
                let (msb, lsb) = self.bank[channel as usize];
                address = Some(ProgramAddress {
                    channel,
                    msb,
                    lsb,
                    program: value,
                });
                self.monitor.program = address;
            }
            _ => {}
        }

        let pressed = down(trigger, value);
        // Consume the teaching press, including its physical edge: repeated high CCs from
        // a switch still held after Learn must not engage its new assignment.
        let rising = self.switches.rising(trigger, pressed);
        if let Some(learn) = learn {
            match learn {
                Learn::Program { slot } => {
                    if let Some(a) = address {
                        out.push(Command::Mapped(a, slot));
                    }
                }
                Learn::Binding(a)
                    if a.accepts(trigger) && !matches!(trigger, MidiTrigger::Note { .. } if value == 0) =>
                {
                    out.push(Command::Learned(a, trigger));
                }
                Learn::Binding(_) => {}
            }
            return;
        }

        if let Some(map) = address.and_then(|a| p.programs.iter().find(|m| m.address == a)) {
            out.push(Command::LoadSlot(map.slot));
            return;
        }

        // Intentional conflicts fan out in profile order; malformed duplicate rows must not
        // toggle/tap the same target twice. Only membership (never hash iteration) is used.
        let mut seen = HashSet::new();
        for (row, b) in p.bindings.iter().enumerate().filter(|(_, b)| b.trigger == trigger) {
            let a = b.action;
            if !a.accepts(trigger) || (b.mode == SwitchMode::Momentary && (!a.can_hold() || address.is_some())) {
                continue;
            }
            if a.range().is_some() {
                if let Some((target, ms)) = b.expression_value(value)
                    && target.is_finite()
                    && seen.insert(a)
                {
                    out.push(Command::Value(a, target, ms));
                }
                continue;
            }
            if b.expression.is_some() || !seen.insert(a) {
                continue;
            }
            match b.mode {
                SwitchMode::Momentary => {
                    // Gate(false) is reconciled before dispatch, even if this row disappeared.
                    if rising && !self.held.iter().any(|h| h.binding.action == a) {
                        self.held.push(Held { binding: *b, row });
                        out.push(Command::Gate(a, true));
                    }
                    continue;
                }
                SwitchMode::Rising if !rising => continue,
                SwitchMode::AnyValue if matches!(trigger, MidiTrigger::Note { .. }) && !pressed => {
                    continue;
                }
                SwitchMode::Rising | SwitchMode::AnyValue => {}
            }
            match a {
                MidiAction::SetlistSlot => {
                    if let Some(a) = address {
                        out.push(Command::LoadSlot(a.index()));
                    }
                }
                MidiAction::TapTempo => self.tap(micros, out),
                _ => out.push(Command::Fire(a)),
            }
        }
        // A wildcard wins even if it didn't emit (e.g. the first tap needs a second tap).
        if seen.is_empty()
            && p.program_fallback
            && let Some(a) = address
        {
            out.push(Command::LoadSlot(a.index()));
        }
    }

    fn clear_clock(&mut self) {
        self.clock = ClockTracker::default();
        self.clocks_to_skip = 0;
        self.monitor.bpm = None;
    }

    fn tick(&mut self, micros: u64, follow: bool, out: &mut Vec<Command>) {
        let Some(bpm) = self.clock.tick(micros) else {
            self.clocks_to_skip = 0;
            self.monitor.bpm = None;
            return;
        };
        // Publish the first valid estimate immediately, then one per quarter note. The
        // display and the rig see the same measurement, not 24 different tempos per beat.
        if self.clocks_to_skip == 0 {
            self.monitor.bpm = Some(bpm);
            if follow {
                out.push(Command::Tempo(bpm));
            }
            self.clocks_to_skip = 23;
        } else {
            self.clocks_to_skip -= 1;
        }
    }

    fn tap(&mut self, micros: u64, out: &mut Vec<Command>) {
        if let Some(delta) = self.last_tap.and_then(|last| micros.checked_sub(last)) {
            // Ignore contact bounce without shifting the previous beat. A pause (>2 s)
            // or a backwards timestamp starts a new pair rather than clamping a bogus BPM.
            if delta < 200_000 {
                return;
            }
            if delta <= 2_000_000 {
                out.push(Command::Tempo(60_000_000.0 / delta as f32));
            }
        }
        self.last_tap = Some(micros);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::midi::knob::PedalKnob;
    use crate::shared::midi::wire::MidiDecoder;
    use crate::shared::midi::{Curve, Expression};
    use Command::*;
    use MidiAction::{
        InputGain, LooperCycle, NextPreset, OutputVolume, PreviousPreset, SetlistSlot, TapTempo, ToggleMetronome,
        ToggleMute, TogglePedal,
    };
    use SwitchMode::*;

    #[derive(Default)]
    struct Port {
        decoder: MidiDecoder,
        router: MidiRouter,
    }

    impl Port {
        /// One chunk from the same decoder/connection. All events completed in this chunk
        /// have the supplied capture time. Tests never consult the wall clock or sleep.
        fn send(&mut self, p: &MidiProfile, at: u64, bytes: &[u8], learn: Option<Learn>) -> Vec<Command> {
            let mut out = Vec::new();
            for &byte in bytes {
                if let Some(event) = self.decoder.push(byte) {
                    out.extend(self.router.route(p, at, event, learn));
                }
            }
            out
        }
    }

    fn cc(channel: u8, controller: u8) -> MidiTrigger {
        MidiTrigger::ControlChange { channel, controller }
    }
    fn note(channel: u8, note: u8) -> MidiTrigger {
        MidiTrigger::Note { channel, note }
    }
    fn pc(channel: u8) -> MidiTrigger {
        MidiTrigger::ProgramChange { channel }
    }
    fn switch(trigger: MidiTrigger, action: MidiAction, mode: SwitchMode) -> MidiBinding {
        MidiBinding {
            mode,
            ..MidiBinding::new(trigger, action)
        }
    }

    #[test]
    fn midi_router_program_learn_captures_exact_latched_bank_and_channel() {
        let mut port = Port::default();
        let mut p = MidiProfile {
            follow_clock: true,
            ..Default::default()
        };
        let addr = ProgramAddress {
            channel: 2,
            msb: 3,
            lsb: 4,
            program: 0,
        };
        p.map_program(addr, 17);
        p.bind(pc(2), NextPreset);
        p.bindings.push(switch(cc(2, 32), ToggleMute, AnyValue));
        let learn = Some(Learn::Program { slot: 8 });
        // Running-status bank CC split across two packets; real-time inside CC and SysEx.
        assert!(port.send(&p, 10, &[0xB2, 0, 3, 32, 0xF8], learn).is_empty());
        assert!(
            port.send(
                &p,
                20,
                &[4, 0xF0, 0x7D, 1, 0xFA, 2, 0xF7, 0xB0, 32, 9, 0x93, 60, 1],
                learn
            )
            .is_empty()
        );
        assert_eq!(port.router.monitor.program, None);
        assert_eq!(port.send(&p, 30, &[0xC2, 0], learn), [Mapped(addr, 8)]);
        assert_eq!(port.router.monitor.program, Some(addr));
        assert_eq!(p.programs[0].slot, 17, "only the caller commits a learned edit");
        p.map_program(addr, 8);
        assert_eq!(
            port.send(&p, 40, &[0, 1, 0xC0, 0], None),
            [LoadSlot(8), Fire(NextPreset), LoadSlot(9 * 128)]
        );
        // Updating only the LSB doesn't erase the MSB or change the last PC retrospectively.
        let previous = port.router.monitor.program;
        assert_eq!(port.send(&p, 50, &[0xB2, 32, 5, 0xF8], None), [Fire(ToggleMute)]);
        assert_eq!(port.router.monitor.last, Some(MidiEvent::Clock));
        assert_eq!(port.router.monitor.control, Some((cc(2, 32), 5)));
        assert_eq!(port.router.monitor.program, previous);
        let next = ProgramAddress { lsb: 5, ..addr };
        assert_eq!(port.send(&p, 60, &[0xC2, 0], learn), [Mapped(next, 8)]);
        assert_eq!(port.router.monitor.last, Some(MidiEvent::Input(pc(2), 0)));
        assert_eq!(port.router.monitor.control, Some((pc(2), 0)));
        assert_eq!(port.router.monitor.program, Some(next));
    }

    #[test]
    fn midi_router_program_precedence_including_silent_wildcard() {
        let mut port = Port::default();
        let mut p = MidiProfile::default();
        p.bind(pc(15), SetlistSlot);
        p.bind(pc(15), LooperCycle);
        p.program_fallback = false;
        assert!(port.send(&p, 0, &[0xBF, 0, 1, 32, 2], None).is_empty());
        let idx = (128 + 2) * 128;
        assert_eq!(
            port.send(&p, 1, &[0xCF, 0, 0], None),
            [LoadSlot(idx), Fire(LooperCycle), LoadSlot(idx), Fire(LooperCycle)]
        );
        p.map_program(
            ProgramAddress {
                channel: 15,
                msb: 1,
                lsb: 2,
                program: 0,
            },
            3,
        );
        assert_eq!(port.send(&p, 2, &[0, 0xC3, 1], None), [LoadSlot(3)]);
        p.program_fallback = true;
        p.bind(pc(3), TapTempo);
        // An accepted PC is not a CC threshold. The first tap deliberately emits nothing;
        // that is not permission to also load the fallback slot.
        assert!(port.send(&p, 3, &[0], None).is_empty());
        assert_eq!(port.send(&p, 500_003, &[0, 0xC4, 1], None), [Tempo(120.0), LoadSlot(1)]);
    }

    #[test]
    fn midi_router_rising_latching_and_gates_share_one_physical_edge() {
        let mut port = Port::default();
        let t = cc(15, 127);
        let pedal = TogglePedal(2);
        let p = MidiProfile {
            bindings: vec![
                switch(t, PreviousPreset, Rising),
                switch(t, LooperCycle, AnyValue),
                switch(t, pedal, Momentary),
            ],
            ..Default::default()
        };
        assert_eq!(port.send(&p, 0, &[0xBF, 127, 63], None), [Fire(LooperCycle)]);
        assert_eq!(
            port.send(&p, 1, &[127, 64], None),
            [Fire(PreviousPreset), Fire(LooperCycle), Gate(pedal, true)]
        );
        assert_eq!(
            port.send(&p, 2, &[127, 127, 127, 127], None),
            [Fire(LooperCycle), Fire(LooperCycle)]
        );
        assert_eq!(
            port.send(&p, 3, &[127, 0, 127, 0, 127, 127], None),
            [
                Gate(pedal, false),
                Fire(LooperCycle),
                Fire(LooperCycle),
                Fire(PreviousPreset),
                Fire(LooperCycle),
                Gate(pedal, true)
            ]
        );
        assert_eq!(port.router.reset(), [Gate(pedal, false)]);
    }

    #[test]
    fn midi_router_quiet_notes_press_and_neither_release_encoding_fires() {
        let mut port = Port::default();
        let n = note(4, 61);
        let p = MidiProfile {
            bindings: vec![
                switch(n, NextPreset, Rising),
                switch(n, LooperCycle, AnyValue),
                switch(n, ToggleMetronome, Momentary),
                switch(cc(4, 61), ToggleMute, Rising),
            ],
            ..Default::default()
        };
        let press = [Fire(NextPreset), Fire(LooperCycle), Gate(ToggleMetronome, true)];
        assert_eq!(port.send(&p, 0, &[0x94, 61, 1], None), press);
        assert_eq!(
            port.send(&p, 1, &[61, 2, 0xB4, 61, 127], None),
            [Fire(LooperCycle), Fire(ToggleMute)]
        );
        // Even a fortissimo note-off is a release. A second up does nothing.
        assert_eq!(
            port.send(&p, 2, &[0x84, 61, 126, 61, 1], None),
            [Gate(ToggleMetronome, false)]
        );
        assert_eq!(port.send(&p, 3, &[0x94, 61, 1], None), press);
        assert_eq!(port.send(&p, 4, &[61, 0, 0xFC], None), [Gate(ToggleMetronome, false)]);
        assert_eq!(port.router.monitor.control, Some((n, 0)));
        assert_eq!(port.router.monitor.last, Some(MidiEvent::Stop));
    }

    #[test]
    fn midi_router_binding_learn_filters_without_acting_and_releases_holds() {
        let mut port = Port::default();
        let mut p = MidiProfile {
            follow_clock: true,
            ..Default::default()
        };
        p.bindings.push(switch(note(0, 1), ToggleMute, Momentary));
        p.bind(cc(0, 7), LooperCycle);
        assert_eq!(port.send(&p, 0, &[0x90, 1, 8], None), [Gate(ToggleMute, true)]);
        let knob = Some(Learn::Binding(InputGain));
        assert_eq!(
            port.send(&p, 1, &[0x90, 2, 9, 0xC0, 0, 0x80, 1, 120, 0xFA], knob),
            [Gate(ToggleMute, false)]
        );
        assert_eq!(port.send(&p, 2, &[0xB0, 7, 0], knob), [Learned(InputGain, cc(0, 7))]);
        let button = Some(Learn::Binding(TogglePedal(0)));
        assert!(port.send(&p, 3, &[0x80, 1, 64, 0x90, 1, 0], button).is_empty());
        assert_eq!(port.send(&p, 4, &[1, 1], button), [Learned(TogglePedal(0), note(0, 1))]);
        let slot = Some(Learn::Binding(SetlistSlot));
        assert_eq!(
            port.send(&p, 5, &[0xB0, 7, 127, 0x90, 1, 10, 0xC2, 99], slot),
            [Learned(SetlistSlot, pc(2))]
        );
        assert!(
            port.send(&p, 6, &[0xB0, 7, 127], None).is_empty(),
            "the switch is still held from Learn"
        );
        assert_eq!(port.send(&p, 7, &[7, 0, 7, 127], None), [Fire(LooperCycle)]);
        assert!(port.router.reset().is_empty());
    }

    #[test]
    fn midi_router_expression_emits_native_targets_and_ramps_on_every_cc() {
        let mut port = Port::default();
        let t = cc(1, 11);
        let time = MidiAction::PedalKnob {
            slot: 2,
            knob: PedalKnob::DelayTime,
        };
        let expr = |action, min, max, curve, smoothing_ms| MidiBinding {
            expression: Some(Expression {
                min,
                max,
                curve,
                smoothing_ms,
            }),
            ..MidiBinding::new(t, action)
        };
        let p = MidiProfile {
            bindings: vec![
                expr(time, 2000.0, 20.0, Curve::Log, 75),
                expr(MidiAction::Tempo, 60.0, 160.0, Curve::Linear, 220),
                MidiBinding {
                    expression: None,
                    ..MidiBinding::new(t, OutputVolume)
                },
                MidiBinding::new(t, InputGain),
            ],
            ..Default::default()
        };
        let low = [
            Value(time, 2000.0, 75),
            Value(MidiAction::Tempo, 60.0, 220),
            Value(OutputVolume, -60.0, 0),
            Value(InputGain, -24.0, 0),
        ];
        assert_eq!(port.send(&p, 0, &[0xB1, 11, 0], None), low);
        assert_eq!(port.send(&p, 1, &[11, 0], None), low);
        assert_eq!(
            port.send(&p, 2, &[11, 127], None),
            [
                Value(time, 20.0, 75),
                Value(MidiAction::Tempo, 160.0, 220),
                Value(OutputVolume, 0.0, 0),
                Value(InputGain, 24.0, 0)
            ]
        );
        let mid = port.send(&p, 3, &[11, 64], None);
        assert!(
            matches!(mid[..], [Value(a, v, 75), Value(MidiAction::Tempo, bpm, 220), Value(OutputVolume, db, 0), Value(InputGain, gain, 0)] if a == time && (v - 196.4).abs() < 0.1 && (bpm - 110.39).abs() < 0.01 && (db + 11.90).abs() < 0.02 && (gain - 0.189).abs() < 0.001)
        );
    }

    #[test]
    fn midi_router_unbind_or_preset_release_cannot_strand_or_retrigger_a_gate() {
        let mut port = Port::default();
        let pedal = TogglePedal(0);
        let mut p = MidiProfile {
            bindings: vec![
                switch(cc(0, 1), pedal, Momentary),
                switch(note(0, 60), ToggleMute, Momentary),
            ],
            ..Default::default()
        };
        assert_eq!(
            port.send(&p, 0, &[0xB0, 1, 127, 0x90, 60, 1], None),
            [Gate(pedal, true), Gate(ToggleMute, true)]
        );
        p.bindings.swap(0, 1);
        assert!(
            port.send(&p, 1, &[0xF8], None).is_empty(),
            "moving a row is not an unbind"
        );
        p.bindings.pop();
        assert_eq!(port.send(&p, 2, &[0xB0, 32, 3], None), [Gate(pedal, false)]);
        assert!(port.send(&p, 3, &[1, 0, 0x90, 60, 127], None).is_empty());
        assert_eq!(port.router.release_held(), [Gate(ToggleMute, false)]);
        assert!(port.send(&p, 4, &[60, 1, 60, 0], None).is_empty());
        assert_eq!(
            port.send(&p, 5, &[60, 1, 0xC0, 7], None),
            [Gate(ToggleMute, true), LoadSlot(3 * 128 + 7)]
        );
        // Relearn/mode edit while physically down: release the old target *before* dispatch.
        p.bindings[0].mode = AnyValue;
        assert_eq!(
            port.send(&p, 6, &[0x90, 60, 1], None),
            [Gate(ToggleMute, false), Fire(ToggleMute)]
        );
        assert!(port.router.reset().is_empty());
    }

    fn clock_us(i: u64, bpm: u64) -> u64 {
        (i * 60_000_000 + 12 * bpm) / (24 * bpm)
    }

    #[test]
    fn midi_router_disconnect_releases_and_forgets_connection_state() {
        let mut port = Port::default();
        let pedal = TogglePedal(5);
        let p = MidiProfile {
            bindings: vec![
                switch(cc(0, 5), pedal, Momentary),
                switch(note(0, 1), TapTempo, AnyValue),
            ],
            follow_clock: true,
            ..Default::default()
        };
        assert_eq!(
            port.send(&p, 0, &[0xB0, 0, 1, 32, 2, 5, 64, 0xFA, 0x90, 1, 8], None),
            [Gate(pedal, true), Transport(true)]
        );
        for i in 0..=28 {
            port.send(&p, clock_us(i, 120), &[0xF8], None);
        }
        assert_eq!(port.router.monitor.bpm, Some(120.0));
        assert_eq!(port.router.reset(), [Gate(pedal, false), Transport(false)]);
        assert_eq!(port.router.monitor, MidiMonitor::default());
        assert!(port.router.reset().is_empty());
        port.decoder = MidiDecoder::default(); // The connection owner replaces its decoder too.
        assert_eq!(
            port.send(&p, 500_000, &[0xFC, 0xF8, 0x90, 1, 1, 0xC0, 2, 0xB0, 5, 64], None),
            [Transport(false), LoadSlot(2), Gate(pedal, true)]
        );
        assert_eq!(port.router.monitor.bpm, None);
        assert_eq!(port.router.reset(), [Gate(pedal, false)]);
    }

    #[test]
    fn midi_router_clock_monitor_is_passive_and_transport_is_opt_in_idempotent() {
        let mut port = Port::default();
        let mut p = MidiProfile::default();
        assert!(port.send(&p, 0, &[0xFA, 0xFB, 0xFC], None).is_empty());
        for i in 0..=28 {
            assert!(port.send(&p, clock_us(i, 120), &[0xF8], None).is_empty());
        }
        assert_eq!(port.router.monitor.bpm, Some(120.0));
        p.follow_clock = true;
        assert_eq!(
            port.send(&p, 700_000, &[0xFC, 0xFA, 0xFA, 0xFB], None),
            [Transport(false), Transport(true), Transport(true), Transport(true)]
        );
        assert_eq!(port.router.monitor.bpm, None);
        for i in 0..=28 {
            port.send(&p, 700_000 + clock_us(i, 120), &[0xF8], None);
        }
        assert_eq!(port.send(&p, 1_300_000, &[0xFB], None), [Transport(true)]);
        assert_eq!(
            port.router.monitor.bpm,
            Some(120.0),
            "duplicate Continue must not reset the clock"
        );
        let learn = Some(Learn::Program { slot: 0 });
        assert_eq!(
            port.send(&p, 1_400_000, &[0xFC, 0xFC, 0xFA, 0xFB], learn),
            [Transport(false)]
        );
        for i in 0..=28 {
            assert!(port.send(&p, 1_400_000 + clock_us(i, 90), &[0xF8], learn).is_empty());
        }
        assert_eq!(
            port.send(&p, 2_300_000, &[0xFB, 0xFA, 0xFB], None),
            [Transport(true); 3]
        );
        p.follow_clock = false;
        assert_eq!(port.send(&p, 2_400_000, &[0xF8, 0xFC], None), [Transport(false)]);
        assert!(port.router.reset().is_empty());
    }

    #[test]
    fn midi_router_clock_ui_accuracy_against_single_intertick_jitter() {
        const N: u64 = 480;
        const SEED: u32 = 0x4D49_4449;
        let p = MidiProfile {
            follow_clock: true,
            ..Default::default()
        };
        for bpm in [30, 60, 90, 120, 180, 240, 300] {
            let mut port = Port::default();
            let (mut rng, mut prev) = (SEED, 0);
            let (mut raw_sum, mut ui_sum, mut ui_max) = (0.0, 0.0, 0.0_f64);
            for i in 0..28 + N {
                rng ^= rng << 13;
                rng ^= rng >> 17;
                rng ^= rng << 5;
                let us = 1_000_000 + clock_us(i, bpm) + u64::from(rng % 3001) - 1500;
                let commands = port.send(&p, us, &[0xF8], None);
                if i >= 4 && (i - 4) % 24 == 0 {
                    assert_eq!(commands, [Tempo(port.router.monitor.bpm.unwrap())]);
                } else {
                    assert!(commands.is_empty()); // In particular, Clock alone never starts the click.
                }
                if i >= 28 {
                    // Same 480 settled capture times and output bounds for both. Score what
                    // the UI actually holds between publications, not the internal estimator.
                    let raw = (60_000_000.0 / (24.0 * (us - prev) as f64)).clamp(30.0, 300.0);
                    let err = (f64::from(port.router.monitor.bpm.unwrap()) - bpm as f64).abs();
                    ui_sum += err;
                    ui_max = ui_max.max(err);
                    raw_sum += (raw - bpm as f64).abs();
                }
                prev = us;
            }
            let (raw, ui) = (raw_sum / N as f64, ui_sum / N as f64);
            eprintln!(
                "{bpm} BPM, n={N}, seed={SEED:#x}, +/-1500 us: intertick MAE {raw:.3}, routed UI MAE/max {ui:.3}/{ui_max:.3} BPM"
            );
            assert!(ui < raw / 8.0 && ui_max < 5.0, "at {bpm} BPM");
        }
    }

    #[test]
    fn midi_router_clock_follows_tempo_steps_and_relocks_after_a_gap() {
        let mut port = Port::default();
        let p = MidiProfile {
            follow_clock: true,
            ..Default::default()
        };
        for i in 0..=52 {
            port.send(&p, clock_us(i, 120), &[0xF8], None);
        }
        let start = clock_us(52, 120);
        let mut updates = Vec::new();
        for i in 1..=48 {
            updates.extend(port.send(&p, start + clock_us(i, 180), &[0xF8], None));
        }
        assert_eq!(updates.len(), 2);
        assert!(matches!(updates.last(), Some(Tempo(v)) if (v - 180.0).abs() < 0.01));
        let end = u64::MAX - clock_us(4, 60);
        for i in 0..4 {
            assert!(port.send(&p, end + clock_us(i, 60), &[0xF8], None).is_empty());
            assert_eq!(port.router.monitor.bpm, None);
        }
        assert!(matches!(port.send(&p, u64::MAX, &[0xF8], None)[..], [Tempo(v)] if (v - 60.0).abs() < 0.01));
        assert!(port.send(&p, 0, &[0xF8], None).is_empty()); // New timestamp epoch, no underflow.
    }

    #[test]
    fn midi_router_taps_use_capture_times_and_ignore_bounce_pauses_and_reversals() {
        let mut port = Port::default();
        let mut p = MidiProfile::default();
        p.bindings.push(switch(cc(0, 1), TapTempo, AnyValue));
        assert!(port.send(&p, 0, &[0xB0, 1, 127], None).is_empty());
        assert!(port.send(&p, 11_000, &[1, 127], None).is_empty());
        assert_eq!(port.send(&p, 500_000, &[1, 0], None), [Tempo(120.0)]);
        assert_eq!(port.send(&p, 1_250_000, &[1, 127], None), [Tempo(80.0)]);
        assert!(port.send(&p, 1_250_000, &[1, 0], None).is_empty());
        assert!(port.send(&p, 100, &[1, 127], None).is_empty());
        assert_eq!(port.send(&p, 2_000_100, &[1, 0], None), [Tempo(30.0)]);
        assert!(port.send(&p, 5_000_000, &[1, 127], None).is_empty());
        assert_eq!(port.send(&p, 5_200_000, &[1, 0], None), [Tempo(300.0)]);
        assert!(port.router.reset().is_empty());
        p.bindings[0] = switch(note(1, 5), TapTempo, Rising);
        assert!(port.send(&p, 900_000, &[0x91, 5, 1, 5, 90, 5, 0], None).is_empty());
        assert_eq!(port.send(&p, 1_300_000, &[5, 1, 0x81, 5, 90], None), [Tempo(150.0)]);
    }

    #[test]
    fn midi_router_rejects_invalid_inputs_and_profiles_without_double_dispatch() {
        let mut port = Port::default();
        let mut p = MidiProfile {
            bindings: vec![
                switch(pc(0), ToggleMute, Momentary),
                MidiBinding::new(pc(0), InputGain),
                switch(cc(0, 6), NextPreset, Momentary),
                switch(cc(0, 6), LooperCycle, AnyValue),
                switch(cc(0, 6), LooperCycle, Rising),
            ],
            ..Default::default()
        };
        let mut b = MidiBinding::new(cc(0, 6), InputGain);
        b.expression.as_mut().unwrap().min = f32::NAN;
        p.bindings.push(b);
        for (t, v) in [
            (cc(16, 0), 0),
            (cc(0, 255), 127),
            (note(15, 128), 1),
            (pc(255), 0),
            (pc(0), 128),
            (cc(0, 0), 255),
        ] {
            assert!(
                port.router
                    .route(
                        &p,
                        u64::MAX,
                        MidiEvent::Input(t, v),
                        Some(Learn::Program { slot: usize::MAX })
                    )
                    .is_empty()
            );
        }
        assert_eq!(port.router.monitor, MidiMonitor::default());
        assert_eq!(
            port.send(&p, 0, &[0xC0, 1, 0xB0, 6, 127], None),
            [LoadSlot(1), Fire(LooperCycle)]
        );
        p.map_program(
            ProgramAddress {
                channel: 16,
                ..Default::default()
            },
            usize::MAX,
        );
        assert_eq!(
            port.send(&p, 1, &[0xBF, 0, 127, 32, 127, 0xCF, 127], None),
            [LoadSlot(2_097_151)]
        );
        assert!(port.router.reset().is_empty());
    }
}
