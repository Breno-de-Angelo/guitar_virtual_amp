//! "Presets" page: save the chain (with optional song/artist metadata for
//! the tab player's tone suggestions), load, rename, delete, import and
//! export presets, search them, and arrange a setlist for quick switching
//! (top-bar arrows, PageUp/PageDown, MIDI program changes).
//!
//! Presets come in three kinds ([`PresetKind`]), listed apart: the user's
//! own, the tones estimated from transcribed songs (grouped by song), and
//! the factory ones. Where kinds are mixed (setlist, top bar, Tabs page)
//! factory and estimated presets carry a badge ([`kind_badge`]).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use eframe::egui::{self, Color32, RichText, Ui};

use crate::frontend::style::{self, Palette};
use crate::shared::i18n::tr;
use crate::trf;
use crate::shared::tab::tone::ESTIMATED_TAG;
use crate::shared::{
    factory_presets::factory_presets,
    pedals::PedalInstance,
    preset::{self, Preset, PresetListing},
    settings::{PresetRef, UiPrefs},
};

/// Loads the preset a reference points to.
pub fn load_preset_ref(preset_ref: &PresetRef) -> Option<Preset> {
    match preset_ref {
        PresetRef::User(path) => preset::load_from_file(path).ok(),
        PresetRef::Factory(name) => factory_presets().into_iter().find(|p| &p.name == name),
    }
}

/// Display name of a reference without reading the file when possible.
pub fn preset_ref_name(preset_ref: &PresetRef) -> String {
    match preset_ref {
        PresetRef::Factory(name) => name.clone(),
        PresetRef::User(path) => load_preset_ref(preset_ref)
            .map(|p| p.name)
            .unwrap_or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()),
    }
}

/// The order next/previous preset walks: the setlist, or when it's empty,
/// the user's own presets then every factory preset. Estimated tones are
/// left out: they belong to one song and are offered on the Tabs page.
pub fn preset_order(prefs: &UiPrefs, user: &[PresetListing]) -> Vec<PresetRef> {
    if !prefs.setlist.is_empty() {
        return prefs.setlist.clone();
    }
    user.iter()
        .filter(|l| !l.estimated)
        .map(|l| PresetRef::User(l.path.clone()))
        .chain(factory_presets().into_iter().map(|p| PresetRef::Factory(p.name)))
        .collect()
}

/// The entry `step` places after `current` in `order`, wrapping around.
pub fn step_preset(order: &[PresetRef], current: Option<&PresetRef>, step: isize) -> Option<PresetRef> {
    if order.is_empty() {
        return None;
    }
    let len = order.len() as isize;
    let index = match current.and_then(|c| order.iter().position(|r| r == c)) {
        Some(i) => (i as isize + step).rem_euclid(len),
        None if step >= 0 => 0,
        None => len - 1,
    };
    order.get(index as usize).cloned()
}

/// A user preset file that was saved, renamed or deleted from the page.
#[derive(Clone, Debug, PartialEq)]
pub enum PresetFileEvent {
    /// The live chain was saved to this file under this name.
    Saved(PathBuf, String),
    Renamed { from: PathBuf, to: PathBuf, name: String },
    Deleted(PathBuf),
}

/// Where a preset comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetKind {
    /// Saved by the user.
    Own,
    /// Made by a transcription's tone estimate ([`Preset::is_estimated`]).
    Estimated,
    /// Built into the app (read-only).
    Factory,
}

impl PresetKind {
    pub fn of(preset_ref: &PresetRef, preset: &Preset) -> Self {
        match preset_ref {
            PresetRef::Factory(_) => PresetKind::Factory,
            PresetRef::User(_) if preset.is_estimated() => PresetKind::Estimated,
            PresetRef::User(_) => PresetKind::Own,
        }
    }

    /// The badge text, `None` for the user's own presets.
    pub fn badge_text(self) -> Option<&'static str> {
        match self {
            PresetKind::Own => None,
            PresetKind::Estimated => Some(tr("estimated", "estimado")),
            PresetKind::Factory => Some(tr("factory", "fábrica")),
        }
    }

    fn badge_hover(self) -> &'static str {
        match self {
            PresetKind::Own => "",
            PresetKind::Estimated => tr(
                "Tone estimated from a song's recording when it was transcribed. Transcribing the song again replaces it: save a copy as yours to keep your edits.",
                "Timbre estimado da gravação de uma música ao transcrevê-la. Transcrever a música de novo o substitui: salve uma cópia como sua para guardar suas mudanças.",
            ),
            PresetKind::Factory => tr(
                "Comes with the app and can't be changed: save your edits as a preset of your own.",
                "Vem com o app e não pode ser alterado: salve suas mudanças como um preset seu.",
            ),
        }
    }
}

/// Color of the estimated-tone badge (the ✨ of the Tabs page).
fn estimated_color(palette: &Palette) -> Color32 {
    if palette.dark { Color32::from_rgb(175, 150, 240) } else { Color32::from_rgb(115, 80, 200) }
}

/// The "factory"/"estimated" badge of a preset (nothing for the user's own).
pub fn kind_badge(ui: &mut Ui, kind: PresetKind) {
    let palette = Palette::of(ui.ctx());
    let color = match kind {
        PresetKind::Own => return,
        PresetKind::Estimated => estimated_color(&palette),
        PresetKind::Factory => palette.text_dim,
    };
    if let Some(text) = kind.badge_text() {
        style::badge(ui, text, color).on_hover_text(kind.badge_hover());
    }
}

/// The name an estimated preset gets when saved as the user's own: without
/// the "(timbre estimado)" label `crate::tone::save_presets` adds.
fn own_copy_name(name: &str) -> String {
    name.trim().trim_end_matches("(timbre estimado)").trim().to_string()
}

/// `preset`'s name without a leading "<song> - " (estimated presets are
/// listed under their song).
fn name_under_song(name: &str, song: Option<&str>) -> String {
    song.filter(|s| !s.trim().is_empty())
        .and_then(|s| name.strip_prefix(s.trim()))
        .and_then(|rest| rest.strip_prefix(" - "))
        .filter(|rest| !rest.trim().is_empty())
        .unwrap_or(name)
        .to_string()
}

/// "Artist — Song" heading of a group of estimated presets.
fn song_heading(song: Option<&str>, artist: Option<&str>) -> String {
    let clean = |s: Option<&str>| s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    match (clean(artist), clean(song)) {
        (Some(a), Some(s)) => format!("{a} — {s}"),
        (None, Some(s)) => s,
        (Some(a), None) => a,
        (None, None) => tr("Unknown song", "Música sem nome").to_string(),
    }
}

/// A preset the user picked this frame.
pub struct LoadedPreset {
    pub pedals: Vec<PedalInstance>,
    pub preset_ref: PresetRef,
    pub name: String,
    pub kind: PresetKind,
}

impl LoadedPreset {
    pub fn new(preset: Preset, preset_ref: PresetRef) -> Self {
        let kind = PresetKind::of(&preset_ref, &preset);
        Self { pedals: preset.pedals, preset_ref, name: preset.name, kind }
    }
}

/// What a click in a user preset row asked for.
#[derive(Default)]
struct RowOutcome {
    load: Option<LoadedPreset>,
    delete: Option<PathBuf>,
    rename: Option<(PathBuf, String)>,
    /// Load it and open the save form to keep it as the user's own.
    save_as_own: Option<LoadedPreset>,
    prefs_changed: bool,
}

/// A user preset file as last read from disk.
struct SavedCopy {
    path: PathBuf,
    modified: Option<SystemTime>,
    preset: Option<Preset>,
}

