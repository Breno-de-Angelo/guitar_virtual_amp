//! Same states and input at each breakpoint: useful for paired visual audits.
//! No accounts, online searches, audio devices or private tab files needed.

use super::*;

pub(super) fn render(dir: &Path, scratch: &Path) {
    let mut library = AppSettings::default();
    seed_library(scratch, &mut library);
    library.last_preset = Some(PresetRef::Factory("Metal High Gain".into()));
    let tab = demo_tab(scratch);
    for (theme, mode) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
        for size in [PHONE, egui::vec2(720.0, 820.0), WIDE] {
            let output = dir.join(format!("{mode}-{}", size.x as u32));
            std::fs::create_dir_all(&output).expect("matrix output directory");
            let mut settings = library.clone();
            settings.ui.theme = theme;
            let (mut h, tx) = harness(settings.clone(), size, Some(Page::Pedalboard));
            for page in Page::ALL {
                h.state_mut().set_page(page);
                for _ in 0..6 {
                    if matches!(page, Page::Tuner | Page::Analyzer) {
                        for i in 0..4096 {
                            let t = i as f64 / 48_000.0;
                            let v = 0.4 * (std::f64::consts::TAU * 110.0 * t).sin();
                            let _ = tx.try_send((v * 32767.0) as i16);
                        }
                    }
                    h.step();
                }
                save(&mut h, &output, &page.key().to_ascii_lowercase());
            }
            h.state_mut().show_transcription_form("", "");
            h.run_steps(3);
            save(&mut h, &output, "transcribe");
            h.key_press(egui::Key::F1);
            h.run_steps(3);
            save(&mut h, &output, "shortcuts");
            drop(h);

            settings.last_tab = Some(tab.clone());
            let (mut h, _tx) = harness(settings, size, Some(Page::Tabs));
            // The GP5 import is asynchronous. Wait for the actual controls,
            // not a presumed disk speed. No network or synthesis is required.
            for _ in 0..100 {
                h.step();
                if h.query_by_label("🔁 Loop").is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            h.get_by_label("🔁 Loop").click();
            h.step();
            h.get_by_label(tr("🎯 Practice", "🎯 Prática")).click();
            h.run_steps(4);
            save(&mut h, &output, "practice");
        }
    }
}
