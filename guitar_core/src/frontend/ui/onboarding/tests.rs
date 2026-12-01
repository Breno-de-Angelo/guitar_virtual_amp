use super::*;
use crate::backend::capture::AudioSetup;
use crate::shared::settings::PresetRef;

#[test]
fn onboarding_can_pause_resume_restart_and_finish_with_no_devices() {
    let mut settings = AppSettings {
        last_preset: Some(PresetRef::Factory("Clean Jazz".into())),
        buffer_frames: Some(128),
        ..Default::default()
    };
    let (tx, _rx) = crossbeam::channel::bounded(128);
    let mut setup = AudioSetup::without_audio(tx);
    let mut devices = DeviceManager::new(&mut setup, &settings);
    let mut wizard = Onboarding::new(&settings);
    let mut io = SetupFrame {
        devices: &mut devices,
        chain: &[],
        settings: &mut settings,
        meter: MeterState::default(),
        muted: false,
        recording: false,
        probe_prepared: false,
        probe: &ProbeState::Idle,
        preset_name: Some("Clean Jazz"),
    };
    let mut out = SetupOutput::default();
    assert!(wizard.open);
    assert_eq!(wizard.step, Step::Devices);
    wizard.navigate(Nav::Go(Step::Buffer), &mut io, &mut out);
    // Closing the whole app mid-guide is different from pressing Later.
    let interrupted = Onboarding::new(io.settings);
    assert!(interrupted.open);
    assert_eq!(interrupted.step, Step::Buffer);
    wizard.navigate(Nav::Later, &mut io, &mut out);
    let saved = serde_json::to_string(io.settings).unwrap();
    *io.settings = serde_json::from_str(&saved).unwrap();
    let mut returning = Onboarding::new(io.settings);
    assert!(!returning.open && io.settings.onboarding_done);
    returning.reopen(io.settings);
    assert!(returning.open);
    assert_eq!(returning.step, Step::Buffer);
    for step in [Step::Latency, Step::Tone, Step::Finish] {
        returning.navigate(Nav::Go(step), &mut io, &mut out);
    }
    returning.navigate(Nav::Finish(Page::Tabs), &mut io, &mut out);
    assert_eq!(out.page, Some(Page::Tabs));
    assert_eq!(io.settings.onboarding_step, 0);
    assert!(!Onboarding::new(io.settings).open);
    assert_eq!(io.settings.buffer_frames, Some(128));
    assert_eq!(io.settings.last_preset, Some(PresetRef::Factory("Clean Jazz".into())));
    assert!(out.chain.is_none() && out.probe.is_none());
    assert!(!io.devices.request_test_tone());
    assert!(io.devices.output_telemetry().is_none());
    returning.reopen(io.settings);
    assert_eq!(returning.step, Step::Devices);
}

#[test]
fn onboarding_selections_and_status_text_keep_readable_contrast_in_both_themes() {
    fn luminance(c: egui::Color32) -> f64 {
        let linear = |channel: u8| {
            let s = f64::from(channel) / 255.0;
            if s < 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
    }
    for visuals in [egui::Visuals::dark(), egui::Visuals::light()] {
        let ctx = egui::Context::default();
        ctx.set_visuals(visuals);
        let p = setup_palette(&ctx);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                selected_colors(ui, &p);
                let s = ui.visuals().selection;
                for (fg, bg) in [(s.stroke.color, s.bg_fill), (p.ok, p.card), (p.warn, p.card)] {
                    let (a, b) = (luminance(fg), luminance(bg));
                    let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    assert!(ratio >= 4.5, "{fg:?} on {bg:?}: {ratio}");
                }
            });
        });
    }
}

#[test]
fn onboarding_unknown_bookmark_still_has_a_start_and_exit() {
    for n in [0, 6, 255] {
        assert_eq!(Step::saved(n), Step::Devices);
    }
    for s in Step::ALL {
        assert_eq!(Step::saved(s as u8), s);
    }
}
