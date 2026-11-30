//! Opt-in lookup in the player's own indexed files. The open dialog binds
//! to the track the player chose, even if Spotify moves on while it is open.

use super::*;

const PICKER_LIMIT: usize = 40;

pub(super) struct TabLookup {
    track_id: String,
    song: String,
    filter: String,
    choices: Vec<PathBuf>,
}

impl TabLookup {
    pub(super) fn refresh(&mut self, index: &LibraryIndex) {
        let needle = self.filter.trim().to_lowercase();
        self.choices = index
            .paths()
            .filter(|p| {
                needle.is_empty()
                    || p.file_name()
                        .is_some_and(|n| n.to_string_lossy().to_lowercase().contains(&needle))
            })
            .take(PICKER_LIMIT + 1)
            .cloned()
            .collect();
    }

    fn remember(&self, settings: &mut AppSettings, path: PathBuf) {
        settings
            .spotify_tab_links
            .insert(self.track_id.clone(), path);
    }
}

impl SpotifyPanel {
    pub(super) fn save_tab_settings(&mut self, settings: &AppSettings) {
        if let Err(e) = crate::shared::settings::try_save_settings(settings) {
            self.set_message(trf!("Your change applies for this session, but the tab settings could not be saved: {e}", "A alteração vale nesta sessão, mas não foi possível salvar as configurações de tabs: {e}"), true);
        }
    }

    pub(super) fn choose_tab(&mut self, track: &Track) {
        let Some(id) = &track.id else { return };
        let mut lookup = TabLookup {
            track_id: id.clone(),
            song: format!("{} · {}", track.name, track.artists_label()),
            filter: String::new(),
            choices: Vec::new(),
        };
        lookup.refresh(&self.library);
        self.tab_lookup = Some(lookup);
    }

    /// Actions for a result row: the file opens only on a click. A miss
    /// opens a local file lookup, not a web search or transcription job.
    pub(super) fn local_tab_button(
        &mut self,
        ui: &mut Ui,
        track: &Track,
        settings: &AppSettings,
    ) -> Option<SpotifyAction> {
        if let Some((path, _)) = self.tab_for(track, settings) {
            if ui
                .button(tr("Open tab", "Abrir tab"))
                .on_hover_text(path.display().to_string())
                .clicked()
            {
                return Some(SpotifyAction::OpenTab(path));
            }
            if ui
                .button(tr("Change", "Trocar"))
                .on_hover_text(tr(
                    "Change this song's local tab",
                    "Trocar a tab local desta música",
                ))
                .clicked()
            {
                self.choose_tab(track);
            }
        } else if ui
            .add_enabled(
                track.id.is_some(),
                egui::Button::new(tr("Find local tab", "Buscar tab local")),
            )
            .clicked()
        {
            self.choose_tab(track);
        }
        None
    }