/// UI state for the preset page. Owns the cached listing of user presets
/// (re-read from disk on every mutation) plus transient text-entry state.
pub struct PresetPanel {
    user_presets: Vec<PresetListing>,
    save_name: String,
    save_song: String,
    save_artist: String,
    /// Tags the saved preset gets (the track tag of a preset it copies).
    save_tags: Vec<String>,
    search: String,
    status: Option<(String, bool)>,
    renaming: Option<(PathBuf, String)>,
    confirm_delete: Option<PathBuf>,
    /// Heading of the song whose estimated tones are about to be deleted.
    confirm_delete_song: Option<String>,
    /// Exact destination and contents the user is being asked to replace.
    confirm_overwrite: Option<(PathBuf, Preset)>,
    /// Whether the "Save current chain" form is shown.
    save_open: bool,
    /// Give the name field the keyboard focus on the next frame.
    focus_save_name: bool,
    /// The user preset file the chain was loaded from, as it is on disk, to
    /// tell whether the chain has unsaved edits. Re-read when the file's
    /// modification time changes.
    saved_copy: Option<SavedCopy>,
    /// File changes the app must reflect in its "current preset"
    /// (see [`PresetPanel::take_file_events`]).
    events: Vec<PresetFileEvent>,
    /// Frame the page was last drawn in: the listing is read again when the
    /// page is opened (a transcription may have saved estimated tones).
    last_frame: Option<u64>,
    /// Manual path entry, used in place of a native file dialog on platforms
    /// (Android) where `rfd` has no backend.
    #[cfg(target_os = "android")]
    manual_path: String,
}

impl Default for PresetPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl PresetPanel {
    pub fn new() -> Self {
        let mut panel = Self {
            user_presets: Vec::new(),
            save_name: String::new(),
            save_song: String::new(),
            save_artist: String::new(),
            save_tags: Vec::new(),
            search: String::new(),
            status: None,
            renaming: None,
            confirm_delete: None,
            confirm_delete_song: None,
            confirm_overwrite: None,
            save_open: false,
            focus_save_name: false,
            saved_copy: None,
            events: Vec::new(),
            last_frame: None,
            #[cfg(target_os = "android")]
            manual_path: String::new(),
        };
        panel.refresh();
        panel
    }

    /// Saves, renames and deletes since the last call.
    pub fn take_file_events(&mut self) -> Vec<PresetFileEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn refresh(&mut self) {
        self.saved_copy = None;
        self.user_presets = preset::user_preset_dir()
            .map(|dir| preset::list_presets(&dir))
            .unwrap_or_default();
    }

    pub fn user_presets(&self) -> &[PresetListing] {
        &self.user_presets
    }

    /// Prefills the save form from the loaded preset, so saving after an
    /// edit starts from its name, song and artist. An estimated tone is
    /// saved as the user's own (no estimated tag, its track tag kept); a
    /// factory preset only lends its name.
    pub fn prefill_from(&mut self, preset_ref: &PresetRef) {
        self.confirm_overwrite = None;
        let Some(preset) = load_preset_ref(preset_ref) else { return };
        let kind = PresetKind::of(preset_ref, &preset);
        self.prefill_save_form(&preset, kind);
    }

    /// A tone from a tab has song metadata but no preset file to overwrite.
    pub(crate) fn prefill_save_form(&mut self, preset: &Preset, kind: PresetKind) {
        self.confirm_overwrite = None;
        self.save_name = if kind == PresetKind::Estimated { own_copy_name(&preset.name) } else { preset.name.clone() };
        if kind == PresetKind::Factory {
            self.save_song.clear();
            self.save_artist.clear();
            self.save_tags.clear();
        } else {
            self.save_song = preset.song.clone().unwrap_or_default();
            self.save_artist = preset.artist.clone().unwrap_or_default();
            self.save_tags = preset.tags.iter().filter(|t| t.as_str() != ESTIMATED_TAG).cloned().collect();
        }
    }

    /// Kind of the user preset at `path` per the cached listing (own when
    /// it isn't listed, e.g. an imported file).
    pub fn kind_of(&self, preset_ref: &PresetRef) -> PresetKind {
        match preset_ref {
            PresetRef::Factory(_) => PresetKind::Factory,
            PresetRef::User(path) => {
                if self.user_presets.iter().any(|l| &l.path == path && l.estimated) {
                    PresetKind::Estimated
                } else {
                    PresetKind::Own
                }
            }
        }
    }

    /// Shows the "Save current chain" form with the name field focused (for
    /// Ctrl+S when the chain isn't a user preset yet).
    pub fn open_save_form(&mut self) {
        self.confirm_overwrite = None;
        self.save_open = true;
        self.status = None;
        self.focus_save_name = true;
    }

    /// The user preset at `path` as saved on disk, cached until the file
    /// changes.
    fn saved_copy(&mut self, path: &Path) -> Option<&Preset> {
        let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        let stale = self.saved_copy.as_ref().is_none_or(|c| c.path != path || c.modified != modified);
        if stale {
            self.saved_copy =
                Some(SavedCopy { path: path.to_path_buf(), modified, preset: preset::load_from_file(path).ok() });
        }
        self.saved_copy.as_ref().and_then(|c| c.preset.as_ref())
    }

    /// Overwrites the chain of the user preset at `path`, keeping its name,
    /// song and artist.
    fn save_changes(&mut self, path: &Path, pedals: &[PedalInstance]) {
        let result = preset::load_from_file(path).and_then(|mut existing| {
            existing.pedals = pedals.to_vec();
            preset::save_to_file(&existing, path).map(|()| existing.name)
        });
        match result {
            Ok(name) => {
                self.set_status(trf!("Saved \"{}\"", "\"{}\" salvo", name), false);
                self.events.push(PresetFileEvent::Saved(path.to_path_buf(), name));
                self.refresh();
            }
            Err(e) => self.set_status(trf!("Save failed: {e}", "Falha ao salvar: {e}"), true),
        }
    }

    fn set_status(&mut self, text: impl Into<String>, error: bool) {
        self.status = Some((text.into(), error));
    }

    fn current_preset(&self, pedals: &[PedalInstance]) -> Preset {
        let opt = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
        Preset {
            name: self.save_name.trim().to_string(),
            author: None,
            pedals: pedals.to_vec(),
            tags: self.save_tags.clone(),
            song: opt(&self.save_song),
            artist: opt(&self.save_artist),
        }
    }

    /// A new name never overwrites silently. Only a readable, non-estimated
    /// user preset can be offered for deliberate replacement.
    fn save_as(&mut self, pedals: &[PedalInstance], dir: Option<&Path>) -> bool {
        self.confirm_overwrite = None;
        if self.save_name.trim().is_empty() {
            self.set_status(tr("Enter a name before saving", "Digite um nome antes de salvar"), true);
            return false;
        }
        let Some(dir) = dir else {
            self.set_status(tr("No writable preset directory on this platform", "Sem pasta gravável para presets nesta plataforma"), true);
            return false;
        };
        let preset = self.current_preset(pedals);
        match preset::create_named(&preset, dir) {
            Ok(path) => {
                self.set_status(trf!("Saved \"{}\"", "\"{}\" salvo", preset.name), false);
                self.events.push(PresetFileEvent::Saved(path, preset.name));
                self.refresh();
                true
            }
            Err(e) => {
                let path = dir.join(format!("{}.json", preset::sanitize_file_stem(&preset.name)));
                if matches!(&e, preset::PresetError::Io(e) if e.kind() == std::io::ErrorKind::AlreadyExists)
                    && path.symlink_metadata().is_ok_and(|m| m.is_file())
                    && let Ok(previous) = preset::load_from_file(&path)
                    && !previous.is_estimated()
                {
                    self.confirm_overwrite = Some((path, previous));
                    self.status = None;
                } else {
                    self.set_status(trf!("Save failed: {e}", "Falha ao salvar: {e}"), true);
                }
                false
            }
        }
    }

    fn replace_confirmed(&mut self, pedals: &[PedalInstance]) -> bool {
        let Some((path, previous)) = self.confirm_overwrite.take() else { return false };
        let preset = self.current_preset(pedals);
        let filename = format!("{}.json", preset::sanitize_file_stem(&preset.name));
        if path.file_name() != Some(filename.as_ref()) || !path.symlink_metadata().is_ok_and(|m| m.is_file())
            || preset::load_from_file(&path).ok().as_ref() != Some(&previous)
        {
            self.set_status(tr("The name or file changed. Press Save again.", "O nome ou arquivo mudou. Clique em Salvar de novo."), true);
            return false;
        }
        match preset::save_to_file(&preset, &path) {
            Ok(()) => {
                self.set_status(trf!("Saved \"{}\"", "\"{}\" salvo", preset.name), false);
                self.events.push(PresetFileEvent::Saved(path, preset.name));
                self.refresh();
                true
            }
            Err(e) => {
                self.set_status(trf!("Save failed: {e}", "Falha ao salvar: {e}"), true);
                false
            }
        }
    }

