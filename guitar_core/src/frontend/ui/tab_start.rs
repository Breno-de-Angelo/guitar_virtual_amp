//! What the Tabs page shows while no tab is open. The page puts a search
//! bar on top (`TranscribePanel::search_bar`): while typing, it filters the
//! user's own tabs ([`TabStartPage::matches_ui`]: recent, transcribed and
//! the library folder, by title, artist and file name), and "Search
//! YouTube" lists recordings to transcribe. With nothing typed, the page
//! shows the recently opened tabs, the tabs the app transcribed and the
//! user's tab folder ([`TabStartPage::lists_ui`]). Opening a file directly
//! is a small secondary action, and a drop zone appears only while a file
//! is dragged over the window.
//!
//! Listing reads folders and sidecars, so it runs on worker threads and the
//! results are cached; the cache refreshes when the page is opened again,
//! when the tab folder changes, or on ⟳.

use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText, Ui};

use crate::frontend::style::{self, Palette};
use crate::frontend::ui::tab_player::{poll, spawn, Pending};
use crate::frontend::ui::transcribe::repository_dir;
use crate::shared::i18n::tr;
use crate::shared::settings::{save_settings, AppSettings};
use crate::shared::tab::import::SUPPORTED_EXTENSIONS;
use crate::shared::tab::library::{scan_library, words};
use crate::shared::tab::repository::{self, TabMetadata};
use crate::trf;

/// Length of `AppSettings::recent_tabs`.
pub const MAX_RECENT: usize = 10;
/// Transcribed tabs shown before "Show all".
const TRANSCRIBED_SHOWN: usize = 8;
/// Library files listed while nothing is typed.
const LIBRARY_SHOWN: usize = 8;
/// Matches of a search shown.
const MATCHES_SHOWN: usize = 12;
/// Narrowest column of the lists; narrower windows stack them.
const COLUMN_WIDTH: f32 = 300.0;

/// Moves `path` to the front of the recent list (adding it if new) and
/// keeps at most [`MAX_RECENT`] entries.
pub fn push_recent(list: &mut Vec<PathBuf>, path: &Path) {
    list.retain(|p| p != path);
    list.insert(0, path.to_path_buf());
    list.truncate(MAX_RECENT);
}

/// A tab as listed on the page.
#[derive(Clone, Debug, PartialEq)]
struct TabEntry {
    path: PathBuf,
    title: String,
    artist: String,
    /// Made by the app's transcription.
    transcribed: bool,
    /// Folder under the library root, for library files.
    folder: String,
    /// Lowercase, accent-free words of the title, artist and file name.
    folded: String,
}

impl TabEntry {
    /// Title and artist from the sidecar when there is one, else guessed
    /// from an "Artist - Title" file name.
    fn new(path: PathBuf, meta: Option<&TabMetadata>, folder: String) -> Self {
        let (guessed_artist, guessed_title) = crate::transcribe::guess_artist_title(&path);
        let (title, artist) = match meta.filter(|m| !m.title.trim().is_empty()) {
            Some(m) => (m.title.trim().to_string(), m.artist.trim().to_string()),
            None => (guessed_title, guessed_artist),
        };
        let transcribed = meta.is_some_and(|m| m.origin == "transcription");
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let folded = words(&format!("{title} {artist} {file}")).join(" ");
        Self { path, title, artist, transcribed, folder, folded }
    }

    /// The dim line under the title: artist, where it came from.
    fn detail(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.artist.is_empty() {
            parts.push(self.artist.clone());
        }
        if self.transcribed {
            parts.push(tr("transcribed by the app", "transcrita pelo app").to_string());
        } else if !self.folder.is_empty() {
            parts.push(self.folder.clone());
        }
        parts.join(" · ")
    }
}

/// Indices of the names containing every word of `query` (case and accents
/// ignored), at most `max`, and how many matched in total.
fn filter_by_name(names: &[&str], query: &str, max: usize) -> (Vec<usize>, usize) {
    let wanted = words(query);
    let mut shown = Vec::new();
    let mut total = 0;
    for (i, name) in names.iter().enumerate() {
        if wanted.iter().all(|w| name.contains(w.as_str())) {
            total += 1;
            if shown.len() < max {
                shown.push(i);
            }
        }
    }
    (shown, total)
}

