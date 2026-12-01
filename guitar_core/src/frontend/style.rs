//! App-wide look: colors, spacing and the `egui::Style` built from them.
//! See `docs/style-guide.md` for the reasoning behind these values.
//!
//! Every page imports its colors and sizes from here instead of hardcoding
//! them, so the theme can change in one place.

use eframe::egui::{self, Color32, CornerRadius, Margin, Stroke, Theme, Vec2};

use crate::shared::pedals::PedalCategory;
use crate::shared::settings::{ThemePref, UiPrefs};

/// Spacing scale, in points. Use these instead of ad-hoc numbers.
pub mod space {
    pub const XS: f32 = 4.0;
    pub const S: f32 = 8.0;
    pub const M: f32 = 12.0;
    pub const L: f32 = 16.0;
    pub const XL: f32 = 24.0;
}

/// Text sizes, in points.
pub mod text {
    pub const SMALL: f32 = 12.0;
    pub const BODY: f32 = 14.0;
    pub const HEADING: f32 = 18.0;
    /// Big readouts: the tuner note, the BPM.
    pub const DISPLAY: f32 = 44.0;
}

/// Below this window width the navigation moves to a bottom bar and the
/// controls grow to touch size.
pub const NARROW_WIDTH: f32 = 720.0;
/// Minimum side of a standalone touch control: 48 dp (also exceeds the
/// Apple HIG's 44 pt minimum). A drawn glyph need not fill its hit box.
pub const TOUCH_TARGET: f32 = 48.0;
/// Width of a pedal card on the pedalboard.
pub const PEDAL_CARD_WIDTH: f32 = 212.0;
/// Diameter of a knob.
pub const KNOB_SIZE: f32 = 44.0;
pub const CARD_RADIUS: u8 = 8;

/// Semantic colors for one theme.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    /// Brand / selection color: warm amber, like an amp's pilot light.
    pub accent: Color32,
    /// Accent for text on top of `accent`.
    pub on_accent: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub danger: Color32,
    /// Bypass LED when the pedal is on / off.
    pub led_on: Color32,
    pub led_off: Color32,
    /// Window and page background.
    pub background: Color32,
    /// Side/top bars.
    pub panel: Color32,
    /// Pedal cards and grouped sections.
    pub card: Color32,
    pub card_stroke: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    /// Knob body and slider rail.
    pub control: Color32,
    /// Functional outline. `card_stroke` is a quieter, decorative divider.
    pub control_stroke: Color32,
    /// Opaque tonal fill under selected text (not the solid primary button).
    pub selected: Color32,
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            dark: true,
            accent: Color32::from_rgb(255, 170, 60),
            on_accent: Color32::from_rgb(30, 22, 10),
            ok: Color32::from_rgb(90, 210, 110),
            warn: Color32::from_rgb(240, 200, 70),
            danger: Color32::from_rgb(255, 133, 129),
            led_on: Color32::from_rgb(255, 70, 50),
            led_off: Color32::from_rgb(70, 40, 40),
            background: Color32::from_rgb(22, 22, 25),
            panel: Color32::from_rgb(30, 30, 34),
            card: Color32::from_rgb(40, 40, 45),
            card_stroke: Color32::from_rgb(60, 60, 68),
            text: Color32::from_rgb(225, 225, 230),
            text_dim: Color32::from_rgb(171, 171, 180),
            control: Color32::from_rgb(58, 58, 64),
            control_stroke: Color32::from_rgb(134, 134, 145),
            selected: Color32::from_rgb(71, 53, 31),
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            // Dark enough for 4.5:1 against the background and cards, and
            // for white text on it (WCAG AA), like the download page needs.
            accent: Color32::from_rgb(129, 68, 0),
            on_accent: Color32::WHITE,
            ok: Color32::from_rgb(21, 99, 50),
            warn: Color32::from_rgb(120, 85, 0),
            danger: Color32::from_rgb(172, 37, 40),
            led_on: Color32::from_rgb(230, 40, 30),
            led_off: Color32::from_rgb(200, 180, 180),
            background: Color32::from_rgb(244, 243, 240),
            panel: Color32::from_rgb(234, 232, 228),
            card: Color32::from_rgb(252, 252, 250),
            card_stroke: Color32::from_rgb(205, 202, 196),
            text: Color32::from_rgb(30, 30, 34),
            text_dim: Color32::from_rgb(84, 84, 93),
            control: Color32::from_rgb(215, 212, 206),
            control_stroke: Color32::from_rgb(120, 115, 107),
            selected: Color32::from_rgb(246, 229, 206),
        }
    }

    /// The palette matching the theme egui is currently drawing with.
    pub fn of(ctx: &egui::Context) -> Self {
        if ctx.style().visuals.dark_mode { Self::dark() } else { Self::light() }
    }

    /// Stripe color of a pedal card, by what kind of effect it is.
    pub fn category(&self, category: PedalCategory) -> Color32 {
        // Family names also appear as small text on menu, chip and card
        // surfaces. An 80% brightness copy of the dark hues fails in daylight.
        let (night, day) = match category {
            PedalCategory::Dynamics => ((105, 180, 240), (40, 87, 128)),
            PedalCategory::Drive => ((255, 130, 98), (153, 61, 35)),
            PedalCategory::Amp => ((240, 160, 50), (126, 79, 2)),
            PedalCategory::Filter => ((203, 145, 239), (116, 64, 146)),
            PedalCategory::Modulation => ((80, 200, 170), (22, 103, 84)),
            PedalCategory::Pitch => ((240, 132, 188), (147, 58, 104)),
            PedalCategory::Time => ((140, 162, 255), (70, 83, 155)),
            PedalCategory::Utility => return self.text_dim,
        };
        let (r, g, b) = if self.dark { night } else { day };
        Color32::from_rgb(r, g, b)
    }

    /// Green-yellow-red for a level meter at `level` (0..1 of full scale).
    pub fn meter(&self, level: f32) -> Color32 {
        if level >= 0.98 {
            self.danger
        } else if level >= 0.7 {
            self.warn
        } else {
            self.ok
        }
    }
}