    /// Returns whether the setlist changed. Even an in-place rename sends
    /// an event so the live chain shows the new display name.
    fn rename_preset(&mut self, from: &Path, name: &str, prefs: &mut UiPrefs) -> bool {
        let name = name.trim();
        if name.is_empty() {
            self.set_status(tr("Enter a name before renaming", "Digite um nome antes de renomear"), true);
            return false;
        }
        match preset::rename_file(from, name) {
            Ok(to) => {
                let mut changed = false;
                for entry in &mut prefs.setlist {
                    if let PresetRef::User(path) = entry && path.as_path() == from && to != from {
                        *path = to.clone();
                        changed = true;
                    }
                }
                self.events.push(PresetFileEvent::Renamed { from: from.to_owned(), to, name: name.to_string() });
                self.set_status(trf!("Renamed to \"{name}\"", "Renomeado para \"{name}\""), false);
                changed
            }
            Err(e) => {
                self.set_status(trf!("Rename failed: {e}", "Falha ao renomear: {e}"), true);
                false
            }
        }
    }

    fn delete_preset(&mut self, path: &Path, prefs: &mut UiPrefs) -> bool {
        if let Err(e) = preset::delete_file(path) {
            self.set_status(trf!("Could not delete {}: {e}", "Não foi possível excluir {}: {e}", path.display()), true);
            return false;
        }
        let before = prefs.setlist.len();
        prefs.setlist.retain(|r| !matches!(r, PresetRef::User(p) if p == path));
        self.events.push(PresetFileEvent::Deleted(path.to_owned()));
        prefs.setlist.len() != before
    }