/// Recent tabs that still exist and the repository's tabs.
struct LocalListing {
    recent: Vec<TabEntry>,
    transcribed: Vec<TabEntry>,
}

fn list_local(recent: Vec<PathBuf>, repo: Option<PathBuf>) -> Result<LocalListing, String> {
    let recent = recent
        .into_iter()
        .filter(|p| p.is_file())
        .map(|p| {
            let meta = repository::load_metadata(&p);
            TabEntry::new(p, meta.as_ref(), String::new())
        })
        .collect();
    let transcribed = repo
        .map(|dir| repository::list_tabs(&dir))
        .unwrap_or_default()
        .into_iter()
        .map(|(path, meta)| {
            let mut entry = TabEntry::new(path, Some(&meta), String::new());
            // Everything in the repository was made by the app.
            entry.transcribed = true;
            entry
        })
        .collect();
    Ok(LocalListing { recent, transcribed })
}

fn list_library(dir: PathBuf) -> Result<(PathBuf, Vec<TabEntry>), String> {
    let entries = scan_library(&dir)
        .into_iter()
        .map(|path| {
            let folder = path
                .parent()
                .and_then(|p| p.strip_prefix(&dir).ok())
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            TabEntry::new(path, None, folder)
        })
        .collect();
    Ok((dir, entries))
}

/// Every entry once (by path), recent first, then transcribed, then library.
fn merge_entries(lists: [&[TabEntry]; 3]) -> Vec<TabEntry> {
    let mut all: Vec<TabEntry> = Vec::new();
    for entry in lists.into_iter().flatten() {
        if !all.iter().any(|e| e.path == entry.path) {
            all.push(entry.clone());
        }
    }
    all
}

/// A clickable two-line row: `title`, and `detail` dimmed under it.
fn tab_link(ui: &mut Ui, title: &str, detail: &str, hover: &Path) -> bool {
    let palette = Palette::of(ui.ctx());
    let background = ui.painter().add(egui::Shape::Noop);
    let narrow = ui.ctx().screen_rect().width() < style::NARROW_WIDTH;
    let response = ui
        .scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
            ui.set_width(ui.available_width());
            if narrow {
                ui.set_min_height(style::TOUCH_TARGET);
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add(egui::Label::new(RichText::new(title).color(palette.text)).truncate().selectable(false));
            if !detail.is_empty() {
                ui.add(egui::Label::new(RichText::new(detail).small().color(palette.text_dim)).truncate().selectable(false));
            }
        })
        .response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(hover.display().to_string());
    response.widget_info(|| {
        let name = if detail.is_empty() { title.to_owned() } else { format!("{title} · {detail}") };
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), name)
    });
    let rect = response.rect.expand2(egui::vec2(style::space::XS, 2.0));
    if response.hovered() {
        ui.painter().set(background, egui::Shape::rect_filled(rect, 4.0, palette.accent.gamma_multiply(0.15)));
    }
    if response.has_focus() {
        ui.painter().rect_stroke(rect, 4.0, (2.0, palette.accent), egui::StrokeKind::Inside);
    }
    response.clicked()
}

fn entry_link(ui: &mut Ui, entry: &TabEntry) -> bool {
    tab_link(ui, &entry.title, &entry.detail(), &entry.path)
}

fn empty_note(ui: &mut Ui, text: &str) {
    let palette = Palette::of(ui.ctx());
    ui.label(RichText::new(text).color(palette.text_dim));
}

/// The no-tab-open lists under the page's search bar.
#[derive(Default)]
pub struct TabStartPage {
    recent: Vec<TabEntry>,
    transcribed: Vec<TabEntry>,
    loading_local: Pending<LocalListing>,
    /// Folder the cached library listing is for.
    library_dir: Option<PathBuf>,
    library: Vec<TabEntry>,
    loading_library: Pending<(PathBuf, Vec<TabEntry>)>,
    /// `recent`, `transcribed` and `library` merged, for searching.
    all: Vec<TabEntry>,
    show_all_transcribed: bool,
    /// `(query, shown indices into all, total matches)`.
    filtered: Option<(String, Vec<usize>, usize)>,
    /// Frame this page was last drawn in, to notice it being opened again.
    last_frame: Option<u64>,
}

