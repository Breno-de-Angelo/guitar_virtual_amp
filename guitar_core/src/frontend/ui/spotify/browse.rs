//! Saved songs, catalog results and Spotify Connect destinations. No audio or
//! third-party tab search is involved in any of these views.

use super::*;
use crate::spotify::SearchArtist;

#[cfg(test)]
mod tests;

pub(super) struct Browse {
    // Ignore replies to an older submission (including leaving and re-entering a view).
    request: u64,
    busy: bool,
    pub(super) ready_tabs: super::ready_tabs::ReadyTabs,
    pub(super) liked: Option<Vec<Track>>,
    pub(super) next_offset: Option<u32>,
    pub(super) query: String,
    pub(super) kind: SearchKind,
    pub(super) submitted: Option<String>,
    pub(super) results: Option<SearchResults>,
    pub(super) devices_open: bool,
    pub(super) confirm_disconnect: bool,
    pub(super) devices: Option<Vec<Device>>,
    pub(super) loading_devices: bool,
    pub(super) transferring: bool,
    /// One append in flight across all rows and sources: preserve click order.
    pub(super) queue_pending: Option<String>,
    /// A short-lived receipt at the clicked row, not a cached remote queue.
    queue_receipt: Option<(String, Instant)>,
}

impl Default for Browse {
    fn default() -> Self {
        Self {
            request: 0,
            busy: false,
            ready_tabs: Default::default(),
            liked: None,
            next_offset: None,
            query: String::new(),
            kind: SearchKind::Tracks,
            submitted: None,
            results: None,
            devices_open: false,
            confirm_disconnect: false,
            devices: None,
            loading_devices: false,
            transferring: false,
            queue_pending: None,
            queue_receipt: None,
        }
    }
}

impl Browse {
    pub(super) fn reset_results(&mut self) {
        self.request = self.request.wrapping_add(1);
        self.busy = false;
        self.ready_tabs = Default::default();
        self.liked = None;
        self.next_offset = None;
        self.results = None;
        self.submitted = None;
    }

    fn begin_request(&mut self) -> u64 {
        self.busy = true;
        self.request = self.request.wrapping_add(1);
        self.request
    }
}