/// Fill of text fields: darker than both the page background and the cards,
/// so a field reads as a slot on either.
fn text_field_fill(palette: &Palette) -> Color32 {
    if palette.dark { Color32::from_rgb(12, 12, 14) } else { Color32::from_rgb(232, 230, 226) }
}

fn visuals(palette: &Palette) -> egui::Visuals {
    let mut v = if palette.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = palette.background;
    v.window_fill = palette.panel;
    v.extreme_bg_color = if palette.dark { Color32::from_rgb(16, 16, 18) } else { Color32::WHITE };
    v.faint_bg_color = palette.card;
    v.selection.bg_fill = palette.selected;
    v.weak_text_color = Some(palette.text_dim);
    v.selection.stroke = Stroke::new(1.0_f32, palette.accent);
    v.hyperlink_color = palette.accent;
    // Keep the meter's amber, but darken it for small warning text on light surfaces.
    v.warn_fg_color = if palette.dark { palette.warn } else { palette.warn.lerp_to_gamma(Color32::BLACK, 0.2) };
    v.error_fg_color = palette.danger;
    v.slider_trailing_fill = true;
    v.window_corner_radius = CornerRadius::same(CARD_RADIUS);
    v.menu_corner_radius = CornerRadius::same(6);
    let radius = CornerRadius::same(5);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = radius;
        w.fg_stroke.color = palette.text;
    }
    v.widgets.inactive.weak_bg_fill = palette.control;
    v.widgets.inactive.bg_fill = palette.control;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, palette.control_stroke);
    v.text_edit_bg_color = Some(text_field_fill(palette));
    for w in [&mut v.widgets.hovered, &mut v.widgets.open, &mut v.widgets.active] {
        w.bg_fill = palette.selected;
        w.weak_bg_fill = palette.selected;
        w.bg_stroke = Stroke::new(1.0_f32, palette.accent);
    }
    // egui also uses the active visuals for keyboard focus.
    v.widgets.active.bg_stroke.width = 2.0;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, palette.card_stroke);
    v
}

fn spacing(style: &mut egui::Style, touch: bool) {
    let s = &mut style.spacing;
    s.item_spacing = Vec2::new(space::S, 6.0);
    s.button_padding = Vec2::new(space::S, 4.0);
    s.window_margin = Margin::same(space::M as i8);
    s.menu_margin = Margin::same(space::S as i8);
    s.slider_width = 140.0;
    s.combo_width = 140.0;
    s.interact_size.y = if touch { TOUCH_TARGET } else { 24.0 };
    s.icon_width = if touch { 20.0 } else { 14.0 };
    s.icon_spacing = 6.0;
    s.scroll.bar_width = if touch { 10.0 } else { 8.0 };
    for (text_style, font) in style.text_styles.iter_mut() {
        font.size = match text_style {
            egui::TextStyle::Small => text::SMALL,
            egui::TextStyle::Heading => text::HEADING,
            egui::TextStyle::Monospace => 13.0,
            _ => text::BODY,
        };
    }
}

/// What [`apply`] last set, so it only touches the context when it changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AppliedStyle {
    theme: ThemePref,
    zoom: f32,
    touch: bool,
}