impl TabStartPage {
    fn refresh(&mut self, settings: &AppSettings) {
        let (recent, repo) = (settings.recent_tabs.clone(), repository_dir(settings));
        self.loading_local = Some(spawn(move || list_local(recent, repo)));
        self.refresh_library(settings);
    }

    fn refresh_library(&mut self, settings: &AppSettings) {
        self.library_dir = settings.tab_library_dir.clone();
        match self.library_dir.clone() {
            Some(dir) => self.loading_library = Some(spawn(move || list_library(dir))),
            None => {
                self.library.clear();
                self.loading_library = None;
                self.merge();
            }
        }
    }

    fn merge(&mut self) {
        self.all = merge_entries([&self.recent, &self.transcribed, &self.library]);
        self.filtered = None;
    }

    /// Picks up finished listings; call once per frame before drawing.
    pub fn poll(&mut self, ctx: &egui::Context, settings: &AppSettings) {
        let frame = ctx.cumulative_frame_nr();
        let reopened = self.last_frame.is_none_or(|last| frame > last + 1);
        self.last_frame = Some(frame);
        if reopened {
            self.refresh(settings);
        } else if settings.tab_library_dir != self.library_dir {
            self.refresh_library(settings);
        }
        if let Some(Ok(listing)) = poll(&mut self.loading_local) {
            self.recent = listing.recent;
            self.transcribed = listing.transcribed;
            self.merge();
        }
        if let Some(Ok((dir, entries))) = poll(&mut self.loading_library)
            && Some(&dir) == self.library_dir.as_ref()
        {
            self.library = entries;
            self.merge();
        }
        if self.loading_local.is_some() || self.loading_library.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn loading(&self) -> bool {
        self.loading_local.is_some() || self.loading_library.is_some()
    }

    /// The user's tabs matching `query` (nothing when it's empty). Returns
    /// a tab to open.
    pub fn matches_ui(&mut self, ui: &mut Ui, query: &str, can_search_youtube: bool) -> Option<PathBuf> {
        if query.trim().is_empty() {
            return None;
        }
        if self.filtered.as_ref().is_none_or(|(q, _, _)| q != query) {
            let names: Vec<&str> = self.all.iter().map(|e| e.folded.as_str()).collect();
            let (shown, total) = filter_by_name(&names, query, MATCHES_SHOWN);
            self.filtered = Some((query.to_string(), shown, total));
        }
        let (shown, total) = self.filtered.as_ref().map(|(_, s, t)| (s.clone(), *t)).unwrap_or_default();
        let palette = Palette::of(ui.ctx());
        let mut open = None;
        ui.add_space(style::space::S);
        style::card_frame(&palette).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                style::section_title(ui, tr("In your tabs", "Nas suas tabs"));
                if self.loading() {
                    ui.spinner();
                } else if total > 0 {
                    ui.label(RichText::new(total.to_string()).color(palette.text_dim));
                }
            });
            if total == 0 && !self.loading() {
                empty_note(
                    ui,
                    if can_search_youtube {
                        tr(
                            "No tab of yours matches. Search YouTube to make one from the recording.",
                            "Nenhuma tab sua corresponde. Busque no YouTube para gerar uma a partir da gravação.",
                        )
                    } else {
                        tr("No tab of yours matches.", "Nenhuma tab sua corresponde.")
                    },
                );
            }
            for i in shown.iter().copied() {
                if let Some(entry) = self.all.get(i)
                    && entry_link(ui, entry)
                {
                    open = Some(entry.path.clone());
                }
            }
            if total > shown.len() {
                ui.label(
                    RichText::new(trf!("{} more: type more to narrow the list", "mais {}: digite mais para filtrar", total - shown.len()))
                        .small()
                        .color(palette.text_dim),
                );
            }
        });
        open
    }

    /// Recent, transcribed and library cards. Returns a tab to open.
    pub fn lists_ui(&mut self, ui: &mut Ui, settings: &mut AppSettings) -> Option<PathBuf> {
        let palette = Palette::of(ui.ctx());
        let mut open = None;
        style::grid_rows(ui, 3, COLUMN_WIDTH, |ui, i, _| {
            ui.vertical(|ui| {
                style::card_frame(&palette).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let picked = match i {
                        0 => self.recent_card(ui),
                        1 => self.transcribed_card(ui),
                        _ => self.library_card(ui, settings),
                    };
                    open = open.take().or(picked);
                });
            });
        });
        open
    }

    fn recent_card(&mut self, ui: &mut Ui) -> Option<PathBuf> {
        style::section_title(ui, tr("Recent", "Recentes"));
        if self.recent.is_empty() && self.loading_local.is_none() {
            empty_note(
                ui,
                tr(
                    "Tabs you open show up here. Find a song in the search above.",
                    "As tabs que você abrir aparecem aqui. Busque uma música acima.",
                ),
            );
        }
        let mut open = None;
        for entry in &self.recent {
            if entry_link(ui, entry) {
                open = Some(entry.path.clone());
            }
        }
        open
    }

    fn transcribed_card(&mut self, ui: &mut Ui) -> Option<PathBuf> {
        ui.horizontal(|ui| {
            style::section_title(ui, tr("Transcribed by the app", "Transcritas pelo app"));
            if self.loading_local.is_some() {
                ui.spinner();
            }
        });
        if self.transcribed.is_empty() && self.loading_local.is_none() {
            empty_note(
                ui,
                tr(
                    "Search a song above and pick a recording: the app makes the tab and keeps it here.",
                    "Busque uma música acima e escolha uma gravação: o app gera a tab e a guarda aqui.",
                ),
            );
        }
        let shown = if self.show_all_transcribed { self.transcribed.len() } else { TRANSCRIBED_SHOWN };
        let mut open = None;
        for entry in self.transcribed.iter().take(shown) {
            // Every one is transcribed: the artist is enough.
            if tab_link(ui, &entry.title, &entry.artist, &entry.path) {
                open = Some(entry.path.clone());
            }
        }
        if self.transcribed.len() > TRANSCRIBED_SHOWN {
            let label = if self.show_all_transcribed {
                tr("Show fewer", "Mostrar menos").to_string()
            } else {
                trf!("Show all ({})", "Mostrar todas ({})", self.transcribed.len())
            };
            if ui.button(label).clicked() {
                self.show_all_transcribed = !self.show_all_transcribed;
            }
        }
        open
    }

    fn library_card(&mut self, ui: &mut Ui, settings: &mut AppSettings) -> Option<PathBuf> {
        let palette = Palette::of(ui.ctx());
        let mut choose = false;
        let mut rescan = false;
        ui.horizontal_wrapped(|ui| {
            style::section_title(ui, tr("Library folder", "Pasta de tabs"));
            if self.loading_library.is_some() {
                ui.spinner();
            } else if self.library_dir.is_some() {
                ui.label(RichText::new(trf!("{} tabs", "{} tabs", self.library.len())).color(palette.text_dim));
                rescan = ui.small_button("⟳").on_hover_text(tr("Scan the folder again", "Ler a pasta de novo")).clicked();
            }
        });
        let Some(dir) = self.library_dir.clone() else {
            empty_note(
                ui,
                tr(
                    "Choose the folder where you keep your Guitar Pro files: the search above looks there too (and so does the Spotify page).",
                    "Escolha a pasta onde você guarda seus arquivos Guitar Pro: a busca acima procura nela também (e a página do Spotify também).",
                ),
            );
            #[cfg(not(target_os = "android"))]
            {
                choose = ui.button(tr("📂 Choose folder...", "📂 Escolher pasta...")).clicked();
            }
            self.choose_folder(choose, settings);
            return None;
        };
        ui.horizontal(|ui| {
            #[cfg(not(target_os = "android"))]
            {
                choose = ui.small_button("📂").on_hover_text(tr("Choose another folder", "Escolher outra pasta")).clicked();
            }
            ui.add(egui::Label::new(RichText::new(dir.display().to_string()).small().color(palette.text_dim)).truncate());
        });
        if rescan {
            self.refresh_library(settings);
        }
        self.choose_folder(choose, settings);
        if self.library.is_empty() {
            if self.loading_library.is_none() {
                empty_note(ui, tr("No Guitar Pro files in this folder.", "Nenhum arquivo Guitar Pro nesta pasta."));
            }
            return None;
        }
        let mut open = None;
        for entry in self.library.iter().take(LIBRARY_SHOWN) {
            if entry_link(ui, entry) {
                open = Some(entry.path.clone());
            }
        }
        if self.library.len() > LIBRARY_SHOWN {
            ui.label(
                RichText::new(trf!(
                    "{} more: use the search above",
                    "mais {}: use a busca acima",
                    self.library.len() - LIBRARY_SHOWN
                ))
                .small()
                .color(palette.text_dim),
            );
        }
        open
    }

    /// Opens the folder dialog when `choose` and saves the pick.
    fn choose_folder(&mut self, choose: bool, settings: &mut AppSettings) {
        #[cfg(not(target_os = "android"))]
        if choose && let Some(dir) = rfd::FileDialog::new().pick_folder() {
            settings.tab_library_dir = Some(dir);
            save_settings(settings);
            self.refresh_library(settings);
        }
        #[cfg(target_os = "android")]
        let _ = (choose, settings);
    }
}

