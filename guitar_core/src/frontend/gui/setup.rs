//! The sound check borrows the live device manager, meter and practice probe.
//! Keep audition-only chain messages out of the edit history and settings.

use super::*;
use crate::frontend::ui::onboarding::{ChainAction, ProbeAction, SetupFrame, SetupOutput};

impl AudioApp {
    /// Real launchers show the UI immediately. Enumerating, negotiating and
    /// starting the saved/default devices happen on the device manager's workers.
    /// `new` remains the explicitly supplied (including offline) audio path.
    pub fn new_live(settings: AppSettings) -> Self {
        let (audio_tx, audio_rx) = crossbeam::channel::bounded(VISUALIZER_CHANNEL_SAMPLES);
        let mut app = Self::new(audio_rx, AudioSetup::without_audio(audio_tx), settings);
        app.devices.connect_after_discovery(&app.pedal_chain);
        app
    }

    pub(super) fn update_with_setup_saves(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.onboarding.writer.poll() {
            self.onboarding.save_error = result.err().map(|e| {
                trf!(
                    "Could not save setup: {e}. Changes still work in this session.",
                    "Não foi possível salvar a configuração: {e}. As mudanças ainda valem nesta sessão."
                )
            });
            if !self.onboarding.open
                && let Some(error) = self.onboarding.save_error.clone()
            {
                self.toast(error, true);
            }
        }
        if self.onboarding.defer_saves() {
            if crate::shared::settings::setup_save::capture(|| self.draw_frame(ctx)) {
                self.onboarding.writer.queue(&self.settings);
            }
        } else {
            self.draw_frame(ctx);
        }
    }

    /// Offscreen renderer only. An example is never used to make a live audio decision.
    #[doc(hidden)]
    pub fn show_onboarding_snapshot(&mut self, step: u8, no_audio: bool) {
        self.onboarding.snapshot(step, no_audio);
    }

    pub(super) fn open_sound_check(&mut self) {
        if self.latency_probe.running() {
            self.stop_setup_probe();
        }
        self.latency_probe.cancel(); // don't offer an old interface's measurement
        // Entering from a muted tuner should not suddenly turn the speakers on.
        self.user_muted |= self.controls.muted();
        self.show_shortcuts = false;
        self.onboarding.reopen(&mut self.settings);
    }

    fn stop_setup_probe(&mut self) {
        self.latency_probe.cancel();
        self.end_probe_monitor();
    }

    fn end_probe_monitor(&mut self) {
        // Mute BEFORE returning the physical input to the speaker path. The user
        // removes the loopback and deliberately unmutes; never replay a queued pulse.
        self.user_muted = true;
        self.controls.set_muted(true);
        self.controls.set_probe_monitor(false);
    }

    pub(super) fn poll_sound_check(&mut self, fresh: &[f32]) {
        self.onboarding
            .tick(&mut self.devices, &self.pedal_chain, &mut self.settings);
        if self.onboarding.open {
            self.onboarding.feed_input(fresh, self.devices.output_rate());
        }
        if self.controls.probe_monitor() {
            if !self.devices.audio_running() || (self.latency_probe.running() && self.user_muted) {
                self.stop_setup_probe();
            } else if matches!(
                self.latency_probe.state(),
                crate::frontend::lib::latency::ProbeState::Done { .. }
                    | crate::frontend::lib::latency::ProbeState::Failed(_)
            ) {
                self.end_probe_monitor();
            }
        }
    }