    /// Renders the page. Returns the preset the user loaded this frame, and
    /// whether `prefs` (the setlist) changed.
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        current_pedals: &[PedalInstance],
        current: Option<&PresetRef>,
        prefs: &mut UiPrefs,
    ) -> (Option<LoadedPreset>, bool) {
        let palette = Palette::of(ui.ctx());
        let mut loaded = None;
        let mut prefs_changed = false;
        let frame = ui.ctx().cumulative_frame_nr();
        if self.last_frame.is_some_and(|last| frame > last + 1) {
            self.refresh();
        }
        self.last_frame = Some(frame);

        // "Save changes to <name>" when the chain came from one of the
        // user's presets and was edited since; an edited estimated tone is
        // saved as a new preset instead (a new transcription replaces it).
        let edited_user_preset = match current {
            Some(PresetRef::User(path)) => self
                .saved_copy(path)
                .filter(|saved| saved.pedals.as_slice() != current_pedals)
                .map(|saved| (path.clone(), saved.name.clone(), saved.is_estimated())),
            _ => None,
        };

        egui::ScrollArea::vertical().id_salt("presets_scroll").auto_shrink([false, false]).show(ui, |ui| {
            // Page actions and search.
            ui.horizontal_wrapped(|ui| {
                let save_button = egui::Button::new(tr("💾 Save current chain...", "💾 Salvar cadeia atual..."))
                    .selected(self.save_open);
                if ui.add(save_button).on_hover_text(tr("Save the chain as a new preset", "Salva a cadeia como um novo preset")).clicked() {
                    if self.save_open {
                        self.close_save_form();
                    } else {
                        self.open_save_form();
                    }
                }
                match &edited_user_preset {
                    Some((path, name, false)) => {
                        let label = trf!("💾 Save changes to {}", "💾 Salvar alterações em {}", ellipsize(name, 28));
                        if ui.button(label).on_hover_text(tr("Overwrite this preset with the current chain (Ctrl+S)", "Substitui este preset pela cadeia atual (Ctrl+S)")).clicked() {
                            self.save_changes(&path.clone(), current_pedals);
                        }
                    }
                    Some((_, _, true))
                        if !self.save_open
                            && ui
                                .button(tr("💾 Save as my preset...", "💾 Salvar como meu preset..."))
                                .on_hover_text(PresetKind::Estimated.badge_hover())
                                .clicked() =>
                    {
                        self.open_save_form();
                    }
                    _ => {}
                }
                self.export_button(ui, current_pedals);
                if let Some(found) = self.import_button(ui) {
                    loaded = Some(found);
                }
                ui.add_space(style::space::M);
                ui.add(text_field(ui, &mut self.search, tr("🔍 Search name, song or artist", "🔍 Buscar nome, música ou artista"), 240.0));
                if !self.search.is_empty() && ui.small_button("✖").on_hover_text(tr("Clear the search", "Limpar a busca")).clicked() {
                    self.search.clear();
                }
            });
            if self.save_open {
                self.save_form(ui, &palette, current_pedals);
            }
            if let Some((status, error)) = &self.status {
                ui.colored_label(if *error { palette.danger } else { palette.text_dim }, status);
            }
            let query = self.search.trim().to_lowercase();
            let searching = !query.is_empty();
            let matches = |texts: &[Option<&str>]| {
                !searching || texts.iter().flatten().any(|t| t.to_lowercase().contains(&query))
            };
            ui.add_space(style::space::M);

            // Setlist.
            if !prefs.setlist.is_empty() {
                style::section_title(ui, "Setlist");
                ui.label(RichText::new(setlist_hint()).small().color(palette.text_dim));
                let mut action: Option<(usize, isize)> = None;
                for (i, entry) in prefs.setlist.iter().enumerate() {
                    ui.horizontal_wrapped(|ui| {
                        // Keep the index and badge with the name; the controls can wrap below.
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("{:>2}.", i + 1)).monospace().color(palette.text_dim));
                            kind_badge(ui, self.kind_of(entry));
                            let name = preset_ref_name(entry);
                            let is_current = current == Some(entry);
                            let text = if is_current { RichText::new(&name).strong().color(palette.accent) } else { RichText::new(&name) };
                            if ui.add(egui::Button::selectable(is_current, text).truncate())
                                .on_hover_text(trf!("Load {}", "Carregar {}", name)).clicked()
                                && let Some(p) = load_preset_ref(entry)
                            {
                                loaded = Some(LoadedPreset::new(p, entry.clone()));
                            }
                        });
                        if row_button(ui, "⬆", tr("Move up in the setlist", "Subir na setlist")).clicked() {
                            action = Some((i, -1));
                        }
                        if row_button(ui, "⬇", tr("Move down in the setlist", "Descer na setlist")).clicked() {
                            action = Some((i, 1));
                        }
                        if row_button(ui, "✖", tr("Remove from the setlist", "Remover da setlist")).clicked() {
                            action = Some((i, 0));
                        }
                    });
                }
                if let Some((i, dir)) = action {
                    if dir == 0 {
                        prefs.setlist.remove(i);
                    } else {
                        let j = (i as isize + dir).clamp(0, prefs.setlist.len() as isize - 1) as usize;
                        prefs.setlist.swap(i, j);
                    }
                    prefs_changed = true;
                }
                ui.add_space(style::space::M);
            }

            let mut outcome = RowOutcome::default();
            let (own, estimated): (Vec<PresetListing>, Vec<PresetListing>) =
                self.user_presets.iter().cloned().partition(|l| !l.estimated);

            // The user's own presets.
            style::section_title(ui, tr("Your presets", "Seus presets"));
            if own.is_empty() {
                ui.label(RichText::new(tr(
                    "None saved yet. Build a chain and press 💾 Save current chain above.",
                    "Nenhum salvo ainda. Monte uma cadeia e clique em 💾 Salvar cadeia atual, acima.",
                )).color(palette.text_dim));
            }
            let mut own_shown = 0;
            for listing in &own {
                if !matches(&[Some(&listing.name), listing.song.as_deref(), listing.artist.as_deref()]) {
                    continue;
                }
                own_shown += 1;
                let name = listing.name.clone();
                self.user_row(ui, listing, &name, current, prefs, &mut outcome);
            }
            if searching && !own.is_empty() && own_shown == 0 {
                ui.label(RichText::new(tr("None of yours matches the search.", "Nenhum seu corresponde à busca.")).color(palette.text_dim));
            }

            // Tones estimated from transcribed songs, by song.
            if !estimated.is_empty() {
                ui.add_space(style::space::M);
                self.estimated_section(ui, &estimated, current, prefs, searching, &matches, &mut outcome);
            }
            prefs_changed |= outcome.prefs_changed;
            if let Some(found) = outcome.load {
                loaded = Some(found);
            }
            if let Some(found) = outcome.save_as_own {
                loaded = Some(found);
                self.open_save_form();
            }

            if let Some(path) = outcome.delete {
                prefs_changed |= self.delete_preset(&path, prefs);
                self.confirm_delete = None;
                self.refresh();
            }

            if let Some((old_path, new_name)) = outcome.rename {
                prefs_changed |= self.rename_preset(&old_path, &new_name, prefs);
                self.refresh();
            }

            ui.add_space(style::space::M);
            ui.horizontal(|ui| {
                style::section_title(ui, tr("Factory presets", "Presets de fábrica"));
                kind_badge(ui, PresetKind::Factory);
            });
            ui.label(
                RichText::new(tr(
                    "They come with the app and stay as they are: after editing one, save it as yours.",
                    "Vêm com o app e não mudam: depois de editar um, salve como seu.",
                ))
                .small()
                .color(palette.text_dim),
            );
            if prefs.setlist.is_empty() {
                ui.label(RichText::new(setlist_hint()).small().color(palette.text_dim));
            }
            let groups = group_factory_presets(factory_presets().into_iter().filter(|p| matches(&[Some(&p.name)])).collect());
            if groups.is_empty() {
                ui.label(RichText::new(tr("No factory preset matches the search.", "Nenhum preset de fábrica corresponde à busca.")).color(palette.text_dim));
            }
            for (group, presets) in &groups {
                ui.add_space(style::space::XS);
                ui.label(RichText::new(group.title()).strong().color(palette.text_dim));
                style::grid_rows(ui, presets.len(), 220.0, |ui, i, width| {
                    let preset = &presets[i];
                    let preset_ref = PresetRef::Factory(preset.name.clone());
                    let is_current = current == Some(&preset_ref);
                    let (clicked, star_changed) = factory_tile(ui, &palette, prefs, preset, &preset_ref, is_current, width);
                    prefs_changed |= star_changed;
                    if clicked {
                        loaded = Some(LoadedPreset::new(preset.clone(), preset_ref));
                    }
                });
            }
        });

        (loaded, prefs_changed)
    }

    /// One row of a user preset (own or estimated): setlist star, name to
    /// load it, and on the right rename/delete (own) or "save as mine" and
    /// delete (estimated), with inline rename and delete confirmation.
    fn user_row(
        &mut self,
        ui: &mut Ui,
        listing: &PresetListing,
        shown_name: &str,
        current: Option<&PresetRef>,
        prefs: &mut UiPrefs,
        outcome: &mut RowOutcome,
    ) {
        let palette = Palette::of(ui.ctx());
        let preset_ref = PresetRef::User(listing.path.clone());
        ui.horizontal(|ui| {
            outcome.prefs_changed |= setlist_star(ui, prefs, &preset_ref);
            let is_renaming = self.renaming.as_ref().is_some_and(|(path, _)| path == &listing.path);
            if is_renaming {
                ui.horizontal_wrapped(|ui| {
                    let (_, new_name) = self.renaming.as_mut().expect("checked above");
                    ui.add(text_field(ui, new_name, "", ui.spacing().text_edit_width));
                    if row_button(ui, "✔", tr("Confirm rename", "Confirmar novo nome")).clicked() {
                        let new_name = self.renaming.take().expect("checked above").1;
                        outcome.rename = Some((listing.path.clone(), new_name));
                    }
                    if row_button(ui, "✖", tr("Cancel rename", "Cancelar renomeação")).clicked() {
                        self.renaming = None;
                    }
                });
            } else if self.confirm_delete.as_ref() == Some(&listing.path) {
                ui.horizontal_wrapped(|ui| {
                    let prompt = trf!("Delete \"{}\"?", "Excluir \"{}\"?", listing.name);
                    ui.add(egui::Label::new(RichText::new(prompt).color(palette.danger)).wrap());
                    if ui.available_width() < style::NARROW_WIDTH {
                        ui.end_row(); // Read the full name, then choose between two adjacent actions.
                    }
                    if ui.button(tr("Delete", "Excluir")).clicked() {
                        outcome.delete = Some(listing.path.clone());
                    }
                    if ui.button(tr("Cancel", "Cancelar")).clicked() {
                        self.confirm_delete = None;
                    }
                });
            } else {
                let is_current = current == Some(&preset_ref);
                let text = if is_current {
                    RichText::new(shown_name).strong().color(palette.accent)
                } else {
                    RichText::new(shown_name)
                };
                let load = |outcome: &mut Option<LoadedPreset>| {
                    if let Ok(p) = preset::load_from_file(&listing.path) {
                        *outcome = Some(LoadedPreset::new(p, preset_ref.clone()));
                    }
                };
                let name = |ui: &mut Ui| {
                    if ui.add(egui::Button::selectable(is_current, text).truncate())
                        .on_hover_text(trf!("Load {}", "Carregar {}", listing.name)).clicked()
                    {
                        load(&mut outcome.load);
                    }
                };
                let mut actions = |ui: &mut Ui| {
                    if row_button(ui, "🗑", tr("Delete", "Excluir")).clicked() {
                        self.confirm_delete = Some(listing.path.clone());
                    }
                    if listing.estimated {
                        if row_button(ui, tr("💾 Save as mine...", "💾 Salvar como meu..."), tr(
                            "Loads this tone and opens the save form, to keep it (and your edits) among your presets",
                            "Carrega este timbre e abre o formulário de salvar, para guardá-lo (e suas mudanças) entre os seus presets",
                        )).clicked() {
                            load(&mut outcome.save_as_own);
                        }
                    } else if row_button(ui, "✏", tr("Rename", "Renomear")).clicked() {
                        self.renaming = Some((listing.path.clone(), listing.name.clone()));
                    }
                };
                if ui.available_width() < style::NARROW_WIDTH {
                    ui.horizontal_wrapped(|ui| {
                        name(ui);
                        actions(ui);
                    });
                } else {
                    egui::containers::Sides::new().shrink_left().show(ui, name, actions);
                }
            }
        });
    }

    /// "Tones from your songs": the estimated presets, one collapsible group
    /// per song (open while searching or when it holds the loaded preset).
    #[allow(clippy::too_many_arguments)]
    fn estimated_section(
        &mut self,
        ui: &mut Ui,
        estimated: &[PresetListing],
        current: Option<&PresetRef>,
        prefs: &mut UiPrefs,
        searching: bool,
        matches: &dyn Fn(&[Option<&str>]) -> bool,
        outcome: &mut RowOutcome,
    ) {
        let palette = Palette::of(ui.ctx());
        ui.horizontal(|ui| {
            style::section_title(ui, tr("Tones from your songs", "Timbres das suas músicas"));
            kind_badge(ui, PresetKind::Estimated);
        });
        ui.label(
            RichText::new(tr(
                "Estimated when a song is transcribed with \"Estimate the tone\". The Tabs page offers them with the song; \
                 transcribing it again replaces them, so save the ones you tweak as yours.",
                "Estimados ao transcrever uma música com \"Estimar o timbre\". A página Tabs os sugere com a música; \
                 transcrever de novo os substitui, então salve como seus os que você ajustar.",
            ))
            .small()
            .color(palette.text_dim),
        );
        let mut groups: Vec<(String, Vec<&PresetListing>)> = Vec::new();
        for listing in estimated {
            let heading = song_heading(listing.song.as_deref(), listing.artist.as_deref());
            if !matches(&[Some(&listing.name), Some(&heading)]) {
                continue;
            }
            match groups.iter_mut().find(|(h, _)| *h == heading) {
                Some((_, list)) => list.push(listing),
                None => groups.push((heading, vec![listing])),
            }
        }
        groups.sort_by_key(|(heading, _)| heading.to_lowercase());
        if groups.is_empty() {
            ui.label(RichText::new(tr("No song tone matches the search.", "Nenhum timbre de música corresponde à busca.")).color(palette.text_dim));
        }
        for (heading, list) in groups {
            let holds_current = list.iter().any(|l| current == Some(&PresetRef::User(l.path.clone())));
            // The built-in header otherwise grows to the full song/artist name,
            // also pushing the actions in its preset rows past the viewport.
            let width = (ui.available_width() - ui.spacing().indent - ui.spacing().button_padding.x).max(1.0);
            let caption = egui::WidgetText::from(RichText::new(format!("{heading}  ({})", list.len())).color(palette.text))
                .into_galley(ui, Some(egui::TextWrapMode::Wrap), width, egui::TextStyle::Button);
            egui::CollapsingHeader::new(caption)
                .id_salt(("estimated_song", &heading))
                .default_open(holds_current)
                .open(searching.then_some(true))
                .show(ui, |ui| {
                    for listing in &list {
                        // The section already says they're estimated.
                        let shown = own_copy_name(&name_under_song(&listing.name, listing.song.as_deref()));
                        self.user_row(ui, listing, &shown, current, prefs, outcome);
                    }
                    if self.confirm_delete_song.as_ref() == Some(&heading) {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(
                                palette.danger,
                                trf!("Delete the {} tones of this song?", "Excluir os {} timbres desta música?", list.len()),
                            );
                            if ui.button(tr("Delete", "Excluir")).clicked() {
                                for listing in &list {
                                    outcome.prefs_changed |= self.delete_preset(&listing.path, prefs);
                                }
                                self.confirm_delete_song = None;
                                self.refresh();
                            }
                            if ui.button(tr("Cancel", "Cancelar")).clicked() {
                                self.confirm_delete_song = None;
                            }
                        });
                    } else if list.len() > 1
                        && ui.small_button(tr("🗑 Delete all of this song", "🗑 Excluir todos desta música")).clicked()
                    {
                        self.confirm_delete_song = Some(heading.clone());
                    }
                });
        }
    }

    fn close_save_form(&mut self) {
        self.save_open = false;
        self.confirm_overwrite = None;
    }

    /// The "Save current chain" card: name, song and artist. Enter saves,
    /// Esc or Cancel closes it.
    fn save_form(&mut self, ui: &mut Ui, palette: &Palette, current_pedals: &[PedalInstance]) {
        let mut save = false;
        let mut close = ui.input(|i| i.key_pressed(egui::Key::Escape));
        ui.add_space(style::space::XS);
        style::card_frame(palette).inner_margin(egui::Margin::same(style::space::S as i8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let enter = |ui: &Ui, r: &egui::Response| r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let tabs_hint = tr(
                "The Tabs page suggests this preset when you open a tab of this song or artist",
                "A página Tabs sugere este preset quando você abre uma tab dessa música ou artista",
            );
            // Name, song, artist: one wrapped row when wide, label-field
            // rows on phones so a label never ends up apart from its field.
            let narrow = ui.ctx().screen_rect().width() < style::NARROW_WIDTH;
            let focus_name = std::mem::take(&mut self.focus_save_name);
            let fields = [
                (tr("Name:", "Nome:"), &mut self.save_name, tr("My crunch", "Meu crunch"), 200.0, None),
                (tr("Song:", "Música:"), &mut self.save_song, tr("optional", "opcional"), 160.0, Some(tabs_hint)),
                (tr("Artist:", "Artista:"), &mut self.save_artist, tr("optional", "opcional"), 160.0, Some(tabs_hint)),
            ];
            let add_fields = |ui: &mut Ui, grid: bool| {
                for (i, (label, text, hint, width, tooltip)) in fields.into_iter().enumerate() {
                    let label = ui.label(label);
                    let width = if grid { ui.available_width() } else { width };
                    let mut field = ui.add(text_field(ui, text, hint, width));
                    if let Some(tooltip) = tooltip {
                        label.on_hover_text(tooltip);
                        field = field.on_hover_text(tooltip);
                    }
                    if i == 0 && field.changed() {
                        self.confirm_overwrite = None;
                    }
                    if i == 0 && focus_name {
                        field.request_focus();
                    }
                    save |= enter(ui, &field);
                    if grid {
                        ui.end_row();
                    }
                }
            };
            if narrow {
                egui::Grid::new("preset_save_fields").num_columns(2).show(ui, |ui| add_fields(ui, true));
            } else {
                ui.horizontal_wrapped(|ui| add_fields(ui, false));
            }
            if let Some((_, previous)) = &self.confirm_overwrite {
                let name = previous.name.clone();
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(palette.warn, trf!("Replace the saved preset \"{name}\"?", "Substituir o preset salvo \"{name}\"?"));
                    if ui.button(tr("Overwrite", "Substituir")).clicked() {
                        close |= self.replace_confirmed(current_pedals);
                    }
                    if ui.button(tr("Cancel", "Cancelar")).clicked() {
                        self.confirm_overwrite = None;
                        self.focus_save_name = true;
                    }
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    save |= ui.button(tr("💾 Save", "💾 Salvar")).clicked();
                    close |= ui.button(tr("Cancel", "Cancelar")).clicked();
                });
            }
        });
        if !close && save && self.save_as(current_pedals, preset::user_preset_dir().as_deref()) {
            close = true;
        }
        if close {
            self.close_save_form();
        }
    }

    /// "Export current..." button: writes the live chain to a file picked via
    /// a native save dialog (desktop) or a manually entered path (Android,
    /// where `rfd` has no backend).
    #[cfg(not(target_os = "android"))]
    fn export_button(&mut self, ui: &mut Ui, current_pedals: &[PedalInstance]) {
        if ui.button(tr("Export...", "Exportar..."))
            .on_hover_text(tr("Write the chain to a .json file", "Grava a cadeia em um arquivo .json")).clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("JSON", &["json"])
                .set_file_name(format!("{}.json", preset::sanitize_file_stem(&self.save_name)))
                .save_file()
        {
            let preset = self.current_preset(current_pedals);
            // The desktop system save dialog already confirms replacement.
            match preset::save_to_file(&preset, &path) {
                Ok(()) => self.set_status(trf!("Exported to {}", "Exportado para {}", path.display()), false),
                Err(e) => self.set_status(trf!("Export failed: {e}", "Falha ao exportar: {e}"), true),
            }
        }
    }

    #[cfg(target_os = "android")]
    fn export_button(&mut self, ui: &mut Ui, current_pedals: &[PedalInstance]) {
        ui.label(tr("New export path:", "Novo caminho para exportar:"));
        ui.text_edit_singleline(&mut self.manual_path);
        if ui.button(tr("Export current", "Exportar atual")).clicked() && !self.manual_path.trim().is_empty() {
            let preset = self.current_preset(current_pedals);
            let path = PathBuf::from(self.manual_path.trim());
            match preset::save_new_to_file(&preset, &path) {
                Ok(()) => self.set_status(trf!("Exported to {}", "Exportado para {}", path.display()), false),
                Err(e) => self.set_status(trf!("Export failed: {e}", "Falha ao exportar: {e}"), true),
            }
        }
    }

    /// "Import..." button: loads a preset from a file picked via a native
    /// open dialog (desktop) or a manually entered path (Android).
    #[cfg(not(target_os = "android"))]
    fn import_button(&mut self, ui: &mut Ui) -> Option<LoadedPreset> {
        if ui.button(tr("Import...", "Importar..."))
            .on_hover_text(tr("Load a preset .json file", "Carrega um arquivo .json de preset")).clicked()
            && let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file()
        {
            return self.import_from(path);
        }
        None
    }

    #[cfg(target_os = "android")]
    fn import_button(&mut self, ui: &mut Ui) -> Option<LoadedPreset> {
        if ui.button(tr("Import from path", "Importar do caminho")).clicked() && !self.manual_path.trim().is_empty() {
            let path = PathBuf::from(self.manual_path.trim());
            return self.import_from(path);
        }
        None
    }

    fn import_from(&mut self, path: PathBuf) -> Option<LoadedPreset> {
        match preset::load_from_file(&path) {
            Ok(preset) => {
                self.set_status(trf!("Imported \"{}\"", "\"{}\" importado", preset.name), false);
                Some(LoadedPreset::new(preset, PresetRef::User(path)))
            }
            Err(e) => {
                self.set_status(trf!("Import failed: {e}", "Falha ao importar: {e}"), true);
                None
            }
        }
    }
}