/// While a file is dragged over the window: a framed area saying what can
/// be dropped. Nothing otherwise.
pub fn drop_zone(ui: &mut Ui) {
    let hovering = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
    if !hovering {
        return;
    }
    let palette = Palette::of(ui.ctx());
    ui.add_space(style::space::S);
    egui::Frame::new()
        .stroke(egui::Stroke::new(2.0_f32, palette.accent))
        .fill(palette.accent.gamma_multiply(0.08))
        .corner_radius(egui::CornerRadius::same(style::CARD_RADIUS))
        .inner_margin(egui::Margin::same(style::space::XL as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(tr("⬇ Drop the Guitar Pro file", "⬇ Solte o arquivo Guitar Pro"))
                        .size(style::text::HEADING)
                        .color(palette.accent),
                );
                let extensions: Vec<String> = SUPPORTED_EXTENSIONS.iter().map(|e| format!(".{e}")).collect();
                ui.label(
                    RichText::new(trf!(
                        "{} · or a .sf2 SoundFont for the synth",
                        "{} · ou um SoundFont .sf2 para o sintetizador",
                        extensions.join(", ")
                    ))
                    .color(palette.text_dim),
                );
            });
        });
}

/// Headless input and bounds checks shared by the Tabs and Presets row tests.
#[cfg(test)]
pub(super) mod row_test {
    use super::*;