    pub(super) fn sound_check(&mut self, ctx: &egui::Context, before: &[PedalInstance]) {
        // Global preset/undo/record/page shortcuts and drag+drop must not act on an
        // invisible pedalboard. Preserve the player's safety controls during setup.
        for (trigger, value) in self.midi.poll() {
            for action in self.settings.ui.midi.actions_for(trigger, value) {
                if matches!(action, MidiAction::ToggleMute | MidiAction::OutputVolume) {
                    self.perform(action, value);
                }
            }
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::M)) {
            self.user_muted = !self.user_muted;
        }
        self.controls.set_muted(self.user_muted);
        let out = self.onboarding.show(
            ctx,
            SetupFrame {
                devices: &mut self.devices,
                chain: &self.pedal_chain,
                settings: &mut self.settings,
                meter: self.in_meter,
                muted: self.user_muted,
                recording: self.recorder.is_recording(),
                probe_prepared: self.controls.probe_monitor(),
                probe: self.latency_probe.state(),
                preset_name: self.current_preset.as_ref().map(|p| p.name.as_str()),
            },
        );
        self.apply_setup_output(out, before);
    }

    fn apply_setup_output(&mut self, out: SetupOutput, before: &[PedalInstance]) {
        match out.chain {
            Some(ChainAction::Preview(chain)) => self.devices.send_chain(&self.pedal_tx, &chain),
            Some(ChainAction::Restore) => self.devices.send_chain(&self.pedal_tx, &self.pedal_chain),
            Some(ChainAction::Load(name)) => {
                self.load_preset_ref(PresetRef::Factory(name.into()));
                self.finish_frame(before, true);
            }
            None => {}
        }
        if out.toggle_mute {
            self.user_muted = !self.user_muted;
            self.controls.set_muted(self.user_muted);
            if self.user_muted && self.controls.probe_monitor() {
                self.stop_setup_probe();
            }
        }
        match out.probe {
            Some(ProbeAction::Prepare) if self.devices.audio_running() && !self.recorder.is_recording() => {
                self.latency_probe.cancel();
                if self.metronome_panel.running() {
                    self.metronome_panel.toggle();
                }
                self.devices.pause_song();
                self.controls.set_probe_monitor(true);
            }
            Some(ProbeAction::Start)
                if self.controls.probe_monitor() && self.devices.audio_running() && !self.controls.muted() =>
            {
                self.latency_probe = LatencyProbe::new(f64::from(self.devices.output_rate()));
                self.latency_probe.start(self.received_total);
            }
            Some(ProbeAction::Cancel) => {
                if self.controls.probe_monitor() {
                    self.stop_setup_probe();
                } else {
                    self.latency_probe.cancel();
                }
            }
            Some(ProbeAction::Use(extra)) => {
                self.settings.practice.extra_latency_ms = extra.round();
                self.tab_panel.set_practice_prefs(&self.settings.practice);
                save_settings(&self.settings);
            }
            _ => {}
        }
        if out.levels_changed {
            self.apply_levels();
            self.save_soon();
        }
        // Starting a dry DI take changes this preference inside the reused panel.
        // Apply it now, rather than feeding another frame of wet samples first.
        if self.controls.analysis_dry() != self.settings.ui.analysis_dry {
            self.controls.set_analysis_dry(self.settings.ui.analysis_dry);
        }
        if let Some(page) = out.page {
            self.page = page;
            self.settings.ui.last_page = Some(page.key().into());
            save_settings(&self.settings);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn onboarding_audition_restores_unsaved_board_and_only_use_changes_the_preset() {
        let (tx, rx) = crossbeam::channel::bounded(512);
        let mut app = AudioApp::new(rx, AudioSetup::without_audio(tx), AppSettings::default());
        assert!(app.onboarding.open && !app.devices.audio_running());
        app.pedal_chain
            .push(PedalInstance::new(PedalDescription::Chorus(Default::default())));
        let a = app.pedal_chain.clone();
        let b = load_preset_ref(&PresetRef::Factory("Rock Lead".into())).unwrap().pedals;
        let apply = |app: &mut AudioApp, action| {
            app.apply_setup_output(
                SetupOutput {
                    chain: Some(action),
                    ..Default::default()
                },
                &a,
            )
        };
        apply(&mut app, ChainAction::Preview(b.clone()));
        assert_eq!(app.devices.take_pending_chain(), Some(b.clone()));
        assert_eq!(app.pedal_chain, a);
        assert_eq!(app.settings.last_preset, None);
        apply(&mut app, ChainAction::Restore);
        assert_eq!(app.devices.take_pending_chain(), Some(a.clone()));
        assert!(!app.pedalboard.history.can_undo());
        apply(&mut app, ChainAction::Load("Rock Lead"));
        assert_eq!(app.devices.take_pending_chain(), Some(b));
        assert_eq!(app.settings.last_preset, Some(PresetRef::Factory("Rock Lead".into())));
        assert!(app.pedalboard.undo(&mut app.pedal_chain));
        assert_eq!(app.pedal_chain, a);
    }
}