/// Installs the theme, spacing and zoom. Cheap to call every frame: it
/// returns early when nothing changed since `last`.
pub fn apply(ctx: &egui::Context, prefs: &UiPrefs, touch: bool, last: &mut Option<AppliedStyle>) {
    let wanted = AppliedStyle { theme: prefs.theme, zoom: prefs.zoom, touch };
    if *last == Some(wanted) {
        return;
    }
    *last = Some(wanted);
    ctx.set_visuals_of(Theme::Dark, visuals(&Palette::dark()));
    ctx.set_visuals_of(Theme::Light, visuals(&Palette::light()));
    ctx.all_styles_mut(|style| spacing(style, touch));
    ctx.set_theme(match prefs.theme {
        ThemePref::Dark => egui::ThemePreference::Dark,
        ThemePref::Light => egui::ThemePreference::Light,
        ThemePref::System => egui::ThemePreference::System,
    });
    let zoom = prefs.zoom.clamp(0.5, 3.0);
    if (ctx.zoom_factor() - zoom).abs() > 1e-3 {
        ctx.set_zoom_factor(zoom);
    }
}

/// One solid primary action per task. Feedback on custom-painted primary
/// controls uses `on_accent` so focus doesn't disappear into the fill.
pub fn primary_button<'a>(label: &'a str, p: &Palette) -> egui::Button<'a> {
    egui::Button::new(egui::RichText::new(label).strong().color(p.on_accent)).fill(p.accent)
}

/// Keep small toolbar glyphs legible without making the glyph itself 48 pt.
pub fn icon_button(ui: &mut egui::Ui, button: egui::Button<'_>, name: &str) -> egui::Response {
    let button = if ui.ctx().screen_rect().width() < NARROW_WIDTH { button.min_size(Vec2::splat(TOUCH_TARGET)) } else { button };
    let response = ui.add(button);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), name));
    response.on_hover_text(name)
}

/// Custom-painted controls don't inherit egui's focus stroke. Keep focus
/// visually distinct from selection, even on an already selected item.
pub fn focus_ring(ui: &egui::Ui, response: &egui::Response, color: Color32) {
    if response.has_focus() {
        ui.painter().rect_stroke(response.rect.shrink(1.0), 5.0, Stroke::new(2.0_f32, color), egui::StrokeKind::Inside);
    }
}

/// A rounded card frame, used for pedal cards and page sections.
pub fn card_frame(palette: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(palette.card)
        .stroke(Stroke::new(1.0_f32, palette.card_stroke))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::same(space::M as i8))
}

/// Lays `count` cells out in rows of fixed-width columns. egui can only
/// wrap widgets whose size it knows up front, so groups and frames need
/// this instead of `horizontal_wrapped`. `cell` gets the cell index and its
/// width.
pub fn grid_rows(ui: &mut egui::Ui, count: usize, min_cell_width: f32, mut cell: impl FnMut(&mut egui::Ui, usize, f32)) {
    let gap = space::S;
    let available = ui.available_width();
    let per_row = (((available + gap) / (min_cell_width + gap)).floor() as usize).max(1);
    let width = ((available + gap) / per_row as f32 - gap).max(min_cell_width.min(available));
    for row_start in (0..count).step_by(per_row) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for i in row_start..(row_start + per_row).min(count) {
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 0.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(width);
                        cell(ui, i, width);
                    },
                );
            }
        });
        ui.add_space(gap / 2.0);
    }
}

/// A section heading with the accent color.
pub fn section_title(ui: &mut egui::Ui, title: &str) {
    let palette = Palette::of(ui.ctx());
    ui.label(egui::RichText::new(title).size(text::HEADING).strong().color(palette.text));
}