    pub fn frame(ctx: &egui::Context, width: f32, events: Vec<egui::Event>, mut draw: impl FnMut(&mut Ui)) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 500.0))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if width < style::NARROW_WIDTH {
                    ui.spacing_mut().interact_size.y = style::TOUCH_TARGET;
                }
                let right = ui.max_rect().right();
                draw(ui);
                assert!(ui.min_rect().right() <= right + 0.5, "row exceeds {right}: {:?}", ui.min_rect());
            });
        })
    }

    pub fn text_rect(output: &egui::FullOutput, label: &str) -> egui::Rect {
        output.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some(t.visual_bounding_rect()),
            _ => None,
        }).unwrap_or_else(|| panic!("no visible label {label:?}"))
    }

    pub fn click(pos: egui::Pos2) -> Vec<egui::Event> {
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    }

    pub fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }
    }

    pub fn assert_focused_button(ctx: &egui::Context, output: &egui::FullOutput, name: &str) {
        assert!(output.platform_output.events.iter().any(|e| {
            let info = e.widget_info();
            info.typ == egui::WidgetType::Button && info.label.as_deref() == Some(name)
        }), "missing button name {name:?}");
        let id = ctx.memory(|m| m.focused()).expect("keyboard focus");
        let rect = ctx.read_response(id).unwrap().rect;
        let accent = Palette::of(ctx).accent;
        assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r)
            if r.stroke.color == accent && r.stroke.width >= 2.0 && r.rect.contains_rect(rect))), "no focus ring");
    }

    #[test]
    fn tab_row_announces_title_and_detail_and_opens_from_the_keyboard() {
        let ctx = egui::Context::default();
        let row = |ui: &mut Ui| tab_link(ui, "Song", "Artist", Path::new("song.gp5"));
        let focused = frame(&ctx, 320.0, vec![key(egui::Key::Tab)], |ui| assert!(!row(ui)));
        assert_focused_button(&ctx, &focused, "Song · Artist");
        frame(&ctx, 320.0, vec![key(egui::Key::Enter)], |ui| assert!(row(ui)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_list_dedups_orders_and_caps() {
        let mut list = Vec::new();
        for i in 0..12 {
            push_recent(&mut list, Path::new(&format!("/t/{i}.gp")));
        }
        assert_eq!(list.len(), MAX_RECENT);
        assert_eq!(list[0], PathBuf::from("/t/11.gp"), "most recent first");
        assert_eq!(list[MAX_RECENT - 1], PathBuf::from("/t/2.gp"), "oldest dropped");
        // Reopening moves it to the front without a duplicate.
        push_recent(&mut list, Path::new("/t/5.gp"));
        assert_eq!(list.len(), MAX_RECENT);
        assert_eq!(list[0], PathBuf::from("/t/5.gp"));
        assert_eq!(list.iter().filter(|p| p.as_path() == Path::new("/t/5.gp")).count(), 1);
        assert_eq!(list[1], PathBuf::from("/t/11.gp"));
    }

    #[test]
    fn search_matches_title_artist_and_file_name_ignoring_case_and_accents() {
        let entries: Vec<TabEntry> = ["AC_DC - Back in Black.gp5", "Legião Urbana - Tempo Perdido.gp", "Black Sabbath - Paranoid.gp3"]
            .iter()
            .map(|n| TabEntry::new(PathBuf::from(n), None, String::new()))
            .collect();
        assert_eq!(entries[1].title, "Tempo Perdido");
        assert_eq!(entries[1].artist, "Legião Urbana");
        let names: Vec<&str> = entries.iter().map(|e| e.folded.as_str()).collect();
        assert_eq!(filter_by_name(&names, "", 10), (vec![0, 1, 2], 3));
        assert_eq!(filter_by_name(&names, "BLACK", 10), (vec![0, 2], 2));
        assert_eq!(filter_by_name(&names, "legiao perd", 10), (vec![1], 1));
        assert_eq!(filter_by_name(&names, "black", 1), (vec![0], 2), "capped, total still counted");
        assert_eq!(filter_by_name(&names, "metallica", 10), (vec![], 0));
    }

    #[test]
    fn sidecar_names_win_and_transcriptions_are_marked() {
        let meta = TabMetadata {
            title: "One".into(),
            artist: "Metallica".into(),
            origin: "transcription".into(),
            ..Default::default()
        };
        let entry = TabEntry::new(PathBuf::from("/repo/metallica_one_ab12.gp5"), Some(&meta), String::new());
        assert_eq!((entry.title.as_str(), entry.artist.as_str()), ("One", "Metallica"));
        assert!(entry.transcribed);
        assert_eq!(entry.detail(), "Metallica · transcribed by the app");
        let plain = TabEntry::new(PathBuf::from("/lib/rock/Song.gp"), None, "rock".into());
        assert_eq!(plain.detail(), "rock");
    }

    #[test]
    fn merged_entries_keep_the_first_of_each_path() {
        let e = |p: &str, folder: &str| TabEntry::new(PathBuf::from(p), None, folder.into());
        let recent = [e("/a.gp", "")];
        let transcribed = [e("/b.gp", "")];
        let library = [e("/a.gp", "lib"), e("/c.gp", "lib")];
        let all = merge_entries([&recent, &transcribed, &library]);
        let paths: Vec<&Path> = all.iter().map(|e| e.path.as_path()).collect();
        assert_eq!(paths, [Path::new("/a.gp"), Path::new("/b.gp"), Path::new("/c.gp")]);
        assert_eq!(all[0].folder, "", "the recent entry wins");
    }

    #[test]
    fn local_listing_skips_missing_recent_files() {
        let dir = std::env::temp_dir().join(format!("gva_tab_start_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let there = dir.join("there.gp5");
        std::fs::write(&there, b"x").unwrap();
        let listing = list_local(vec![dir.join("gone.gp5"), there.clone()], Some(dir.join("repo"))).unwrap();
        assert_eq!(listing.recent.iter().map(|e| e.path.clone()).collect::<Vec<_>>(), vec![there]);
        assert!(listing.transcribed.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