/// A one-line text field as tall as a button (touch-sized on phones).
fn text_field<'t>(ui: &Ui, text: &'t mut String, hint: &str, width: f32) -> egui::TextEdit<'t> {
    egui::TextEdit::singleline(text)
        .hint_text(hint)
        .desired_width(width)
        .min_size(egui::vec2(0.0, ui.spacing().interact_size.y))
        .vertical_align(egui::Align::Center)
}

/// The line explaining the setlist stars.
fn setlist_hint() -> &'static str {
    tr(
        "☆ adds a preset to the setlist: ◀ ▶, PageUp/PageDown and MIDI walk through it in order.",
        "☆ adiciona um preset à setlist: ◀ ▶, PageUp/PageDown e MIDI percorrem a lista em ordem.",
    )
}

/// Sound families the factory presets are grouped by on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PresetGroup {
    Clean,
    Funk,
    Crunch,
    HighGain,
    Ambient,
    /// Factory presets not listed in [`FACTORY_GROUPS`].
    Other,
}

/// Which factory preset (by name, an identifier) goes in which group, in
/// display order.
const FACTORY_GROUPS: &[(PresetGroup, &[&str])] = &[
    (
        PresetGroup::Clean,
        &["Clean Jazz", "Pop Clean", "Country Twang", "Acoustic Simulation", "Surf Rock", "Rockabilly Slapback", "Reggae Skank", "Surf Tank", "Presence Carve"],
    ),
    (PresetGroup::Funk, &["Funk Wah", "Funk Envelope", "Touch Funk"]),
    (PresetGroup::Crunch, &["Blues Crunch", "Classic Rock Rhythm", "Rock Lead"]),
    (PresetGroup::HighGain, &["Metal High Gain", "Metal Djent", "Doom Sludge", "Velvet Fuzz"]),
    (PresetGroup::Ambient, &["Ambient Pad Looper", "Ambient Ping-Pong", "Shoegaze Wall", "Lo-Fi Tape", "Synth Lead", "Tidal Tremolo"]),
];

