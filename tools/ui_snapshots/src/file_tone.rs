//! Exercise an original GP8 opening rig on the real Tabs page, including the
//! touch-accessible mapping report and the transfer to the live pedalboard.
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use egui_kittest::kittest::Queryable;
use guitar_core::frontend::gui::Page;
use guitar_core::shared::i18n::tr;
use guitar_core::shared::preset::{Preset, save_to_file, user_preset_dir};
use guitar_core::shared::settings::{AppSettings, ThemePref};

pub(super) fn shots(dir: &Path, scratch: &Path) {
    std::fs::create_dir_all(scratch).expect("create private fixture directory");
    let tab = scratch.join("Soundcheck.gp");
    let mut zip =
        zip::ZipWriter::new(std::fs::File::create(&tab).expect("create original fixture"));
    zip.start_file(
        "Content/score.gpif",
        zip::write::SimpleFileOptions::default(),
    )
    .expect("score entry");
    zip.write_all(include_bytes!(
        "../../../guitar_core/tests/fixtures/rse_opening.gpif"
    ))
    .expect("write score");
    zip.finish().expect("finish fixture");
    // The user's matching song preset stays the first choice. Only the
    // scratch data directory is visible to this process.
    let preset = Preset {
        name: "My Soundcheck".into(),
        song: Some("Soundcheck".into()),
        artist: None,
        author: None,
        tags: vec![format!(
            "{}Guitar",
            guitar_core::shared::tab::tone::TRACK_TAG_PREFIX
        )],
        pedals: vec![],
    };
    save_to_file(
        &preset,
        &user_preset_dir()
            .expect("scratch presets")
            .join("soundcheck.json"),
    )
    .expect("seed preset");
    for (theme, colour) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
        for (size, width) in [(super::WIDE, "wide"), (super::PHONE, "phone")] {
            let mut settings = AppSettings {
                last_tab: Some(tab.clone()),
                ..Default::default()
            };
            settings.ui.theme = theme;
            let (mut h, _tx) = super::harness_with(settings, size, Some(Page::Tabs), 1.0, true);
            let apply = tr("Apply file amp settings", "Usar timbre do arquivo");
            let details = tr("Rig details · skipped: 1", "Detalhes · ignorados: 1");
            for _ in 0..80 {
                h.step();
                if h.query_by_label(apply).is_some()
                    && h.query_by_label("⭐ My Soundcheck").is_some()
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let user = h.get_by_label("⭐ My Soundcheck").rect();
            let file = h.get_by_label(apply).rect();
            assert!(
                user.center().y < file.center().y || user.right() <= file.left(),
                "song preset precedes file suggestion"
            );
            let basename = format!("file_tone_{width}_{colour}");
            super::save(&mut h, dir, &basename);
            h.get_by_label(details).click();
            h.run_steps(3);
            h.get_by_label(tr(
                "X99_CustomEcho: not mapped",
                "X99_CustomEcho: sem equivalente",
            ));
            super::save(&mut h, dir, &format!("{basename}_details"));
            h.key_press(eframe::egui::Key::Escape);
            h.run_steps(2);
            h.get_by_label(apply).click();
            h.run_steps(2);
            h.get_by_label(tr(
                "Tone applied to the pedal chain.",
                "Timbre aplicado à cadeia de pedais.",
            ));
            if width == "wide" && colour == "dark" {
                h.state_mut().set_page(Page::Pedalboard);
                h.run_steps(3);
                super::save(&mut h, dir, &format!("{basename}_board"));
                h.state_mut().set_page(Page::Tabs);
                h.run_steps(3);
            }
            // Track two has no saved song preset and its only amp is bypassed.
            // It must keep the GM suggestion; the dry draft takes a separate tap.
            // The name beside Solo is a mixer mute checkbox, not the track
            // selector. The first transport combo is Show, before Count-in.
            h.get_all_by_role(eframe::egui::accesskit::Role::ComboBox)
                .next()
                .expect("track selector")
                .click();
            h.run_steps(2);
            h.get_all_by_label("Rhythm")
                .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
                .expect("Rhythm in the track selector")
                .click();
            h.run_steps(3);
            h.get_by_label(tr(
                "Apply \"Pop Clean\" (factory)",
                "Aplicar \"Pop Clean\" (fábrica)",
            ));
            assert!(h.query_by_label(apply).is_none());
            h.get_by_label(tr("Rig details", "Detalhes do timbre"))
                .click();
            h.run_steps(3);
            let dry = tr("Use bypassed board", "Usar pedaleira com pedais desligados");
            h.get_by_label(dry);
            super::save(&mut h, dir, &format!("{basename}_bypassed"));
            h.get_by_label(dry).click();
            h.run_steps(3);
            h.get_by_label(tr(
                "Tone applied to the pedal chain.",
                "Timbre aplicado à cadeia de pedais.",
            ));
        }
    }
}
