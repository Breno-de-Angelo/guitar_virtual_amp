//! Glue between the deterministic MIDI router, the existing rig and the Settings editor.
//! Only this layer knows what the current pedals actually are. It coalesces parameter writes
//! into the normal end-of-frame chain update. No MIDI callback touches the UI or DSP.

use std::time::{Duration, Instant};

use super::{AudioApp, Page};
use crate::frontend::ui::{metronome::sync_pedals, presets::preset_order};
use crate::shared::midi::{
    MidiAction, SyncDivision,
    router::{Command, MidiRouter},
    wire::MidiEvent,
};
use crate::trf;

#[derive(Default)]
pub(super) struct MidiRig {
    router: MidiRouter,
    generation: u64,
    division: SyncDivision,
    ramps: Vec<Ramp>,
}

/// Finite ramp in native units. Retarget from the live knob, not from the last CC byte.
/// A single message reaches its exact endpoint even if no more MIDI arrives.
struct Ramp {
    action: MidiAction,
    from: f32,
    to: f32,
    start: Instant,
    span: Duration,
}

impl AudioApp {
    /// Input for an offline performance/render. It uses the same bounded inbox and router as midir.
    pub fn inject_midi(&self, micros: u64, event: MidiEvent) {
        self.midi.inject_event(micros, event);
    }

    /// Feed raw cable traffic for offline performance (including Active Sensing).
    pub fn inject_midi_packet(&self, decoder: &mut crate::shared::midi::wire::MidiDecoder, micros: u64, bytes: &[u8]) {
        self.midi.inject_packet(decoder, micros, bytes);
    }

    pub(super) fn poll_midi(&mut self) -> bool {
        self.poll_midi_at(Instant::now())
    }

    fn poll_midi_at(&mut self, now: Instant) -> bool {
        let editor = &mut self.settings_page.midi;
        if self.page != Page::Settings {
            editor.learning = None;
        }
        let wanted = self.settings.ui.midi.input_port.as_deref();
        if wanted.is_some() || self.page == Page::Settings {
            self.midi.refresh(wanted, false);
        }
        let events = self.midi.poll();
        let generation = self.midi.generation(); // poll may invalidate an overflowed or retired inbox
        let edited = std::mem::take(&mut editor.invalidate);
        let mut changed = false;
        let lost_link = generation != self.midi_rig.generation && self.midi.active_sense_lost();
        if generation != self.midi_rig.generation || edited {
            self.midi_rig.ramps.clear();
            let cleanup = if generation != self.midi_rig.generation {
                self.midi_rig.generation = generation;
                editor.learning = None;
                self.midi_rig.router.reset()
            } else {
                self.midi_rig.router.profile_edited(self.settings.ui.midi.profile())
            };
            for command in cleanup {
                changed |= self.apply_midi(command, now);
            }
        }
        if lost_link {
            self.toast(
                crate::shared::i18n::tr(
                    "MIDI heartbeat lost. Check the controller cable.",
                    "Sinal MIDI interrompido. Verifique o cabo do controlador.",
                ),
                true,
            );
        }
        if edited {
            self.save_midi_profile();
        }
        let division = self.settings.ui.midi.profile().sync;
        if division != self.midi_rig.division {
            self.midi_rig.division = division;
            changed |= self.sync_midi_effects();
        }
        changed |= self.advance_midi_ramps(now);
        for (micros, event) in events {
            let actions = self.midi_rig.router.route(
                self.settings.ui.midi.profile(),
                micros,
                event,
                self.settings_page.midi.learning,
            );
            for command in actions {
                changed |= self.apply_midi(command, now);
            }
        }
        self.settings_page.midi.monitor = self.midi_rig.router.monitor;
        changed
    }