    /// Shows the automatic or remembered match each time Now Playing changes.
    pub(super) fn local_tab_offer(
        &mut self,
        ui: &mut Ui,
        track: &Track,
        settings: &AppSettings,
    ) -> Option<SpotifyAction> {
        let found = self.tab_for(track, settings);
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            if let Some((path, manual)) = found {
                if self.dismissed_tab {
                    if ui
                        .small_button(tr("Show local tab", "Mostrar tab local"))
                        .clicked()
                    {
                        self.dismissed_tab = false;
                    }
                    return;
                }
                if ui
                    .button(RichText::new(tr("Open local tab", "Abrir tab local")).strong())
                    .on_hover_text(path.display().to_string())
                    .clicked()
                {
                    action = Some(SpotifyAction::OpenTab(path.clone()));
                }
                ui.menu_button(tr("Tab options", "Opções da tab"), |ui| {
                    if ui
                        .button(tr("Change linked tab…", "Trocar tab associada…"))
                        .clicked()
                    {
                        self.choose_tab(track);
                        ui.close();
                    }
                    if ui
                        .button(tr("Hide for this song", "Ocultar nesta música"))
                        .clicked()
                    {
                        self.dismissed_tab = true;
                        ui.close();
                    }
                });
                if let Some(name) = path.file_name() {
                    let text = name.to_string_lossy();
                    ui.add(egui::Label::new(RichText::new(&*text).small().weak()).truncate())
                        .on_hover_text(if manual {
                            tr("Linked by you", "Associada por você")
                        } else {
                            tr("Match in your tab library", "Encontrada na sua biblioteca")
                        });
                }
            } else {
                if ui
                    .add_enabled(
                        track.id.is_some(),
                        egui::Button::new(tr("Find local tab", "Buscar tab local")),
                    )
                    .clicked()
                {
                    self.choose_tab(track);
                }
                ui.weak(if self.scanning {
                    tr("Checking your library…", "Consultando a biblioteca…")
                } else {
                    tr(
                        "No linked or matching tab",
                        "Nenhuma tab associada ou encontrada",
                    )
                });
            }
        });
        action
    }

    pub(super) fn tab_lookup_window(&mut self, ctx: &egui::Context, settings: &mut AppSettings) {
        let Some(mut lookup) = self.tab_lookup.take() else {
            return;
        };
        let mut open = true;
        let mut selected = None;
        let mut unlink = false;
        let size = ctx.screen_rect().size();
        egui::Window::new(tr("Link a local tab", "Associar uma tab local"))
            .id(egui::Id::new("spotify_local_tab_lookup"))
            .open(&mut open).collapsible(false).resizable(false)
            .default_width((size.x - 48.0).clamp(120.0, 440.0))
            .show(ctx, |ui| {
                ui.visuals_mut().weak_text_color = Some(secondary_ink(ui));
                ui.strong(&lookup.song);
                ui.label(tr("Choose a Guitar Pro file to remember for this song.", "Escolha um arquivo Guitar Pro para associar a esta música."));
                let label = ui.label(tr("Filter local filenames", "Filtrar nomes de arquivos locais"));
                let input = egui::TextEdit::singleline(&mut lookup.filter)
                    .min_size(egui::vec2(0.0, ui.spacing().interact_size.y))
                    .vertical_align(egui::Align::Center);
                if ui.add(input).labelled_by(label.id).changed() { lookup.refresh(&self.library); }
                egui::ScrollArea::vertical().id_salt("spotify_local_choices").auto_shrink([false, true]).max_height((size.y * 0.35).max(60.0)).show(ui, |ui| {
                    for path in lookup.choices.iter().take(PICKER_LIMIT) {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        if ui.button(name.as_ref()).on_hover_text(path.display().to_string()).clicked() { selected = Some(path.clone()); }
                    }
                });
                if lookup.choices.is_empty() {
                    let text = if !self.library.is_empty() {
                        tr("No filenames match this filter.", "Nenhum arquivo corresponde ao filtro.")
                    } else if cfg!(target_os = "android") {
                        tr("No indexed files yet. Tabs saved by this app will appear here.", "Nenhum arquivo indexado ainda. As tabs salvas pelo app aparecerão aqui.")
                    } else {
                        tr("No indexed files. Choose a file below or set a local tab folder.", "Nenhum arquivo indexado. Escolha um arquivo abaixo ou defina uma pasta de tabs.")
                    };
                    ui.weak(text);
                } else if lookup.choices.len() > PICKER_LIMIT {
                    ui.weak(tr("First 40 files shown. Type to narrow the list.", "Mostrando os primeiros 40 arquivos. Digite para filtrar."));
                }
                ui.horizontal_wrapped(|ui| {
                    #[cfg(not(target_os = "android"))]
                    if ui.button(tr("Choose another file…", "Escolher outro arquivo…")).clicked() {
                        let mut dialog = rfd::FileDialog::new().add_filter("Guitar Pro", crate::shared::tab::import::SUPPORTED_EXTENSIONS);
                        if let Some(dir) = &settings.tab_library_dir { dialog = dialog.set_directory(dir); }
                        selected = dialog.pick_file();
                    }
                    if settings.spotify_tab_links.contains_key(&lookup.track_id) && ui.button(tr("Remove manual link", "Remover associação manual")).clicked() { unlink = true; }
                });
            });
        if let Some(path) = selected {
            lookup.remember(settings, path);
            self.save_tab_settings(settings);
        } else if unlink {
            settings.spotify_tab_links.remove(&lookup.track_id);
            self.save_tab_settings(settings);
        } else if open {
            self.tab_lookup = Some(lookup);
        }
    }
}