impl PresetGroup {
    fn title(self) -> &'static str {
        match self {
            PresetGroup::Clean => tr("Clean", "Limpo"),
            PresetGroup::Funk => tr("Funk & wah", "Funk e wah"),
            PresetGroup::Crunch => tr("Crunch & rock", "Crunch e rock"),
            PresetGroup::HighGain => tr("High gain", "Alto ganho"),
            PresetGroup::Ambient => tr("Ambient & effects", "Ambiente e efeitos"),
            PresetGroup::Other => tr("Other", "Outros"),
        }
    }
}

/// Splits factory presets into their groups, in [`FACTORY_GROUPS`] order
/// (unknown names last, in "Other", in the order given). Empty groups are
/// left out.
fn group_factory_presets(presets: Vec<Preset>) -> Vec<(PresetGroup, Vec<Preset>)> {
    let position = |name: &str| {
        FACTORY_GROUPS.iter().enumerate().find_map(|(g, (_, names))| names.iter().position(|n| *n == name).map(|i| (g, i)))
    };
    let mut keyed: Vec<((usize, usize), Preset)> = presets
        .into_iter()
        .enumerate()
        .map(|(order, p)| (position(&p.name).unwrap_or((FACTORY_GROUPS.len(), order)), p))
        .collect();
    keyed.sort_by_key(|(key, _)| *key);
    let mut groups: Vec<(PresetGroup, Vec<Preset>)> = Vec::new();
    for ((g, _), preset) in keyed {
        let group = FACTORY_GROUPS.get(g).map_or(PresetGroup::Other, |(group, _)| *group);
        match groups.last_mut() {
            Some((last, list)) if *last == group => list.push(preset),
            _ => groups.push((group, vec![preset])),
        }
    }
    groups
}

/// One line naming the pedals of a chain, e.g. "Compressor · Amp · Reverb".
fn chain_summary(pedals: &[PedalInstance]) -> String {
    pedals.iter().map(|p| p.description.name()).collect::<Vec<_>>().join(" · ")
}

/// Shortens `text` to at most `max` characters, ending in "…" when cut.
fn ellipsize(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut short: String = text.chars().take(max.saturating_sub(1)).collect();
    short.push('…');
    short
}

/// A factory preset tile: setlist star, then the name over a dim summary
/// of the chain; clicking the text loads it. Returns (clicked, whether the
/// star changed the setlist).
fn factory_tile(
    ui: &mut Ui,
    palette: &Palette,
    prefs: &mut UiPrefs,
    preset: &Preset,
    preset_ref: &PresetRef,
    is_current: bool,
    width: f32,
) -> (bool, bool) {
    let frame = egui::Frame::new()
        .fill(palette.card)
        .stroke(egui::Stroke::new(1.0_f32, if is_current { palette.accent } else { palette.card_stroke }))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(6, 4));
    let mut prepared = frame.begin(ui);
    let mut star_changed = false;
    let response = {
        let ui = &mut prepared.content_ui;
        // Inner margin (2 × 6) plus the stroke (2 × 1).
        ui.set_width(width - 14.0);
        ui.horizontal(|ui| {
            star_changed = setlist_star(ui, prefs, preset_ref);
            let text_width = ui.available_width();
            let name_text = if is_current {
                RichText::new(&preset.name).strong().color(palette.accent)
            } else {
                RichText::new(&preset.name).color(palette.text)
            };
            let name = egui::WidgetText::from(name_text).into_galley(
                ui,
                Some(egui::TextWrapMode::Truncate),
                text_width,
                egui::TextStyle::Body,
            );
            let summary = egui::WidgetText::from(RichText::new(chain_summary(&preset.pedals)).small().color(palette.text_dim))
                .into_galley(ui, Some(egui::TextWrapMode::Truncate), text_width, egui::TextStyle::Small);
            let text_height = name.size().y + summary.size().y;
            let height = text_height.max(ui.spacing().interact_size.y);
            let (rect, response) = ui.allocate_exact_size(egui::vec2(text_width, height), egui::Sense::click());
            let top = rect.center().y - text_height / 2.0;
            let name_height = name.size().y;
            ui.painter().galley(egui::pos2(rect.left(), top), name, palette.text);
            ui.painter().galley(egui::pos2(rect.left(), top + name_height), summary, palette.text_dim);
            response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, response.enabled(), is_current, &preset.name));
            if response.has_focus() {
                // Separate the focused load target from both the current tile border and its star.
                ui.painter().rect_stroke(rect.expand(2.0), 3.0, (2.0, palette.accent), egui::StrokeKind::Inside);
            }
            response
        })
        .inner
    };
    if response.hovered() && !is_current {
        prepared.frame.stroke = egui::Stroke::new(1.0_f32, palette.accent.gamma_multiply(0.7));
    }
    prepared.end(ui);
    let chain: Vec<&str> = preset.pedals.iter().map(|p| p.description.name()).collect();
    (response.on_hover_text(chain.join(" ➡ ")).clicked(), star_changed)
}

/// Keep desktop rows compact without shrinking the touch hit area to the glyph.
fn row_button(ui: &mut Ui, label: &str, hint: &str) -> egui::Response {
    let button = egui::Button::new(label);
    let button = if ui.spacing().interact_size.y >= style::TOUCH_TARGET {
        button.min_size(egui::Vec2::splat(style::TOUCH_TARGET))
    } else {
        button.small()
    };
    ui.add(button).on_hover_text(hint)
}