    /// During the sound check the pedalboard is hidden: route MIDI as usual (so holds and
    /// state stay consistent) but apply only the player's safety controls, mute and volume.
    pub(super) fn poll_midi_safety_only(&mut self) {
        let now = Instant::now();
        let events = self.midi.poll();
        for (micros, event) in events {
            let actions = self.midi_rig.router.route(self.settings.ui.midi.profile(), micros, event, None);
            for command in actions {
                let safe = matches!(
                    command,
                    Command::Fire(MidiAction::ToggleMute)
                        | Command::Gate(MidiAction::ToggleMute, _)
                        | Command::Value(MidiAction::OutputVolume, _, _)
                );
                if safe {
                    self.apply_midi(command, now);
                }
            }
        }
        self.advance_midi_ramps(now);
    }

    /// Clock/expression traffic can keep the continuous-control debounce active indefinitely.
    /// Commit deliberate profile edits immediately; a failed write must be visible on stage.
    fn save_midi_profile(&mut self) {
        match crate::shared::settings::try_save_settings(&self.settings) {
            Ok(()) => self.save_due = None,
            Err(e) => self.toast(
                trf!(
                    "MIDI profile not saved: {e}",
                    "Não foi possível salvar o perfil MIDI: {e}"
                ),
                true,
            ),
        }
    }

    fn apply_midi(&mut self, command: Command, now: Instant) -> bool {
        match command {
            Command::Learned(action, trigger) => {
                self.settings.ui.midi.profile_mut().bind(trigger, action);
                self.settings_page.midi.learning = None;
                self.toast(
                    trf!("Mapped {} to {}", "{} vinculado a {}", trigger.label(), action.label()),
                    false,
                );
                self.save_midi_profile();
            }
            Command::Mapped(address, slot) => {
                self.settings.ui.midi.profile_mut().map_program(address, slot);
                self.settings_page.midi.learning = None;
                self.toast(
                    trf!("{}: slot {}", "{}: item {}", address.label(), slot.saturating_add(1)),
                    false,
                );
                self.save_midi_profile();
            }
            Command::LoadSlot(slot) => {
                let order = preset_order(&self.settings.ui, self.preset_panel.user_presets());
                if let Some(preset) = order.get(slot) {
                    self.load_preset_ref(preset.clone());
                    return true;
                }
                self.toast(
                    trf!(
                        "No preset in slot {}",
                        "Não há preset no item {}",
                        slot.saturating_add(1)
                    ),
                    true,
                );
            }
            Command::Fire(action) => match action {
                MidiAction::TogglePedal(i) => return self.toggle_pedal(i),
                MidiAction::LooperCycle => return self.toggle_looper(),
                MidiAction::PreviousPreset | MidiAction::NextPreset => {
                    self.step_preset(if action == MidiAction::NextPreset { 1 } else { -1 });
                    return true;
                }
                MidiAction::ToggleMetronome => self.metronome_panel.toggle(),
                MidiAction::ToggleMute => self.set_muted(!self.user_muted),
                _ => {} // The router emits a typed command for continuous controls, slots and tap.
            },
            Command::Gate(action, on) => {
                // A shared trigger can also load a preset earlier in this batch. That load
                // retired positional holds: don't engage a now-untracked pedal on its patch.
                if !on || self.midi_rig.router.is_held(action) {
                    return self.midi_gate(action, on);
                }
            }
            Command::Value(action, target, ms) => return self.midi_expression(action, target, ms, now),
            Command::Tempo(bpm) => {
                self.midi_rig.ramps.retain(|r| r.action != MidiAction::Tempo);
                return self.set_midi_value(MidiAction::Tempo, bpm);
            }
            Command::Transport(on) => return self.midi_gate(MidiAction::ToggleMetronome, on),
        }
        false
    }

    fn midi_gate(&mut self, action: MidiAction, on: bool) -> bool {
        match action {
            MidiAction::TogglePedal(i) => {
                if let Some(slot) = self.pedal_chain.get_mut(i) {
                    return std::mem::replace(&mut slot.enabled, on) != on;
                }
            }
            MidiAction::ToggleMute if on != self.user_muted => self.set_muted(on),
            MidiAction::ToggleMetronome if on != self.metronome_panel.running() => self.metronome_panel.toggle(),
            _ => {}
        }
        false
    }

