//! Same states and input at each breakpoint: useful for paired visual audits.
//! No accounts, online searches, audio devices or private tab files needed.

use super::*;

/// Exercise the real batch failure view without a Spotify account, YouTube
/// request, fake worker messages, or writing a tab. The missing executable
/// is a path in the tool's private scratch directory, never a PATH lookup.
pub(super) fn batch_error(dir: &Path, scratch: &Path) {
    use guitar_core::frontend::{BatchItem, BatchJob, style};
    use guitar_core::transcribe::Request;
    guitar_core::shared::i18n::set_language(language().resolve());
    let request = Request {
        audio_path: PathBuf::new(), title: String::new(), artist: String::new(), separate: false,
        guitar_model: Default::default(), fingering: Default::default(), tone: false, guitar_colour: None,
        guitar: true, bass: false, drums: false, others: false, output_dir: scratch.join("batch"),
        spotify_track_id: None, youtube_video_id: None,
    };
    let item = BatchItem { title: "Pilot Light".into(), artist: "Guitar Virtual Amp".into(), spotify_track_id: None, duration_secs: None };
    let mut job = BatchJob::start(scratch.join("missing-yt-dlp"), request, vec![item]);
    let mut settings = AppSettings::default();
    for _ in 0..100 {
        job.poll(&mut settings);
        if !job.is_running() { break; }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(!job.is_running(), "offline batch fixture did not finish");
    for (theme, mode) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
        settings.ui.theme = theme;
        for size in [PHONE, egui::vec2(720.0, 820.0), WIDE] {
            let output = dir.join(format!("{mode}-{}", size.x as u32));
            std::fs::create_dir_all(&output).expect("batch output directory");
            let mut last = None;
            let mut h = egui_kittest::Harness::builder().with_size(size).build_ui(|ui| {
                style::apply(ui.ctx(), &settings.ui, size.x < style::NARROW_WIDTH, &mut last);
                job.ui(ui);
            });
            h.run_steps(4);
            let path = output.join("batch.png");
            h.render().expect("batch render").save(&path).expect("write batch image");
            println!("{}", path.display());
        }
    }
}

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
                if page == Page::Pedalboard {
                    h.get_by_label(tr("➕ Add pedal", "➕ Adicionar pedal")).click();
                    h.run_steps(3);
                    h.get_by_label("Phaser"); // real menu, not a blank popup
                    save(&mut h, &output, "add_menu");
                    h.key_press(egui::Key::Escape);
                    h.run_steps(2);
                }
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
            // A raw pointer click can hit the score instead when the button
            // is scrolled out of view. Assert that both panels really opened.
            h.get_by_label("🔁 Loop").click_accesskit();
            h.step();
            h.get_by_label(tr("🎯 Practice", "🎯 Prática")).click_accesskit();
            h.run_steps(4);
            h.get_by_label(tr("Speed trainer", "Treino de velocidade"));
            h.get_by_label(tr("hit map", "mapa de acertos"));
            save(&mut h, &output, "practice");
            h.get_by_label(tr("hit map", "mapa de acertos")).scroll_to_me();
            h.run_steps(24);
            save(&mut h, &output, "practice_tools");
        }
    }
}
