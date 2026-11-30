//! Opt-in first-run wizard captures. Plan names before constructing any harness,
//! so an exact filter renders the same single frame as a full matrix run.

use std::path::Path;

use eframe::egui::Vec2;
use guitar_core::shared::i18n::LanguagePref;
use guitar_core::shared::settings::{AppSettings, ThemePref};

use super::{PHONE, WIDE, language, offline_harness, save};

/// Like `site`, this group does not change the unfiltered set of app pages.
pub(super) fn selection(filter: &str) -> Option<&str> {
    if filter == "onboarding" {
        Some("")
    } else {
        filter.strip_prefix("onboarding_")
    }
}

struct Capture {
    name: String,
    step: u8,
    no_audio: bool,
    theme: ThemePref,
    size: Vec2,
}

fn plan(lang: &str, needle: &str) -> Vec<Capture> {
    let mut captures = Vec::new();
    for (step, label, no_audio) in [
        (1, "devices", false),
        (1, "devices_no_audio", true),
        (2, "buffer", false),
        (3, "latency", false),
        (4, "starter_tone", false),
        (5, "finish", false),
    ] {
        for (theme, palette) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
            for size in [PHONE, WIDE] {
                let (w, h) = (size.x, size.y);
                let suffix = format!("{step:02}_{label}_{lang}_{palette}_{w:.0}x{h:.0}");
                if suffix.contains(needle) {
                    captures.push(Capture {
                        name: format!("onboarding_{suffix}"),
                        step,
                        no_audio,
                        theme,
                        size,
                    });
                }
            }
        }
    }
    captures
}

pub(super) fn render(dir: &Path, needle: &str) -> Result<(), String> {
    if needle == "walkthrough" {
        return walkthrough();
    }
    let lang = if language() == LanguagePref::Portuguese {
        "pt"
    } else {
        "en"
    };
    let captures = plan(lang, needle);
    if captures.is_empty() {
        return Err(format!(
            "no onboarding captures match '{needle}' for GVA_SNAPSHOT_LANG={lang}"
        ));
    }
    for capture in captures {
        let mut settings = AppSettings {
            onboarding_done: false,
            ..Default::default()
        };
        settings.ui.theme = capture.theme;
        let (mut harness, _tx) = offline_harness(settings, capture.size, 1.0, |app| {
            // Both paths draw the actual wizard. For no_audio, keep the real
            // without_audio startup error; never clear it or feed demo samples.
            app.show_onboarding_snapshot(capture.step, capture.no_audio);
        });
        harness.run_steps(4);
        save(&mut harness, dir, &capture.name);
    }
    Ok(())
}

/// Drive the actual first-run UI (no preview hook) through both reopen paths. The
/// caller's scratch XDG directories let us check what a second launch would read.
fn walkthrough() -> Result<(), String> {
    use egui_kittest::kittest::Queryable;
    use guitar_core::frontend::gui::{AudioApp, Page};
    use guitar_core::shared::{
        i18n::tr,
        settings::{PresetRef, load_settings},
    };
    let (mut app, _input) = offline_harness(AppSettings::default(), PHONE, 1.0, |_| {});
    app.run_steps(4);
    let click = |h: &mut egui_kittest::Harness<'_, AudioApp>, text: &str| -> Result<(), String> {
        h.query_by_label(text)
            .ok_or_else(|| format!("missing control: {text}"))?
            .click();
        h.run_steps(4);
        Ok(())
    };
    let next = tr("Continue", "Continuar");
    let setup = tr("Sound check…", "Passagem de som…");
    if app.query_by_label(tr("Retry audio", "Tentar áudio de novo")).is_none() {
        return Err("no way to retry without audio".into());
    }
    click(&mut app, next)?;
    click(&mut app, tr("Later", "Depois"))?;
    let paused = load_settings();
    if !paused.onboarding_done || paused.onboarding_step != 2 {
        return Err("Later did not remember the buffer step".into());
    }
    // Real restart: no first-run popup, and F1 resumes the bookmark.
    drop(app);
    let (mut app, _input) = offline_harness(paused, PHONE, 1.0, |_| {});
    app.run_steps(4);
    if app.query_by_label(next).is_some() {
        return Err("setup repeated after Later".into());
    }
    app.key_press(eframe::egui::Key::F1);
    app.run_steps(4);
    click(&mut app, setup)?;
    if app
        .query_by_label(tr("Find a stable buffer", "Encontre um buffer estável"))
        .is_none()
    {
        return Err("F1 did not resume step 2".into());
    }
    click(&mut app, next)?; // buffer: skip without a device
    click(&mut app, next)?; // latency: skip without a return path
    click(&mut app, "Crunch")?;
    click(&mut app, tr("Use Blues Crunch", "Usar Blues Crunch"))?;
    click(&mut app, next)?;
    click(&mut app, tr("Tuner", "Afinador"))?;
    let done = load_settings();
    if !done.onboarding_done
        || done.onboarding_step != 0
        || done.ui.last_page.as_deref() != Some("Tuner")
        || done.last_preset != Some(PresetRef::Factory("Blues Crunch".into()))
    {
        return Err("finish did not preserve the chosen tone and destination".into());
    }
    app.state_mut().set_page(Page::Settings);
    app.run_steps(4);
    click(&mut app, setup)?;
    if app
        .query_by_label(tr("Connect your guitar", "Conecte sua guitarra"))
        .is_none()
    {
        return Err("Settings did not reopen a finished setup".into());
    }
    println!(
        "No-device walkthrough passed: Later, restart, F1 resume, offline tone load, Finish to Tuner, Settings reopen."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn matrix_has_every_step_and_a_separate_no_audio_view() {
        let mut names = HashSet::new();
        for lang in ["en", "pt"] {
            let captures = plan(lang, "");
            assert_eq!(captures.len(), 24);
            for theme in [ThemePref::Dark, ThemePref::Light] {
                for size in [PHONE, WIDE] {
                    let views: Vec<_> = captures
                        .iter()
                        .filter(|s| s.theme == theme && s.size == size)
                        .map(|s| (s.step, s.no_audio))
                        .collect();
                    assert_eq!(
                        views,
                        [(1, false), (1, true), (2, false), (3, false), (4, false), (5, false)]
                    );
                }
            }
            for capture in captures {
                assert!(names.insert(capture.name));
            }
        }
    }

    #[test]
    fn filters_do_not_select_unrelated_frames() {
        for filter in ["", "site", "settings", "phone", "dark"] {
            assert_eq!(selection(filter), None);
        }
        assert_eq!(selection("onboarding"), Some(""));
        assert_eq!(plan("en", selection("onboarding_no_audio").unwrap()).len(), 4);
        let name = "onboarding_03_latency_pt_light_390x844";
        let needle = selection(name).unwrap();
        let captures = plan("pt", needle);
        assert_eq!(captures.len(), 1);
        assert_eq!(captures[0].name, name);
        assert!(plan("en", needle).is_empty());
    }
}