/// A small outlined tag in `color` (e.g. "factory" next to a preset name).
pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    egui::Frame::new()
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.7)))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(4, 0))
        .show(ui, |ui| {
            ui.add(egui::Label::new(egui::RichText::new(text).size(text::SMALL).color(color)).selectable(false))
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_only_changes_the_context_when_prefs_change() {
        let ctx = egui::Context::default();
        let mut last = None;
        let mut prefs = UiPrefs { theme: ThemePref::Light, ..Default::default() };
        apply(&ctx, &prefs, false, &mut last);
        assert!(!ctx.style().visuals.dark_mode);
        let applied = last;
        apply(&ctx, &prefs, false, &mut last);
        assert_eq!(last, applied);
        prefs.theme = ThemePref::Dark;
        apply(&ctx, &prefs, true, &mut last);
        assert!(ctx.style().visuals.dark_mode);
        assert_eq!(ctx.style().spacing.interact_size.y, TOUCH_TARGET);
    }

    #[test]
    fn warning_and_error_text_meet_normal_text_contrast_in_both_themes() {
        // WCAG relative luminance of opaque sRGB text and its background.
        fn luminance(c: Color32) -> f64 {
            let linear = |byte: u8| {
                let v = f64::from(byte) / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
        }
        for palette in [Palette::dark(), Palette::light()] {
            let v = visuals(&palette);
            for fg in [v.warn_fg_color, v.error_fg_color] {
                for bg in [palette.card, palette.background, palette.panel] {
                    let (a, b) = (luminance(fg), luminance(bg));
                    assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5, "{fg:?} on {bg:?}");
                }
            }
        }
    }

    #[test]
    fn text_fields_stand_out_from_page_and_cards() {
        let gray = |c: Color32| (c.r() as i32 + c.g() as i32 + c.b() as i32) / 3;
        for palette in [Palette::dark(), Palette::light()] {
            let v = visuals(&palette);
            let fill = gray(v.text_edit_bg_color());
            assert!((fill - gray(palette.background)).abs() >= 10, "dark: {}", palette.dark);
            assert!((fill - gray(palette.card)).abs() >= 10, "dark: {}", palette.dark);
            assert_eq!(v.widgets.inactive.bg_stroke, Stroke::new(1.0_f32, palette.control_stroke));
        }
    }

    /// WCAG relative luminance of opaque sRGB inks, not an average of the channels.
    fn contrast(a: Color32, b: Color32) -> f64 {
        let luminance = |c: Color32| {
            assert_eq!(c.a(), 255, "composite translucent fills before measuring");
            let linear = |v: u8| {
                let s = f64::from(v) / 255.0;
                if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn readable_inks_and_control_boundaries_on_every_surface() {
        use strum::IntoEnumIterator;
        for p in [Palette::dark(), Palette::light()] {
            let v = visuals(&p);
            let surfaces = [p.background, p.panel, p.card, p.control, text_field_fill(&p), p.selected];
            let inks = [p.text, p.text_dim, p.accent, p.ok, p.warn, p.danger];
            for surface in surfaces {
                for ink in inks.into_iter().chain(PedalCategory::iter().map(|c| p.category(c))) {
                    let ratio = contrast(ink, surface);
                    assert!(ratio >= 4.5, "{ink:?} on {surface:?}: {ratio:.2}:1");
                }
                assert!(contrast(v.widgets.inactive.bg_stroke.color, surface) >= 3.0);
                assert!(contrast(v.widgets.active.bg_stroke.color, surface) >= 3.0);
            }
            assert!(contrast(p.on_accent, p.accent) >= 4.5);
            assert_eq!(v.weak_text_color(), p.text_dim);
            assert_eq!(v.selection.bg_fill, p.selected);
            assert_eq!(v.selection.stroke.color, p.accent);
        }
    }

    /// The download page (`site/assets/css/site.css`) copies these colors,
    /// so the site and the app look the same; this keeps them in step.
    #[test]
    fn site_colors_match_the_palette() {
        let css = include_str!("../../../site/assets/css/site.css");
        let (dark, light) = css.split_once("@media (prefers-color-scheme: light)").expect("a light block in site.css");
        let hex = |c: Color32| format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b());
        let var = |block: &str, name: &str| -> String {
            let key = format!("--{name}: ");
            let start = block.find(&key).unwrap_or_else(|| panic!("--{name} missing in site.css")) + key.len();
            block[start..].split(';').next().unwrap_or_default().trim().to_lowercase()
        };
        for (block, p) in [(dark, Palette::dark()), (light, Palette::light())] {
            for (name, color) in [
                ("accent", p.accent),
                ("on-accent", p.on_accent),
                ("ok", p.ok),
                ("warn", p.warn),
                ("danger", p.danger),
                ("led-on", p.led_on),
                ("led-off", p.led_off),
                ("background", p.background),
                ("panel", p.panel),
                ("card", p.card),
                ("card-stroke", p.card_stroke),
                ("text", p.text),
                ("text-dim", p.text_dim),
                ("control", p.control),
                ("control-stroke", p.control_stroke),
                ("selected", p.selected),
                ("field", text_field_fill(&p)),
                ("dynamics", p.category(PedalCategory::Dynamics)),
                ("drive", p.category(PedalCategory::Drive)),
                ("amp", p.category(PedalCategory::Amp)),
                ("filter", p.category(PedalCategory::Filter)),
                ("modulation", p.category(PedalCategory::Modulation)),
                ("pitch", p.category(PedalCategory::Pitch)),
                ("time", p.category(PedalCategory::Time)),
                ("utility", p.category(PedalCategory::Utility)),
            ] {
                assert_eq!(var(block, name), hex(color), "--{name} (dark: {})", p.dark);
            }
        }
    }

    #[test]
    fn meter_colors_go_green_yellow_red() {
        let p = Palette::dark();
        assert_eq!(p.meter(0.1), p.ok);
        assert_eq!(p.meter(0.8), p.warn);
        assert_eq!(p.meter(1.0), p.danger);
    }
}