/// ★/☆ toggle adding/removing `preset_ref` from the setlist.
fn setlist_star(ui: &mut Ui, prefs: &mut UiPrefs, preset_ref: &PresetRef) -> bool {
    let palette = Palette::of(ui.ctx());
    let in_setlist = prefs.setlist.contains(preset_ref);
    let (icon, color, hover) = if in_setlist {
        ("★", palette.accent, tr("Remove from setlist", "Tirar da setlist"))
    } else {
        ("☆", palette.text_dim, tr("Add to setlist", "Adicionar à setlist"))
    };
    let target = if ui.spacing().interact_size.y >= style::TOUCH_TARGET { style::TOUCH_TARGET } else { 0.0 };
    let star = egui::Button::new(RichText::new(icon).color(color))
        .frame_when_inactive(false)
        .min_size(egui::Vec2::splat(target));
    if ui.add(star).on_hover_text(hover).clicked() {
        if in_setlist {
            prefs.setlist.retain(|r| r != preset_ref);
        } else {
            prefs.setlist.push(preset_ref.clone());
        }
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn save_as_mine_never_overwrites_the_estimate() {
        let dir = tempfile::tempdir().unwrap();
        let mut estimate = load_preset_ref(&PresetRef::Factory("Rock Lead".into())).unwrap();
        estimate.name = "Solo (timbre estimado)".into();
        estimate.tags = vec![ESTIMATED_TAG.into(), "faixa:solo".into()];
        let source = dir.path().join("Solo.json"); // Same filename as the suggested copy.
        preset::save_to_file(&estimate, &source).unwrap();
        let original = fs::read(&source).unwrap();

        let mut panel = PresetPanel::new();
        panel.prefill_from(&PresetRef::User(source.clone()));
        assert!(!panel.save_as(&[], Some(dir.path())));
        assert!(panel.take_file_events().is_empty());
        panel.save_name = "My solo".into();
        assert!(panel.save_as(&[], Some(dir.path())));
        let copy = dir.path().join("My_solo.json");
        assert_eq!(panel.take_file_events(), [PresetFileEvent::Saved(copy.clone(), "My solo".into())]);
        assert_eq!(preset::load_from_file(&copy).unwrap().tags, ["faixa:solo"]);
        assert_eq!(fs::read(&source).unwrap(), original);
    }

    #[test]
    fn confirmed_overwrite_is_bound_to_the_preset_shown() {
        let dir = tempfile::tempdir().unwrap();
        let mut preset = load_preset_ref(&PresetRef::Factory("Rock Lead".into())).unwrap();
        preset.name = "Encore".into();
        let path = preset::create_named(&preset, dir.path()).unwrap();
        let mut panel = PresetPanel::new();
        panel.save_name = preset.name.clone();
        assert!(!panel.save_as(&[], Some(dir.path())));
        assert_eq!(preset::load_from_file(&path).unwrap(), preset, "first press must not replace");
        panel.save_name = "Other".into();
        assert!(!panel.replace_confirmed(&[]));
        panel.save_name = preset.name.clone();
        assert!(!panel.save_as(&[], Some(dir.path())));
        preset.artist = Some("External edit".into());
        preset::save_to_file(&preset, &path).unwrap();
        assert!(!panel.replace_confirmed(&[]));
        assert_eq!(preset::load_from_file(&path).unwrap(), preset);
        assert!(!panel.save_as(&[], Some(dir.path())));
        assert!(panel.replace_confirmed(&[]));
        assert!(preset::load_from_file(&path).unwrap().pedals.is_empty());
    }

    #[test]
    fn explicit_save_replaces_the_loaded_path_not_the_display_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut expected = load_preset_ref(&PresetRef::Factory("Rock Lead".into())).unwrap();
        expected.song = Some("Encore".into());
        let loaded = dir.path().join("imported.json");
        let other = dir.path().join("Rock_Lead.json");
        preset::save_to_file(&expected, &loaded).unwrap();
        fs::write(&other, b"leave this file alone").unwrap();

        let mut panel = PresetPanel::new();
        panel.prefill_from(&PresetRef::User(loaded.clone()));
        panel.save_changes(&loaded, &[]);
        expected.pedals.clear();
        assert_eq!(preset::load_from_file(&loaded).unwrap(), expected);
        assert_eq!(panel.take_file_events(), [PresetFileEvent::Saved(loaded, expected.name)]);
        assert_eq!(fs::read(other).unwrap().as_slice(), b"leave this file alone");
    }

    #[test]
    fn setlist_and_file_events_follow_only_successful_renames_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let preset = load_preset_ref(&PresetRef::Factory("Rock Lead".into())).unwrap();
        let from = preset::create_named(&preset, dir.path()).unwrap();
        let to = dir.path().join("Encore.json");
        let blocked = dir.path().join("Busy.json");
        fs::create_dir(&blocked).unwrap();
        let keep = PresetRef::User(blocked.clone());
        let old = PresetRef::User(from.clone());
        let new = PresetRef::User(to.clone());
        let mut prefs = UiPrefs { setlist: vec![old.clone(), keep.clone(), old.clone()], ..Default::default() };
        let mut panel = PresetPanel::new();

        assert!(!panel.rename_preset(&from, "Busy", &mut prefs));
        assert_eq!(prefs.setlist, [old.clone(), keep.clone(), old]);
        assert!(panel.take_file_events().is_empty());
        assert_eq!(preset::load_from_file(&from).unwrap(), preset);
        assert!(blocked.is_dir());

        assert!(panel.rename_preset(&from, "Encore", &mut prefs));
        assert!(!from.exists());
        assert_eq!(preset::load_from_file(&to).unwrap().name, "Encore");
        assert_eq!(prefs.setlist, [new.clone(), keep.clone(), new]);
        assert_eq!(panel.take_file_events(), [PresetFileEvent::Renamed { from, to: to.clone(), name: "Encore".into() }]);
        // The setlist path doesn't change, but the current preset still needs its new name.
        assert!(!panel.rename_preset(&to, "encore", &mut prefs));
        assert_eq!(panel.take_file_events(), [PresetFileEvent::Renamed { from: to.clone(), to: to.clone(), name: "encore".into() }]);

        // As in a song-group deletion, only the successful member goes away.
        assert!(!panel.delete_preset(&blocked, &mut prefs));
        assert!(panel.delete_preset(&to, &mut prefs));
        assert_eq!(prefs.setlist, [keep]);
        assert_eq!(panel.take_file_events(), [PresetFileEvent::Deleted(to.clone())]);
        assert!(!to.exists());
        assert!(panel.status.unwrap().1, "the group still reports the failed deletion");
    }

    #[test]
    fn stepping_wraps_and_starts_at_the_ends() {
        let order = vec![PresetRef::Factory("A".into()), PresetRef::Factory("B".into()), PresetRef::Factory("C".into())];
        assert_eq!(step_preset(&order, Some(&order[2]), 1), Some(order[0].clone()));
        assert_eq!(step_preset(&order, Some(&order[0]), -1), Some(order[2].clone()));
        assert_eq!(step_preset(&order, None, 1), Some(order[0].clone()));
        assert_eq!(step_preset(&order, None, -1), Some(order[2].clone()));
        assert_eq!(step_preset(&[], None, 1), None);
    }

    #[test]
    fn order_is_the_setlist_or_everything() {
        let mut prefs = UiPrefs::default();
        let all = preset_order(&prefs, &[]);
        assert_eq!(all.len(), factory_presets().len());
        prefs.setlist = vec![PresetRef::Factory("Rock Lead".into())];
        assert_eq!(preset_order(&prefs, &[]), prefs.setlist);
        assert!(load_preset_ref(&PresetRef::Factory("Rock Lead".into())).is_some());
        assert_eq!(preset_ref_name(&PresetRef::Factory("X".into())), "X");
    }

    #[test]
    fn page_renders_without_selecting_a_preset() {
        let ctx = egui::Context::default();
        let mut panel = PresetPanel::new();
        let mut prefs = UiPrefs::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let (loaded, changed) = panel.ui(ui, &[], None, &mut prefs);
                assert!(loaded.is_none());
                assert!(!changed);
            });
        });
    }

    #[test]
    fn long_preset_on_phone_keeps_delete_and_cancel_reachable() {
        use crate::frontend::ui::tab_start::row_test::{click, frame, text_rect};
        let ctx = egui::Context::default();
        let mut panel = PresetPanel::new();
        let listing = PresetListing {
            name: "A long preset name with several takes and variations ".repeat(3),
            path: "unused.json".into(), estimated: false, song: None, artist: None,
        };
        let draw = |panel: &mut PresetPanel, events| {
            let mut outcome = RowOutcome::default();
            let output = frame(&ctx, 320.0, events, |ui| {
                panel.user_row(ui, &listing, &listing.name, None, &mut UiPrefs::default(), &mut outcome);
            });
            assert!(outcome.delete.is_none(), "opening or cancelling a confirmation must not delete");
            output
        };
        let normal = draw(&mut panel, vec![]);
        let delete = text_rect(&normal, "🗑");
        assert!(delete.top() > text_rect(&normal, &listing.name).bottom());
        draw(&mut panel, click(delete.center()));
        assert_eq!(panel.confirm_delete.as_ref(), Some(&listing.path));
        let confirm = draw(&mut panel, vec![]);
        let cancel = text_rect(&confirm, "Cancel");
        assert!(text_rect(&confirm, "Delete").right() < cancel.left());
        draw(&mut panel, click(cancel.center()));
        assert!(panel.confirm_delete.is_none());
    }

    #[test]
    fn long_setlist_name_leaves_a_touch_target_for_reordering() {
        use crate::frontend::ui::tab_start::row_test::{click, frame, text_rect};
        let ctx = egui::Context::default();
        let mut panel = PresetPanel::new();
        panel.user_presets.clear();
        let name = "A long setlist entry ".repeat(8);
        let first = PresetRef::Factory(name.clone());
        let mut prefs = UiPrefs { setlist: vec![first.clone(), PresetRef::Factory("Clean Jazz".into())], ..Default::default() };
        let mut draw = |events| {
            let mut changed = false;
            let output = frame(&ctx, 320.0, events, |ui| changed |= panel.ui(ui, &[], None, &mut prefs).1);
            (changed, output)
        };
        let (_, page) = draw(vec![]);
        let down = text_rect(&page, "⬇");
        assert!(down.top() > text_rect(&page, &name).bottom());
        // Tap inside the touch button but below the glyph, not just at its center.
        assert!(draw(click(down.center() + egui::vec2(0.0, 16.0))).0);
        assert_eq!(prefs.setlist[1], first);
    }

    #[test]
    fn factory_star_and_named_load_target_are_independent_keyboard_stops() {
        use crate::frontend::ui::tab_start::row_test::{assert_focused_button, frame, key};
        let ctx = egui::Context::default();
        let preset = factory_presets().remove(0);
        let reference = PresetRef::Factory(preset.name.clone());
        let mut prefs = UiPrefs::default();
        let mut draw = |key_code| {
            let mut actions = (false, false);
            let output = frame(&ctx, 320.0, vec![key(key_code)], |ui| {
                let palette = Palette::of(ui.ctx());
                let width = ui.available_width();
                actions = factory_tile(ui, &palette, &mut prefs, &preset, &reference, true, width);
            });
            (actions, output)
        };
        draw(egui::Key::Tab);
        assert_eq!(draw(egui::Key::Enter).0, (false, true), "only the star toggles");
        let (_, focused) = draw(egui::Key::Tab);
        assert_focused_button(&ctx, &focused, &preset.name);
        assert_eq!(draw(egui::Key::Enter).0, (true, false), "only the preset loads");
        assert_eq!(prefs.setlist, vec![reference]);
    }

    #[test]
    fn every_factory_preset_is_in_a_named_group() {
        let presets = factory_presets();
        let groups = group_factory_presets(presets.clone());
        assert!(groups.iter().all(|(g, _)| *g != PresetGroup::Other), "ungrouped: {groups:?}");
        assert_eq!(groups.iter().map(|(_, list)| list.len()).sum::<usize>(), presets.len());
        let order: Vec<PresetGroup> = groups.iter().map(|(g, _)| *g).collect();
        assert_eq!(
            order,
            [PresetGroup::Clean, PresetGroup::Funk, PresetGroup::Crunch, PresetGroup::HighGain, PresetGroup::Ambient]
        );
        assert_eq!(groups[0].1[0].name, "Clean Jazz");
        // Every listed name is a real factory preset.
        for (_, names) in FACTORY_GROUPS {
            for name in *names {
                assert!(presets.iter().any(|p| p.name == *name), "no factory preset named {name}");
            }
        }
    }

    #[test]
    fn unknown_presets_go_last_and_empty_groups_are_hidden() {
        let named = |name: &str| Preset { name: name.into(), author: None, pedals: Vec::new(), tags: Vec::new(), song: None, artist: None };
        let groups = group_factory_presets(vec![named("Zeta"), named("Rock Lead"), named("Alpha"), named("Clean Jazz")]);
        let summary: Vec<(PresetGroup, Vec<&str>)> =
            groups.iter().map(|(g, list)| (*g, list.iter().map(|p| p.name.as_str()).collect())).collect();
        assert_eq!(
            summary,
            [
                (PresetGroup::Clean, vec!["Clean Jazz"]),
                (PresetGroup::Crunch, vec!["Rock Lead"]),
                (PresetGroup::Other, vec!["Zeta", "Alpha"]),
            ]
        );
        assert!(group_factory_presets(Vec::new()).is_empty());
    }

    #[test]
    fn chain_summary_and_ellipsize() {
        let jazz = load_preset_ref(&PresetRef::Factory("Clean Jazz".into())).expect("factory preset");
        assert_eq!(chain_summary(&jazz.pedals), "Compressor · Amp · Reverb");
        assert_eq!(chain_summary(&[]), "");
        assert_eq!(ellipsize("Short", 10), "Short");
        assert_eq!(ellipsize("A very long preset name", 10), "A very lo…");
        assert_eq!(ellipsize("A very long preset name", 10).chars().count(), 10);
    }

    #[test]
    fn open_save_form_shows_it() {
        let ctx = egui::Context::default();
        let mut panel = PresetPanel::new();
        let mut prefs = UiPrefs::default();
        panel.open_save_form();
        assert!(panel.save_open);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = panel.ui(ui, &[], None, &mut prefs);
            });
        });
        assert!(panel.save_open);
        assert!(!panel.focus_save_name, "focus was requested");
        panel.close_save_form();
        assert!(!panel.save_open);
    }

    #[test]
    fn kinds_and_the_walk_leave_estimated_tones_apart() {
        let mut estimated = load_preset_ref(&PresetRef::Factory("Rock Lead".into())).expect("factory preset");
        estimated.tags = vec![ESTIMATED_TAG.into(), "faixa:Guitarra solo (IA)".into()];
        let user = |name: &str| PresetRef::User(PathBuf::from(format!("/p/{name}.json")));
        assert_eq!(PresetKind::of(&user("x"), &estimated), PresetKind::Estimated);
        assert_eq!(PresetKind::of(&PresetRef::Factory("Rock Lead".into()), &estimated), PresetKind::Factory);
        estimated.tags.clear();
        assert_eq!(PresetKind::of(&user("x"), &estimated), PresetKind::Own);
        assert_eq!(PresetKind::Own.badge_text(), None);
        assert_eq!(PresetKind::Factory.badge_text(), Some("factory"));

        let listing = |name: &str, estimated: bool| PresetListing {
            name: name.into(),
            path: PathBuf::from(format!("/p/{name}.json")),
            estimated,
            song: None,
            artist: None,
        };
        let order = preset_order(&UiPrefs::default(), &[listing("Mine", false), listing("One - solo", true)]);
        assert_eq!(order[0], user("Mine"));
        assert!(!order.contains(&user("One - solo")));
        assert_eq!(order.len(), 1 + factory_presets().len());
    }

    #[test]
    fn estimated_names_are_shortened_under_their_song() {
        assert_eq!(own_copy_name("One - Guitarra solo (IA) (timbre estimado)"), "One - Guitarra solo (IA)");
        assert_eq!(own_copy_name("One - Guitarra solo (IA) (Rock Lead + EQ)"), "One - Guitarra solo (IA) (Rock Lead + EQ)");
        assert_eq!(name_under_song("One - Guitarra solo (IA) (timbre estimado)", Some("One")), "Guitarra solo (IA) (timbre estimado)");
        assert_eq!(name_under_song("Other name", Some("One")), "Other name");
        assert_eq!(name_under_song("One - ", Some("One")), "One - ");
        assert_eq!(song_heading(Some("One"), Some("Metallica")), "Metallica — One");
        assert_eq!(song_heading(Some(" One "), None), "One");
        assert_eq!(song_heading(None, Some(" ")), "Unknown song");
    }
}
