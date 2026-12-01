//! Opt-in first-run wizard captures. Plan names before constructing any harness,
//! so an exact filter renders the same single frame as a full matrix run.

use std::path::Path;

use eframe::egui::Vec2;
use guitar_core::shared::i18n::LanguagePref;
use guitar_core::shared::settings::{AppSettings, ThemePref};

use super::{MID, PHONE, WIDE, language, offline_harness, save};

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
    route_channel: bool,
    theme: ThemePref,
    size: Vec2,
}

fn plan(lang: &str, needle: &str) -> Vec<Capture> {
    let mut captures = Vec::new();
    for (step, label, no_audio) in [
        (1, "devices", false),
        (1, "routed", false),
        (1, "devices_no_audio", true),
        (2, "buffer", false),
        (3, "latency", false),
        (4, "starter_tone", false),
        (5, "finish", false),
    ] {
        for (theme, palette) in [(ThemePref::Dark, "dark"), (ThemePref::Light, "light")] {
            for size in [PHONE, MID, WIDE] {
                let (w, h) = (size.x, size.y);
                let suffix = format!("{step:02}_{label}_{lang}_{palette}_{w:.0}x{h:.0}");
                if suffix.contains(needle) {
                    captures.push(Capture {
                        name: format!("onboarding_{suffix}"),
                        step,
                        no_audio,
                        route_channel: label == "routed",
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
    if needle == "device_access" { return device_access(); }
    if needle == "walkthrough" {
        return walkthrough();
    }
    // Run these as opt-in simulations, not photos.
    if needle == "save_error" {
        return failed_save();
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
        // Body content may scroll at phone size; the way forward and the exit must not.
        use egui_kittest::kittest::Queryable;
        use guitar_core::shared::i18n::tr;
        if capture.route_channel {
            let action = tr("Use input 2", "Usar entrada 2");
            harness
                .query_by_label(action)
                .ok_or_else(|| format!("{}: missing jack suggestion", capture.name))?
                .click();
            harness.run_steps(4);
            if harness.query_by_label(action).is_some()
                || harness
                    .query_by_label_contains(tr("Signal detected. Strum", "Sinal detectado. Toque"))
                    .is_none()
            {
                return Err(format!(
                    "{}: choosing the suggested jack did not recover the signal",
                    capture.name
                ));
            }
        }
        let next = match capture.step {
            4 => tr("Use tone & continue", "Usar timbre e continuar"),
            5 => tr("Finish setup", "Concluir"),
            _ => tr("Continue", "Continuar"),
        };
        for action in [next, tr("Later", "Depois")] {
            let rect = harness
                .query_by_label(action)
                .ok_or_else(|| format!("{}: missing {action}", capture.name))?
                .rect();
            if rect.left() < 0.0 || rect.top() < 0.0 || rect.right() > capture.size.x || rect.bottom() > capture.size.y
            {
                return Err(format!("{}: {action} outside viewport: {rect:?}", capture.name));
            }
        }
        save(&mut harness, dir, &capture.name);
        if capture.route_channel {
            // Check the unrestricted manual picker too. kittest's accessibility
            // click doesn't depend on the menu's position on phone vs desktop.
            harness
                .query_by_role_and_label(
                    eframe::egui::accesskit::Role::ComboBox,
                    tr("Interface channel", "Canal da interface"),
                )
                .ok_or("missing interface channel picker")?
                .click();
            harness.run_steps(3);
            harness
                .query_by_label(tr("Input 1", "Entrada 1"))
                .ok_or("first channel not in picker")?
                .click();
            harness.run_steps(3);
            if harness.query_by_label(tr("Use input 2", "Usar entrada 2")).is_none() {
                return Err(format!(
                    "{}: switching back manually did not restore jack guidance",
                    capture.name
                ));
            }
        }
    }
    Ok(())
}

/// Inspect the widget tree, not screenshot pixels: role, localized name,
/// complete current value and activation all matter to nonvisual users.
fn device_access() -> Result<(), String> {
    use egui_kittest::kittest::Queryable;
    use eframe::egui::{Key, accesskit::Role};
    use guitar_core::shared::i18n::tr;
    let mut named = 0;
    let mut valued = 0;
    let mut opened = 0;
    for theme in [ThemePref::Dark, ThemePref::Light] {
        for size in [PHONE, WIDE] {
            for disconnected in [false, true] {
                let mut settings = AppSettings::default();
                settings.ui.theme = theme;
                let (mut h, _) = offline_harness(settings, size, 1.0, |app| app.show_onboarding_snapshot(1, disconnected));
                h.run_steps(4);
                for (label, expected) in [
                    (tr("Input", "Entrada"), tr("USB interface · instrument", "Interface USB · instrumento")),
                    (tr("Output", "Saída"), tr("USB interface · headphones", "Interface USB · fones")),
                ] {
                    let expected = if disconnected { tr("(none)", "(nenhum)") } else { expected };
                    let Some(node) = h.query_by_role_and_label(Role::ComboBox, label) else { continue };
                    named += 1;
                    if node.value().as_deref() != Some(expected) { continue; }
                    valued += 1;
                    node.click();
                    h.run_steps(3);
                    // In the fixed fixture, opening the list paints its single value as a label.
                    if h.query_by_role_and_label(Role::Label, expected).is_some() { opened += 1; }
                    h.key_press(Key::Escape);
                    h.run_steps(3);
                }
            }
        }
    }
    println!("Device controls: {named}/16 named, {valued}/16 report expected value, {opened}/16 menus opened.");
    if (named, valued, opened) == (16, 16, 16) { Ok(()) } else { Err("unidentified, valueless or unreachable device control".into()) }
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
    // The UI writes asynchronously. Wait for the bookmark rather than treating
    // four fast offscreen paints as four wall-clock video frames.
    let saved_when = |ready: &dyn Fn(&AppSettings) -> bool| -> Result<AppSettings, String> {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let saved = load_settings();
            if ready(&saved) {
                return Ok(saved);
            }
            if std::time::Instant::now() >= until {
                return Err("timed out waiting for setup settings".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    let next = tr("Continue", "Continuar");
    let setup = tr("Sound check…", "Passagem de som…");
    let (other, original, heading) = if language() == LanguagePref::Portuguese {
        ("English", "Português", "Connect your guitar")
    } else {
        ("Português", "English", "Conecte sua guitarra")
    };
    click(&mut app, other)?;
    if app.query_by_label(heading).is_none() {
        return Err("language did not change in place".into());
    }
    click(&mut app, original)?;
    if app.query_by_label(tr("Retry audio", "Tentar áudio de novo")).is_none() {
        return Err("no way to retry without audio".into());
    }
    click(&mut app, next)?;
    click(&mut app, tr("Later", "Depois"))?;
    let paused = saved_when(&|s| s.onboarding_done && s.onboarding_step == 2)?;
    if paused.ui.language != language() {
        return Err("language did not survive the bookmark".into());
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
    click(&mut app, tr("Use tone & continue", "Usar timbre e continuar"))?;
    click(&mut app, tr("Tuner", "Afinador"))?;
    let done = saved_when(&|s| s.onboarding_done && s.onboarding_step == 0)?;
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
    saved_when(&|s| !s.onboarding_done && s.onboarding_step == 1)?;
    println!(
        "No-device walkthrough passed: Later, restart, F1 resume, offline tone load, Finish to Tuner, Settings reopen."
    );
    Ok(())
}

/// A regular file where the scratch config directory should be causes ENOTDIR,
/// without changing permissions or touching the user's config. Exercise recovery.
fn failed_save() -> Result<(), String> {
    use egui_kittest::kittest::Queryable;
    use guitar_core::shared::i18n::tr;
    let config = std::env::var_os("XDG_CONFIG_HOME").ok_or("missing scratch config")?;
    std::fs::File::create_new(config).map_err(|e| e.to_string())?;
    let (mut app, _input) = offline_harness(AppSettings::default(), PHONE, 1.0, |_| {});
    app.run_steps(4);
    app.get_by_label(tr("Continue", "Continuar")).click();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < until {
        app.step();
        if app
            .query_by_label_contains(tr("Could not save setup:", "Não foi possível salvar a configuração:"))
            .is_some()
            && app.query_by_label(tr("Later", "Depois")).is_some()
        {
            println!("Save error shown on the buffer screen; exit remains available.");
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err("a failed bookmark save was not visible".into())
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
            assert_eq!(captures.len(), 42);
            for theme in [ThemePref::Dark, ThemePref::Light] {
                for size in [PHONE, MID, WIDE] {
                    let views: Vec<_> = captures
                        .iter()
                        .filter(|s| s.theme == theme && s.size == size)
                        .map(|s| (s.step, s.no_audio, s.route_channel))
                        .collect();
                    assert_eq!(
                        views,
                        [
                            (1, false, false),
                            (1, false, true),
                            (1, true, false),
                            (2, false, false),
                            (3, false, false),
                            (4, false, false),
                            (5, false, false)
                        ]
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
        assert_eq!(plan("en", selection("onboarding_no_audio").unwrap()).len(), 6);
        let mid = plan("en", selection("onboarding_720x820").unwrap());
        assert_eq!(mid.len(), 14);
        assert!(mid.iter().all(|c| c.size == MID && c.name.ends_with("_720x820")));
        let name = "onboarding_03_latency_pt_light_390x844";
        let needle = selection(name).unwrap();
        let captures = plan("pt", needle);
        assert_eq!(captures.len(), 1);
        assert_eq!(captures[0].name, name);
        assert!(plan("en", needle).is_empty());
        let routed = plan("pt", "01_routed_pt_light_390x844");
        assert_eq!(routed.len(), 1);
        assert!(routed[0].route_channel && !routed[0].no_audio);
    }
}