impl SpotifyPanel {
    /// On a phone the source is a selector instead of a second, squeezed column.
    pub(super) fn source_picker(&mut self, ui: &mut Ui) {
        let label = |view: &View| match view {
            View::Liked => tr("Liked Songs", "Músicas Curtidas"),
            View::Search => tr("Search Spotify", "Buscar no Spotify"),
            View::Queue => tr("Up next", "Fila atual"),
            View::Recent => tr("Recently played", "Tocadas recentemente"),
            View::Playlist(_) => "Playlist",
        };
        let mut next = self.view.clone();
        let selected = match &next {
            Some(View::Playlist(id)) => self
                .playlists
                .iter()
                .flatten()
                .find(|p| &p.id == id)
                .map_or("Playlist", |p| &p.name),
            Some(v) => label(v),
            None => tr("Choose a source", "Escolha uma origem"),
        };
        egui::ComboBox::from_label(tr("Browse", "Explorar"))
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for v in [View::Liked, View::Search, View::Queue, View::Recent] {
                    let text = label(&v);
                    ui.selectable_value(&mut next, Some(v), text);
                }
                let user = self.user.as_ref().map(|u| u.id.as_str());
                for p in self.playlists.iter().flatten() {
                    ui.add_enabled_ui(user.is_none_or(|id| p.tracks_readable_by(id)), |ui| {
                        ui.selectable_value(&mut next, Some(View::Playlist(p.id.clone())), &p.name);
                    });
                }
            });
        if next != self.view
            && let Some(v) = next
        {
            self.open_view(v);
        }
    }

    pub(super) fn load_liked(&mut self, offset: u32) {
        if self.browse.busy || self.missing_scope(&View::Liked) || self.cooldown().is_some() {
            return;
        }
        let request = self.browse.begin_request();
        self.spawn(move |c| Job::Liked(request, offset, c.liked_songs(offset)));
    }

    pub(super) fn finish_liked(
        &mut self,
        request: u64,
        offset: u32,
        result: Result<LikedPage, SpotifyError>,
    ) {
        if self.view != Some(View::Liked) || request != self.browse.request {
            return;
        }
        self.browse.busy = false;
        match result {
            Ok(page) => {
                self.browse.next_offset = page.next_offset;
                if offset == 0 {
                    self.browse.ready_tabs.invalidate();
                    self.browse.liked = Some(page.tracks);
                } else {
                    self.browse
                        .liked
                        .get_or_insert_with(Vec::new)
                        .extend(page.tracks);
                }
            }
            Err(e) => self.view_error(&View::Liked, e), // Keep loaded pages and the failed offset for Retry.
        }
    }

    fn submit_search(&mut self) {
        let query = self.browse.query.trim().to_string();
        if query.is_empty() || self.cooldown().is_some() {
            return;
        }
        if self.browse.busy && self.browse.submitted.as_ref() == Some(&query) {
            return;
        }
        let request = self.browse.begin_request();
        self.browse.submitted = Some(query.clone());
        self.browse.results = None;
        let kind = self.browse.kind;
        self.spawn(move |c| Job::Search(request, c.search(&query, kind)));
    }

    pub(super) fn finish_search(
        &mut self,
        request: u64,
        result: Result<SearchResults, SpotifyError>,
    ) {
        if self.view != Some(View::Search) || request != self.browse.request {
            return;
        }
        self.browse.busy = false;
        match result {
            Ok(results) => self.browse.results = Some(results),
            Err(e) => self.handle_error(e),
        }
    }

    pub(super) fn load_devices(&mut self) {
        if self.browse.loading_devices || self.browse.transferring || self.cooldown().is_some() {
            return;
        }
        self.browse.loading_devices = true;
        self.spawn(|c| Job::Devices(c.devices()));
    }

    pub(super) fn devices_ui(&mut self, ui: &mut Ui) {
        style::card_frame(&Palette::of(ui.ctx())).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.strong("Spotify Connect");
                if ui.add_enabled(!self.browse.loading_devices && !self.browse.transferring && self.cooldown().is_none(), egui::Button::new(tr("Refresh devices", "Atualizar aparelhos"))).clicked() {
                    self.load_devices();
                }
                if self.browse.loading_devices || self.browse.transferring { ui.spinner(); }
            });
            ui.weak(tr("Choose where Spotify plays. Transferring keeps a paused song paused.", "Escolha onde o Spotify toca. A transferência mantém pausada uma música que estava em pausa."));
            let Some(devices) = self.browse.devices.as_ref() else { return };
            if devices.is_empty() {
                ui.label(tr("No devices found. Open Spotify on a phone, computer or speaker, then refresh.", "Nenhum aparelho encontrado. Abra o Spotify no celular, computador ou caixa de som e atualize."));
            }
            let ready = self.cooldown().is_none() && !self.browse.loading_devices && !self.browse.transferring && self.browse.queue_pending.is_none();
            let mut target = None;
            for d in devices {
                let name = if d.name.is_empty() { tr("Unnamed device", "Aparelho sem nome") } else { &d.name };
                let state = if d.is_active { tr("Active", "Ativo") } else if !d.transferable() { tr("Unavailable", "Indisponível") } else { tr("Transfer here", "Transferir para cá") };
                let text = format!("{name} · {state}");
                if d.is_active {
                    ui.strong(text);
                } else if !d.transferable() {
                    ui.weak(text);
                } else if ui.add_enabled(ready, egui::Button::new(text)).clicked() {
                    target = d.id.clone().map(|id| (id, name.to_string()));
                }
            }
            if let Some((id, name)) = target {
                self.browse.transferring = true;
                self.spawn(move |c| Job::Transferred(name, c.transfer_playback(&id)));
            }
        });
    }

    pub(super) fn browse_ui(
        &mut self,
        ui: &mut Ui,
        settings: &AppSettings,
        view: &View,
        compact_page: bool,
    ) -> Option<SpotifyAction> {
        let liked = *view == View::Liked;
        let ready = self.cooldown().is_none();
        if liked {
            // On a phone the source picker just above this row already names the view.
            if !compact_page {
                ui.heading(tr("Liked Songs", "Músicas Curtidas"));
            }
            ui.horizontal_wrapped(|ui| {
                if self.browse.liked.is_some() {
                    self.browse.ready_tabs.controls(ui);
                }
                // An all-unavailable first page can still have a next page.
                if let Some(offset) = self.browse.next_offset {
                    if ui
                        .add_enabled(
                            ready && !self.browse.busy,
                            egui::Button::new(tr("Load more", "Carregar mais")),
                        )
                        .clicked()
                    {
                        self.load_liked(offset);
                    }
                } else if self.browse.liked.is_none()
                    && !self.browse.busy
                    && ui
                        .add_enabled(
                            ready,
                            egui::Button::new(tr("Load songs", "Carregar músicas")),
                        )
                        .clicked()
                {
                    self.load_liked(0);
                }
            });
            if let Some(tracks) = &self.browse.liked {
                if self.browse.ready_tabs.enabled() {
                    self.browse.ready_tabs.status_ui(
                        ui,
                        tracks,
                        settings,
                        &self.library,
                        self.scanning,
                    );
                } else {
                    let n = tracks.len();
                    ui.weak(trf!(
                        "Saved tracks loaded: {n}",
                        "Músicas salvas carregadas: {n}"
                    ));
                }
            }
        } else {
            if !compact_page {
                ui.heading(tr("Search Spotify", "Buscar no Spotify"));
            }
            ui.horizontal_wrapped(|ui| {
                let before = self.browse.kind;
                ui.selectable_value(
                    &mut self.browse.kind,
                    SearchKind::Tracks,
                    tr("Tracks", "Músicas"),
                );
                ui.selectable_value(
                    &mut self.browse.kind,
                    SearchKind::Artists,
                    tr("Artists", "Artistas"),
                );
                if before != self.browse.kind {
                    self.browse.reset_results();
                }
                ui.weak(tr("Up to 10 results", "Até 10 resultados"));
            });
            ui.horizontal(|ui| {
                let hint = match self.browse.kind {
                    SearchKind::Tracks => tr("Track title or artist", "Nome da música ou artista"),
                    SearchKind::Artists => tr("Artist name", "Nome do artista"),
                };
                let label = ui.label(tr("Find:", "Buscar:"));
                let width = (ui.available_width() - 90.0).clamp(50.0, 360.0);
                let input = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.browse.query)
                            .hint_text(hint)
                            .char_limit(250)
                            .min_size(egui::vec2(0.0, ui.spacing().interact_size.y))
                            .vertical_align(egui::Align::Center)
                            .desired_width(width),
                    )
                    .labelled_by(label.id);
                let enter = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let enabled = ready && !self.browse.query.trim().is_empty();
                if ui
                    .add_enabled(enabled, egui::Button::new(tr("Search", "Buscar")))
                    .clicked()
                    || enabled && enter
                {
                    self.submit_search();
                }
            });
        }
        if self.browse.busy {
            ui.spinner();
        }
        let artists = !liked && self.browse.kind == SearchKind::Artists;
        let with_tabs = liked && self.browse.ready_tabs.enabled();
        if with_tabs && self.scanning {
            return None;
        }
        let len = if with_tabs {
            self.browse.ready_tabs.rows().len()
        } else if liked {
            self.browse.liked.as_ref()?.len()
        } else {
            let results = self.browse.results.as_ref()?;
            if artists {
                results.artists.len()
            } else {
                results.tracks.len()
            }
        };
        if !liked && let Some(query) = &self.browse.submitted {
            ui.weak(trf!("Results for “{query}”", "Resultados para “{query}”"));
        }
        if len == 0 {
            if with_tabs && (self.browse.ready_tabs.still_checking() || self.scanning) {
                return None;
            }
            ui.label(if with_tabs {
                tr("No loaded songs have a local tab. Load more songs or link a file from All songs.", "Nenhuma música carregada tem tab local. Carregue mais músicas ou associe um arquivo em Todas as músicas.")
            } else if liked {
                tr(
                    "No playable saved tracks on the loaded pages.",
                    "Nenhuma música salva disponível nas páginas carregadas.",
                )
            } else {
                tr(
                    "No matches. Try a different search.",
                    "Nenhum resultado. Tente outra busca.",
                )
            });
            return None;
        }
        // Virtualize even a very large Liked Songs library. Clone only the
        // visible rows so tab/transport actions can mutably borrow the panel.
        let narrow = ui.available_width() < 590.0;
        let height = if narrow {
            48.0 + ui.spacing().interact_size.y + ui.spacing().item_spacing.y
        } else {
            48.0
        };
        let mut action = None;
        egui::ScrollArea::vertical()
            .id_salt((
                "spotify_catalog",
                liked,
                with_tabs,
                self.browse.submitted.as_deref(),
            ))
            .auto_shrink([false, false])
            .max_height(ui.available_height().max(140.0))
            .show_rows(ui, height, len, |ui, range| {
                for i in range {
                    ui.push_id(i, |ui| {
                        ui.set_min_height(height);
                        if artists {
                            // A click on Songs submits a new search mid-frame.
                            if let Some(a) = self
                                .browse
                                .results
                                .as_ref()
                                .and_then(|r| r.artists.get(i))
                                .cloned()
                            {
                                self.artist_row(ui, &a, ready, narrow);
                            }
                        } else {
                            let row = with_tabs.then(|| &self.browse.ready_tabs.rows()[i]);
                            let index = row.map_or(i, |r| r.index);
                            let track = if liked {
                                self.browse.liked.as_ref()?.get(index)?
                            } else {
                                self.browse.results.as_ref()?.tracks.get(index)?
                            }
                            .clone();
                            // The worker already resolved this path. Don't score it again on the UI thread.
                            let path = row
                                .map(|r| r.path.clone())
                                .or_else(|| self.tab_for(&track, settings).map(|(p, _)| p));
                            if let Some(open) =
                                self.catalog_track_row(ui, &track, path, ready, narrow)
                            {
                                action = Some(open);
                            }
                        }
                        Some(())
                    });
                }
            });
        action
    }

    fn enqueue_button(&mut self, ui: &mut Ui, track: &Track, ready: bool) {
        let Some(id) = track
            .id
            .as_deref()
            .filter(|id| spotify::client::is_valid_id(id))
        else {
            return;
        };
        let pending = self.browse.queue_pending.as_deref();
        let adding = pending == Some(id);
        let recent = self
            .browse
            .queue_receipt
            .as_ref()
            .filter(|(added, _)| added == id)
            .map(|(_, at)| Duration::from_secs(2).saturating_sub(at.elapsed()))
            .unwrap_or_default();
        let confirmed = !recent.is_zero();
        if confirmed {
            ui.ctx().request_repaint_after(recent);
        }
        let label = if adding {
            tr("Sending…", "Enviando…")
        } else if confirmed {
            tr("Added", "Adicionada")
        } else {
            tr("+ Queue", "+ Fila")
        };
        let tip = tr(
            "Add to the Spotify queue without interrupting the current song",
            "Adicionar à fila do Spotify sem interromper a música atual",
        );
        let device_restricted = self
            .playback
            .as_ref()
            .and_then(|p| p.device.as_ref())
            .is_some_and(|d| d.is_restricted);
        let enabled = ready
            && !confirmed
            && !device_restricted
            && !self.browse.transferring
            && pending.is_none();
        if ui
            .add_enabled(enabled, egui::Button::new(label))
            .on_hover_text(tip)
            .on_disabled_hover_text(if confirmed {
                tr(
                    "This add was accepted. You can add another copy in a moment.",
                    "Esta adição foi aceita. Em instantes você pode adicionar outra cópia.",
                )
            } else if device_restricted {
                tr(
                    "This device is restricted. Choose another under Devices.",
                    "Este aparelho é restrito. Escolha outro em Aparelhos.",
                )
            } else {
                tr(
                    "Wait for the current Spotify request to finish.",
                    "Aguarde a conclusão do pedido ao Spotify.",
                )
            })
            .clicked()
        {
            let id = id.to_string();
            self.browse.queue_pending = Some(id.clone());
            let name = if track.name.trim().is_empty() {
                tr("Untitled", "Sem título").into()
            } else {
                track.name.clone()
            };
            self.spawn(move |c| {
                let result = c.enqueue_track(&id);
                Job::Enqueued(id, name, result)
            });
        }
    }

    pub(super) fn finish_enqueue(
        &mut self,
        id: String,
        name: String,
        result: Result<(), SpotifyError>,
    ) {
        self.browse.queue_pending = None;
        match result {
            Ok(()) => {
                self.browse.queue_receipt = Some((id, Instant::now()));
                self.set_message(
                    trf!(
                        "Added to the Spotify queue: {name}.",
                        "Adicionada à fila do Spotify: {name}."
                    ),
                    false,
                );
                // If the user switched here while the command was in flight,
                // refresh the list. Otherwise no network read is necessary.
                if self.view == Some(View::Queue) {
                    self.reload_view(View::Queue);
                }
            }
            Err(e) if e.is_no_active_device() => {
                self.set_message(tr("Not added: open Spotify on a device, or choose one under Devices, then try again.", "Não adicionada: abra o Spotify em um aparelho ou escolha um em Aparelhos e tente de novo."), true);
            }
            Err(
                e @ (SpotifyError::Http(_)
                | SpotifyError::Api {
                    status: 500..=599, ..
                }),
            ) => {
                self.set_message(trf!("Could not confirm the queue change. Check Up next before trying again. {e}", "Não foi possível confirmar a alteração. Confira a Fila atual antes de tentar de novo. {e}"), true);
            }
            Err(e) => self.handle_error(e),
        }
    }

    fn catalog_track_row(
        &mut self,
        ui: &mut Ui,
        track: &Track,
        local_path: Option<PathBuf>,
        ready: bool,
        narrow: bool,
    ) -> Option<SpotifyAction> {
        let mut action = None;
        let local_path_is_some = local_path.is_some();
        let buttons = |ui: &mut Ui| {
            if ui
                .add_enabled(
                    ready && !self.browse.transferring,
                    egui::Button::new(tr("Play", "Tocar")),
                )
                .on_hover_text(tr("Play on Spotify", "Tocar no Spotify"))
                .clicked()
            {
                // Some responses omit uri but include the catalog ID.
                if let Some(id) = &track.id {
                    let uri = format!("spotify:track:{id}");
                    self.command(move |c| c.play_track(None, &uri));
                }
            }
            self.enqueue_button(ui, track, ready);
            action = self.local_tab_button(ui, track, local_path);
            if narrow && local_path_is_some {
                ui.menu_button(tr("More", "Mais"), |ui| {
                    if ui.button(tr("Change", "Trocar")).clicked() {
                        self.choose_tab(track);
                        ui.close();
                    }
                    self.track_spotify_link(ui, track);
                });
            } else {
                if local_path_is_some && ui.button(tr("Change", "Trocar")).clicked() {
                    self.choose_tab(track);
                }
                self.track_spotify_link(ui, track);
            }
        };
        let details = format!(
            "{} · {}",
            track.artists_label(),
            format_ms(track.duration_ms)
        );
        catalog_row(
            ui,
            narrow,
            &track.name,
            &details,
            pick_image(&track.album.images, 48),
            buttons,
        );
        action
    }

    fn artist_row(&mut self, ui: &mut Ui, artist: &SearchArtist, ready: bool, narrow: bool) {
        catalog_row(
            ui,
            narrow,
            &artist.name,
            tr("Artist", "Artista"),
            pick_image(&artist.images, 48),
            |ui| {
                if ui
                    .add_enabled(
                        ready && !self.browse.transferring,
                        egui::Button::new(tr("Play", "Tocar")),
                    )
                    .on_hover_text(tr(
                        "Play this artist on Spotify",
                        "Tocar este artista no Spotify",
                    ))
                    .clicked()
                {
                    let id = artist.id.clone();
                    self.command(move |c| c.play_artist(&id));
                }
                if ui
                    .add_enabled(
                        ready && !artist.name.is_empty(),
                        egui::Button::new(tr("Find tracks", "Ver músicas")),
                    )
                    .clicked()
                {
                    self.browse.kind = SearchKind::Tracks;
                    self.browse.query = format!("artist:\"{}\"", artist.name.replace('"', " "));
                    self.submit_search();
                }
                spotify_link(
                    ui,
                    "artist",
                    &artist.id,
                    artist.external_urls.spotify.as_deref(),
                );
            },
        );
    }

    pub(super) fn track_spotify_link(&self, ui: &mut Ui, track: &Track) {
        if let Some(id) = &track.id {
            spotify_link(ui, "track", id, track.external_urls.spotify.as_deref());
        }
    }
}