    pub(super) fn midi_before_preset(&mut self) {
        self.midi_rig
            .ramps
            .retain(|r| !matches!(r.action, MidiAction::PedalKnob { .. }));
        for cmd in self.midi_rig.router.release_pedals() {
            if let Command::Gate(action, on) = cmd {
                self.midi_gate(action, on);
            }
        }
    }

    pub(super) fn sync_midi_effects(&mut self) -> bool {
        self.settings
            .ui
            .midi
            .profile()
            .sync
            .quarters()
            .is_some_and(|q| sync_pedals(&mut self.pedal_chain, self.settings.ui.metronome_bpm, q))
    }

    fn midi_value(&self, action: MidiAction) -> Option<f32> {
        match action {
            MidiAction::OutputVolume => Some(self.settings.ui.output_volume_db),
            MidiAction::InputGain => Some(self.settings.ui.input_gain_db),
            MidiAction::Tempo => Some(self.settings.ui.metronome_bpm),
            MidiAction::PedalKnob { slot, knob } => knob.value(&self.pedal_chain.get(slot)?.description),
            _ => None,
        }
    }

    fn set_midi_value(&mut self, action: MidiAction, value: f32) -> bool {
        let Some((lo, hi)) = action.range() else { return false };
        if !value.is_finite() {
            return false;
        }
        let value = value.clamp(lo, hi);
        match action {
            MidiAction::OutputVolume | MidiAction::InputGain => {
                let pref = if action == MidiAction::OutputVolume {
                    &mut self.settings.ui.output_volume_db
                } else {
                    &mut self.settings.ui.input_gain_db
                };
                if std::mem::replace(pref, value) != value {
                    self.apply_levels();
                    self.save_soon();
                }
            }
            MidiAction::Tempo => {
                if self.metronome_panel.set_bpm(&mut self.settings.ui, value) {
                    self.save_soon();
                }
                return self.sync_midi_effects();
            }
            MidiAction::PedalKnob { slot, knob } => {
                return self
                    .pedal_chain
                    .get_mut(slot)
                    .is_some_and(|p| knob.set(&mut p.description, value));
            }
            _ => {}
        }
        false
    }

    fn midi_expression(&mut self, action: MidiAction, to: f32, ms: u16, now: Instant) -> bool {
        let span = Duration::from_millis(u64::from(ms));
        let Some(from) = self.midi_value(action) else {
            return false;
        };
        // Some pedals send the same CC continuously; do not restart its unfinished ramp.
        if self
            .midi_rig
            .ramps
            .iter()
            .any(|r| r.action == action && r.span == span && r.to == to)
        {
            return false;
        }
        self.midi_rig.ramps.retain(|r| r.action != action);
        if ms == 0 || !from.is_finite() {
            return self.set_midi_value(action, to);
        }
        if from != to {
            self.midi_rig.ramps.push(Ramp {
                action,
                from,
                to,
                start: now,
                span,
            });
        }
        false
    }