fn spotify_link(ui: &mut Ui, kind: &str, id: &str, url: Option<&str>) {
    let fallback = format!("https://open.spotify.com/{kind}/{id}");
    let url = url
        .filter(|u| u.starts_with("https://open.spotify.com/"))
        .or_else(|| spotify::client::is_valid_id(id).then_some(fallback.as_str()));
    if let Some(url) = url {
        link(ui, tr("Open in Spotify", "Abrir no Spotify"), url);
    }
}

pub(super) fn catalog_row(
    ui: &mut Ui,
    narrow: bool,
    title: &str,
    detail: &str,
    image: Option<&str>,
    buttons: impl FnOnce(&mut Ui),
) {
    let meta = |ui: &mut Ui| {
        cover(ui, image, 36.0);
        ui.vertical(|ui| {
            let title = if title.is_empty() {
                tr("Untitled", "Sem título")
            } else {
                title
            };
            ui.add(egui::Label::new(RichText::new(title).strong()).truncate())
                .on_hover_text(title);
            ui.add(egui::Label::new(RichText::new(detail).weak()).truncate())
                .on_hover_text(detail);
        });
    };
    if narrow {
        ui.horizontal(meta);
        ui.horizontal_wrapped(buttons);
    } else {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 415.0).clamp(120.0, 440.0);
            ui.allocate_ui_with_layout(
                egui::vec2(width, 46.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    // allocate_ui alone is shrink-to-fit: a short track name
                    // would move every button left compared to the next row.
                    ui.set_min_width(width);
                    meta(ui);
                },
            );
            buttons(ui);
        });
    }
}