    fn advance_midi_ramps(&mut self, now: Instant) -> bool {
        let mut changed = false;
        // Step even with an empty inbox. Visit each active target once and allocate nothing.
        let mut i = 0;
        while i < self.midi_rig.ramps.len() {
            let ramp = &self.midi_rig.ramps[i];
            let elapsed = now.saturating_duration_since(ramp.start);
            let done = elapsed >= ramp.span;
            let value = if done {
                ramp.to
            } else {
                ramp.from + (ramp.to - ramp.from) * (elapsed.as_secs_f32() / ramp.span.as_secs_f32())
            };
            let action = ramp.action;
            if done {
                self.midi_rig.ramps.swap_remove(i);
            } else {
                i += 1;
            }
            changed |= self.set_midi_value(action, value);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::capture::AudioSetup;
    use crate::shared::midi::{
        Curve, Expression, MidiTrigger, ProgramAddress, SwitchMode, knob::PedalKnob, router::Learn, wire::MidiDecoder,
    };
    use crate::shared::pedals::{PedalDescription, PedalInstance};
    use crate::shared::settings::{AppSettings, PresetRef};

    fn app() -> AudioApp {
        let (tx, rx) = crossbeam::channel::bounded(32);
        AudioApp::new(rx, AudioSetup::without_audio(tx), AppSettings::default())
    }

    fn cc(n: u8) -> MidiTrigger {
        MidiTrigger::ControlChange {
            channel: 0,
            controller: n,
        }
    }

    fn packet(app: &AudioApp, micros: u64, bytes: &[u8]) {
        let mut decoder = MidiDecoder::default();
        for event in bytes.iter().filter_map(|&b| decoder.push(b)) {
            app.inject_midi(micros, event);
        }
    }

    #[test]
    fn midi_learn_binds_without_acting_then_reaches_the_audio_rig() {
        let mut app = app();
        app.page = Page::Settings;
        app.pedal_chain
            .push(PedalDescription::Reverb(Default::default()).into());
        app.settings_page.midi.learning = Some(Learn::Binding(MidiAction::TogglePedal(0)));
        packet(&app, 10, &[0xb0, 80, 127]);
        assert!(!app.poll_midi());
        assert!(app.pedal_chain[0].enabled);
        assert!(app.settings_page.midi.learning.is_none());
        let p = app.settings.ui.midi.profile_mut();
        assert_eq!(p.bindings[0].trigger, cc(80));
        p.bindings[0].mode = SwitchMode::AnyValue;
        p.bind(cc(7), MidiAction::OutputVolume);
        for (value, on) in [(127, false), (0, true), (127, false), (0, true)] {
            let before = app.pedal_chain.clone();
            packet(&app, 20, &[0xb0, 80, value]);
            let changed = app.poll_midi();
            app.finish_frame(&before, changed);
            assert_eq!(app.devices.take_pending_chain().unwrap()[0].enabled, on);
        }
        packet(&app, 30, &[0xb0, 7, 0]);
        app.poll_midi();
        assert_eq!(app.settings.ui.output_volume_db, -60.0);
        assert!((app.controls.output_volume() - 0.001).abs() < 1e-6);
    }

    #[test]
    fn midi_expression_uses_native_knobs_and_reaches_the_last_cc_without_more_input() {
        let mut app = app();
        let knob = PedalKnob::AmpGain;
        let action = MidiAction::PedalKnob { slot: 0, knob };
        app.pedal_chain.push(PedalDescription::Amp(Default::default()).into());
        let p = app.settings.ui.midi.profile_mut();
        p.bind(cc(11), action);
        p.bindings[0].expression = Some(Expression {
            min: 1.0,
            max: 5.0,
            curve: Curve::Linear,
            smoothing_ms: 100,
        });
        p.bind(cc(12), MidiAction::InputGain);
        let start = Instant::now();
        packet(&app, 1000, &[0xb0, 11, 127, 12, 127]);
        app.poll_midi_at(start);
        assert_eq!(app.midi_value(action), Some(1.0));
        assert!((app.controls.input_gain() - 15.8489).abs() < 0.001);
        packet(&app, 1001, &[0xb0, 11, 127]); // duplicate target doesn't restart the clock
        app.poll_midi_at(start + Duration::from_millis(25));
        assert_eq!(app.midi_value(action), Some(2.0));
        packet(&app, 1002, &[0xb0, 11, 0]); // retarget halfway through the previous ramp
        app.poll_midi_at(start + Duration::from_millis(50));
        assert_eq!(app.midi_value(action), Some(3.0));
        app.poll_midi_at(start + Duration::from_millis(100));
        assert_eq!(app.midi_value(action), Some(2.0));
        app.poll_midi_at(start + Duration::from_millis(150));
        assert_eq!(app.midi_value(action), Some(1.0));
        assert!(app.midi_rig.ramps.is_empty());
        app.pedal_chain[0] = PedalDescription::Delay(Default::default()).into();
        let before = app.pedal_chain.clone();
        packet(&app, 1003, &[0xb0, 11, 127]);
        assert!(!app.poll_midi());
        assert_eq!(
            app.pedal_chain, before,
            "a different pedal at the same slot isn't a gain target"
        );
    }

    #[test]
    fn midi_rendered_expression_limits_gain_steps_and_reaches_the_same_endpoint() {
        use crate::backend::capture::OfflineOutput;
        fn measure(smoothing_ms: u16) -> (f32, f32) {
            let (tx, rx) = crossbeam::channel::bounded(32);
            let setup = AudioSetup::without_audio(tx);
            let input = setup.input_tx.clone();
            let chain = vec![PedalInstance::new(PedalDescription::Amp(Default::default()))];
            let mut output = OfflineOutput::new(&setup, chain.clone());
            let mut app = AudioApp::new(rx, setup, AppSettings::default());
            app.pedal_chain = chain;
            let profile = app.settings.ui.midi.profile_mut();
            profile.bind(
                cc(11),
                MidiAction::PedalKnob {
                    slot: 0,
                    knob: PedalKnob::AmpGain,
                },
            );
            profile.bindings[0].expression = Some(Expression {
                min: 1.0,
                max: 3.0,
                curve: Curve::Linear,
                smoothing_ms,
            });
            let (mut peak_step, mut previous) = (0.0_f32, None::<f32>);
            let start = Instant::now();
            for block in 0..=11 {
                if block == 1 {
                    packet(&app, 10_000, &[0xb0, 11, 127]);
                }
                let before = app.pedal_chain.clone();
                let changed = app.poll_midi_at(start + Duration::from_millis(block * 10));
                app.finish_frame(&before, changed);
                // Identical synthetic held level; one UI update and callback every 10 ms.
                for _ in 0..480 {
                    input.try_send(2048).unwrap();
                }
                for &sample in output.render(480) {
                    let pcm = sample * f32::from(i16::MAX);
                    if let Some(last) = previous {
                        peak_step = peak_step.max((pcm - last).abs());
                    }
                    previous = Some(pcm);
                }
            }
            (peak_step, previous.unwrap())
        }
        let instant = measure(0);
        let ramped = measure(100);
        eprintln!(
            "48 kHz gain 1..3, 10 ms frames: max PCM step {:.0} immediate vs {:.0} over 100 ms; end {:.0} / {:.0}",
            instant.0, ramped.0, instant.1, ramped.1
        );
        assert!(instant.0 > 4000.0 && ramped.0 < 415.0);
        assert!((instant.1 - 6144.0).abs() <= 2.0 && (ramped.1 - instant.1).abs() <= 2.0);
    }

    #[test]
    fn midi_banked_patch_change_is_undoable_and_does_not_move_a_hold_to_the_new_preset() {
        let mut app = app();
        app.settings.ui.setlist = ["Clean Jazz", "Rock Lead"].map(|p| PresetRef::Factory(p.into())).into();
        let p = app.settings.ui.midi.profile_mut();
        p.map_program(
            ProgramAddress {
                channel: 2,
                msb: 5,
                lsb: 9,
                program: 19,
            },
            1,
        );
        p.bind(cc(80), MidiAction::TogglePedal(0));
        p.bind(cc(81), MidiAction::ToggleMute);
        for b in &mut p.bindings {
            b.mode = SwitchMode::Momentary;
        }
        let mut old = PedalInstance::new(PedalDescription::Reverb(Default::default()));
        old.enabled = false;
        app.pedal_chain = vec![old];
        packet(&app, 0, &[0xb0, 80, 127, 81, 127]);
        app.poll_midi();
        assert!(app.pedal_chain[0].enabled && app.user_muted);
        let before = app.pedal_chain.clone();
        packet(&app, 6, &[0xb2, 0, 5, 32, 9, 0xc2, 19]);
        let changed = app.poll_midi();
        app.finish_frame(&before, changed);
        assert_eq!(app.current_preset.as_ref().unwrap().name, "Rock Lead");
        let new = app.devices.take_pending_chain().unwrap();
        assert!(app.user_muted && app.pedalboard.history.can_undo());
        packet(&app, 9, &[0xb0, 80, 0, 81, 0]);
        app.poll_midi();
        assert_eq!(new, app.pedal_chain);
        assert!(!app.user_muted);
        packet(&app, 10, &[0xc2, 127]); // a nonexistent slot must not load a different sound
        app.poll_midi();
        assert!(app.toast.as_ref().unwrap().error);
        assert_eq!(new, app.pedal_chain);
    }

    #[test]
    fn midi_clock_and_capture_time_tap_drive_metronome_and_optional_fx() {
        let mut app = app();
        app.pedal_chain = vec![
            PedalDescription::Delay(Default::default()).into(),
            PedalDescription::Tremolo(Default::default()).into(),
        ];
        let p = app.settings.ui.midi.profile_mut();
        p.follow_clock = true;
        p.sync = SyncDivision::DottedEighth;
        p.bind(cc(10), MidiAction::TapTempo);
        p.bind(cc(9), MidiAction::Tempo);
        packet(&app, 0, &[0xfa]);
        for i in 0..=24 {
            packet(&app, i * 25_000, &[0xf8]);
        } // 100 BPM, all in one UI frame
        app.poll_midi();
        let time = MidiAction::PedalKnob {
            slot: 0,
            knob: PedalKnob::DelayTime,
        };
        let rate = MidiAction::PedalKnob {
            slot: 1,
            knob: PedalKnob::TremoloRate,
        };
        assert!(app.metronome_panel.running());
        assert_eq!(app.settings.ui.metronome_bpm, 100.0);
        assert_eq!(app.midi_value(time), Some(450.0));
        assert!((app.midi_value(rate).unwrap() - 100.0 / 45.0).abs() < 1e-5);
        packet(&app, 650_000, &[0xfc]);
        app.poll_midi();
        assert!(!app.metronome_panel.running());
        app.settings.ui.midi.profile_mut().follow_clock = false;
        packet(&app, 1_000_000, &[0xb0, 10, 127, 10, 0]);
        packet(&app, 1_500_000, &[0xb0, 10, 127]);
        app.poll_midi();
        assert_eq!(app.settings.ui.metronome_bpm, 120.0);
        assert_eq!(app.midi_value(time), Some(375.0));
        packet(&app, 1_600_000, &[0xb0, 9, 127]);
        app.poll_midi();
        assert_eq!(app.settings.ui.metronome_bpm, 300.0);
        assert_eq!(app.midi_value(time), Some(150.0));
    }

    #[test]
    fn midi_shared_switch_cannot_reengage_a_pedal_hold_retired_by_a_patch_change() {
        let mut app = app();
        let pedal = MidiAction::TogglePedal(0);
        let p = app.settings.ui.midi.profile_mut();
        p.bind(cc(1), MidiAction::NextPreset);
        p.bind(cc(1), pedal);
        p.bindings[1].mode = SwitchMode::Momentary;
        let cmds = app.midi_rig.router.route(p, 0, MidiEvent::Input(cc(1), 127), None);
        assert_eq!(
            cmds,
            [Command::Fire(MidiAction::NextPreset), Command::Gate(pedal, true)]
        );
        let now = Instant::now();
        app.apply_midi(cmds[0], now);
        assert!(!app.midi_rig.router.is_held(pedal));
        app.pedal_chain[0].enabled = false; // Bypassed in the incoming patch.
        assert!(!app.apply_midi(cmds[1], now));
        assert!(!app.pedal_chain[0].enabled);
    }

    #[test]
    fn midi_active_sensing_cable_loss_releases_rig_without_stopping_an_ordinary_held_control() {
        use crate::backend::capture::OfflineOutput;
        let (tx, rx) = crossbeam::channel::bounded(32);
        let setup = AudioSetup::without_audio(tx);
        let mut sensed_click = OfflineOutput::new(&setup, vec![]);
        let mut sensed = AudioApp::new(rx, setup, AppSettings::default());
        let (tx, rx) = crossbeam::channel::bounded(32);
        let setup = AudioSetup::without_audio(tx);
        let mut ordinary_click = OfflineOutput::new(&setup, vec![]);
        let mut ordinary = AudioApp::new(rx, setup, AppSettings::default());
        for app in [&mut sensed, &mut ordinary] {
            let profile = app.settings.ui.midi.profile_mut();
            profile.follow_clock = true;
            profile.bind(cc(51), MidiAction::TogglePedal(0));
            profile.bindings[0].mode = SwitchMode::Momentary;
            let mut pedal = PedalInstance::new(PedalDescription::Amp(Default::default()));
            pedal.enabled = false;
            app.pedal_chain = vec![pedal];
        }
        let mut d = MidiDecoder::default();
        // Both rigs see the exact same Start, held CC and 330 ms of silence. Only the first
        // sees the FE the former midir Ignore::ActiveSense path discarded.
        sensed.inject_midi_packet(&mut d, 0, &[0xfe, 0xfa, 0xb0, 51, 127]);
        ordinary.inject_midi_packet(&mut MidiDecoder::default(), 0, &[0xfa, 0xb0, 51, 127]);
        sensed.poll_midi();
        ordinary.poll_midi();
        assert!(sensed.pedal_chain[0].enabled && ordinary.pedal_chain[0].enabled);
        std::thread::sleep(Duration::from_millis(330));
        sensed.poll_midi();
        ordinary.poll_midi();
        assert!(sensed.midi.active_sense_lost());
        assert!(sensed.toast.as_ref().unwrap().error);
        assert!(!sensed.pedal_chain[0].enabled && ordinary.pedal_chain[0].enabled);
        assert!(!sensed.metronome_panel.running() && ordinary.metronome_panel.running());
        let heard = |o: &mut OfflineOutput| o.render(48_000).iter().filter(|s| s.abs() > 0.001).count();
        let (before, after) = (heard(&mut ordinary_click), heard(&mut sensed_click));
        assert!(before > 0 && after == 0);
        eprintln!(
            "after 330 ms without bytes, 1 s render: held pedals 1 vs 0, click samples above 0.001: {before} vs {after} (ordinary vs Active Sensing)"
        );
        sensed.inject_midi_packet(&mut d, 340_000, &[0xb0, 51, 127]);
        sensed.poll_midi();
        assert!(sensed.pedal_chain[0].enabled && !sensed.midi.active_sense_lost());
        assert!(
            !sensed.metronome_panel.running(),
            "reconnection must not restart transport"
        );
    }

    #[test]
    fn midi_disconnect_releases_a_momentary_even_without_another_event() {
        let mut app = app();
        let p = app.settings.ui.midi.profile_mut();
        p.follow_clock = true;
        p.bind(cc(1), MidiAction::ToggleMute);
        p.bindings[0].mode = SwitchMode::Momentary;
        packet(&app, 10, &[0xfb, 0xb0, 1, 127]);
        app.poll_midi();
        assert!(app.user_muted && app.metronome_panel.running());
        app.midi.disconnect();
        app.poll_midi();
        assert!(!app.user_muted && !app.metronome_panel.running());
        assert_eq!(app.settings_page.midi.monitor.last, None);
    }
}
