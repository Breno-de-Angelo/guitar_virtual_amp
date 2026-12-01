//! "Spotify" page: connect a Spotify account, browse its playlists, start
//! a track on the user's Spotify app, and jump to the matching tab from the
//! user's own tab folder.
//!
//! Spotify keeps playing on the user's device (Spotify Connect); this page
//! is a remote control. The tab player isn't synchronized to it: the
//! Developer Policy forbids synchronizing Spotify recordings with visual
//! media and overlapping them with other audio, and the player API carries
//! those policies. See ROADMAP.md "Spotify & play-along" for the options.
//!
//! Besides the playlists, the page lists the queue (what's playing and the
//! next songs) and the recently played songs. They are the only way to reach
//! Daily Mixes and artist radios: the Web API doesn't give those playlists
//! to development-mode apps (see `crate::spotify::SCOPES`).
//!
//! "Transcribe all" hands the songs of the list shown that have no tab yet
//! to `transcribe_batch`.
//!
//! Every request runs on a worker thread and reports back through a
//! channel polled once per frame. Nothing from Spotify is written to disk
//! except the sign-in tokens and the user's own track-to-tab links.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam::channel::{Receiver, Sender, unbounded};
use eframe::egui::{self, Color32, RichText, Ui, Vec2};

use crate::frontend::style::{self, Palette};
use crate::frontend::ui::tone3000::remote_image;
use crate::frontend::ui::transcribe::repository_dir;
use crate::frontend::ui::transcribe_batch::BatchItem;
use crate::shared::i18n::tr;
use crate::shared::settings::{AppSettings, save_settings};
use crate::shared::tab::library::{LibraryIndex, clean_title, library_cache_path, read_tab_info, scan_library};
use crate::spotify::types::{User, pick_image};
use crate::spotify::{self, Context, PlaybackState, Playlist, SpotifyClient, SpotifyError, Track};
use crate::transcribe::youtube;
use crate::trf;

const SPOTIFY_GREEN: Color32 = Color32::from_rgb(30, 215, 96);
/// Playback state refresh while the page is open.
const PLAYBACK_POLL: Duration = Duration::from_secs(5);
/// Shorter refresh right after a play/pause/skip command.
const AFTER_COMMAND_POLL: Duration = Duration::from_millis(800);
const ROW_HEIGHT: f32 = 40.0;

/// What the page asks the app to do.
pub enum SpotifyAction {
    OpenTab(PathBuf),
    /// Open the transcription form for this track (the user picks the audio).
    Transcribe { title: String, artist: String, track_id: String, duration_secs: Option<f64> },
    /// Transcribe these songs one after another (`transcribe_batch`).
    TranscribeAll(Vec<BatchItem>),
}

fn transcribe_action(track: &Track) -> Option<SpotifyAction> {
    let item = batch_item(track)?;
    Some(SpotifyAction::Transcribe {
        title: item.title,
        artist: item.artist,
        track_id: item.spotify_track_id?,
        duration_secs: item.duration_secs,
    })
}

fn batch_item(track: &Track) -> Option<BatchItem> {
    Some(BatchItem {
        title: clean_title(&track.name),
        artist: track.artist_names().first().cloned().unwrap_or_default(),
        spotify_track_id: Some(track.id.clone()?),
        duration_secs: (track.duration_ms > 0).then(|| track.duration_ms as f64 / 1000.0),
    })
}

/// The list on the right of the page.
#[derive(Clone, Debug, PartialEq, Eq)]
enum View {
    Playlist(String),
    /// The song playing and the next ones.
    Queue,
    Recent,
}

/// A song of the list shown, with the URI of what it's played from.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    track: Track,
    context: Option<String>,
}

/// `spotify:<kind>:<id>` as a [`Context`].
fn context_of(uri: &str) -> Context {
    Context {
        kind: uri.split(':').nth(1).unwrap_or_default().to_string(),
        uri: uri.to_string(),
    }
}

/// The `n` artists with most songs among `entries` played from `uri`,
/// most first (ties in order of appearance): what a Daily Mix is about.
fn top_artists(entries: &[Entry], uri: &str, n: usize) -> Vec<String> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for entry in entries.iter().filter(|e| e.context.as_deref() == Some(uri)) {
        for name in entry.track.artist_names() {
            match counts.iter_mut().find(|(a, _)| *a == name) {
                Some((_, count)) => *count += 1,
                None => counts.push((name, 1)),
            }
        }
    }
    // Stable: ties keep their order.
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    counts.into_iter().take(n).map(|(name, _)| name).collect()
}

/// The entries to show: matching `filter` (title or artists) and, for the
/// recently played songs, played from `source` ("" = no context) and each
/// song once.
fn visible_entries(entries: &[Entry], view: &View, source: Option<&str>, filter: &str) -> Vec<Entry> {
    let filter = filter.to_lowercase();
    let recent = *view == View::Recent;
    let mut seen = HashSet::new();
    entries
        .iter()
        .filter(|e| !recent || source.is_none_or(|s| e.context.as_deref().unwrap_or("") == s))
        .filter(|e| !recent || seen.insert(e.track.id.clone()))
        .filter(|e| {
            filter.is_empty()
                || e.track.name.to_lowercase().contains(&filter)
                || e.track.artists_label().to_lowercase().contains(&filter)
        })
        .cloned()
        .collect()
}

enum Job {
    SignedIn(Result<(), SpotifyError>),
    User(Result<User, SpotifyError>),
    Playlists(Result<Vec<Playlist>, SpotifyError>),
    Tracks(View, Result<Vec<Entry>, SpotifyError>),
    ContextName(String, Result<String, SpotifyError>),
    Playback(Result<Option<Box<PlaybackState>>, SpotifyError>),
    Command(Result<(), SpotifyError>),
    Library(Vec<PathBuf>, LibraryIndex),
}

fn open_external(url: &str) {
    if let Err(e) = webbrowser::open(url) {
        log::warn!("could not open {url}: {e}");
    }
}

fn link(ui: &mut Ui, text: impl Into<egui::WidgetText>, url: &str) {
    if ui.link(text).on_hover_text(url).clicked() {
        open_external(url);
    }
}

/// The brand green reads on dark surfaces. Use neutral ink in daylight
/// rather than recoloring the brand or setting tiny green text on white.
fn spotify_ink(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode { SPOTIFY_GREEN } else { Palette::light().text }
}

fn format_ms(ms: u64) -> String {
    let secs = ms / 1000;
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// Web search for a tab of the song (the app doesn't fetch tabs itself).
fn tab_search_url(track: &Track) -> String {
    let query = format!(
        "{} {} guitar pro tab",
        track.artists_label(),
        clean_title(&track.name)
    );
    format!(
        "https://duckduckgo.com/?q={}",
        crate::tone3000::client::url_encode(&query)
    )
}

pub struct SpotifyPanel {
    client: Option<SpotifyClient>,
    tx: Sender<Job>,
    rx: Receiver<Job>,
    /// Authorize URL and cancel flag of a sign-in in progress.
    signing_in: Option<(String, Arc<AtomicBool>)>,
    user: Option<User>,
    playlists: Option<Vec<Playlist>>,
    loading_playlists: bool,
    view: Option<View>,
    tracks: Option<(View, Vec<Entry>)>,
    loading_tracks: bool,
    /// Recently played: only the songs played from this URI ("" = no
    /// context); `None` shows them all.
    recent_source: Option<String>,
    /// Names of the playlists and artists songs are played from, by URI
    /// (`None` while asked, or when Spotify doesn't give it).
    context_names: HashMap<String, Option<String>>,
    /// Whether yt-dlp is installed, checked once (for "Transcribe all").
    ytdlp: Option<bool>,
    /// "Transcribe all" waiting for the user to confirm.
    confirm_batch: bool,
    filter: String,
    playback: Option<PlaybackState>,
    /// When `playback` was received, to advance the progress bar locally.
    playback_at: Option<Instant>,
    next_poll: Option<Instant>,
    polling: bool,
    library: LibraryIndex,
    /// Folders the index was built from: the user's tab folder and the
    /// transcription repository.
    library_dirs: Vec<PathBuf>,
    scanning: bool,
    /// Library match per track ID (`None` = no match), cleared on rescan.
    match_cache: HashMap<String, Option<PathBuf>>,
    message: Option<(String, bool)>,
    started: bool,
}

impl Default for SpotifyPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl SpotifyPanel {
    pub fn new() -> Self {
        let client =
            spotify::client_id().map(|id| SpotifyClient::new(id, spotify::redirect_port()));
        let (tx, rx) = unbounded();
        Self {
            client,
            tx,
            rx,
            signing_in: None,
            user: None,
            playlists: None,
            loading_playlists: false,
            view: None,
            tracks: None,
            loading_tracks: false,
            recent_source: None,
            context_names: HashMap::new(),
            ytdlp: None,
            confirm_batch: false,
            filter: String::new(),
            playback: None,
            playback_at: None,
            next_poll: None,
            polling: false,
            library: LibraryIndex::default(),
            library_dirs: Vec::new(),
            scanning: false,
            match_cache: HashMap::new(),
            message: None,
            started: false,
        }
    }

    fn spawn(&self, job: impl FnOnce(SpotifyClient) -> Job + Send + 'static) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(job(client));
        });
    }

    fn set_message(&mut self, text: impl Into<String>, is_error: bool) {
        self.message = Some((text.into(), is_error));
    }

    fn handle_error(&mut self, error: SpotifyError) {
        if error == SpotifyError::NotSignedIn {
            // A request still in flight when the user disconnected.
            if !self.started {
                return;
            }
            self.forget_account();
            self.set_message(tr("Spotify session expired: connect again.", "Sessão do Spotify expirada: conecte de novo."), true);
        } else if error != SpotifyError::Cancelled {
            self.set_message(error.to_string(), true);
        }
    }

    /// Drops everything loaded from the account (the policy requires it
    /// on disconnect; nothing of it was written to disk).
    fn forget_account(&mut self) {
        self.user = None;
        self.playlists = None;
        self.tracks = None;
        self.view = None;
        self.recent_source = None;
        self.context_names.clear();
        self.confirm_batch = false;
        self.playback = None;
        self.started = false;
    }

    fn start_sign_in(&mut self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        match client.begin_sign_in() {
            Ok(pending) => {
                let cancel = Arc::new(AtomicBool::new(false));
                self.signing_in = Some((pending.url.clone(), cancel.clone()));
                open_external(&pending.url);
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(Job::SignedIn(pending.wait(&client, &cancel)));
                });
            }
            Err(e) => self.set_message(e.to_string(), true),
        }
    }

    fn load_account(&mut self) {
        self.started = true;
        self.loading_playlists = true;
        self.spawn(|c| Job::User(c.current_user()));
        self.spawn(|c| Job::Playlists(c.playlists()));
        self.request_playback(Duration::ZERO);
    }

    fn request_playback(&mut self, delay: Duration) {
        self.next_poll = Some(Instant::now() + delay);
    }

    fn poll_playback_if_due(&mut self) {
        let due = self.next_poll.is_some_and(|t| Instant::now() >= t);
        if !due || self.polling {
            return;
        }
        self.polling = true;
        self.next_poll = None;
        self.spawn(|c| Job::Playback(c.playback().map(|s| s.map(Box::new))));
    }

    fn command(
        &mut self,
        job: impl FnOnce(&SpotifyClient) -> Result<(), SpotifyError> + Send + 'static,
    ) {
        self.spawn(move |c| Job::Command(job(&c)));
    }

    fn open_view(&mut self, view: View) {
        self.view = Some(view.clone());
        self.tracks = None;
        self.recent_source = None;
        self.confirm_batch = false;
        self.reload_view(view);
    }

    /// Fetches the songs of `view` again (keeping the ones shown until
    /// they arrive).
    fn reload_view(&mut self, view: View) {
        let scoped = matches!(view, View::Queue | View::Recent);
        if scoped && self.client.as_ref().is_some_and(SpotifyClient::lacks_scopes) {
            self.loading_tracks = false;
            return;
        }
        self.loading_tracks = self.tracks.is_none();
        let playlist_uri = match &view {
            View::Playlist(id) => self
                .playlists
                .iter()
                .flatten()
                .find(|p| p.id == *id)
                .map(|p| p.uri.clone()),
            _ => None,
        };
        let queue_context = self
            .playback
            .as_ref()
            .and_then(|s| s.context.as_ref())
            .map(|c| c.uri.clone())
            .filter(|uri| !uri.is_empty());
        self.spawn(move |c| {
            let entries = |tracks: Vec<Track>, context: Option<String>| {
                tracks
                    .into_iter()
                    .map(|track| Entry { track, context: context.clone() })
                    .collect()
            };
            let result = match &view {
                View::Playlist(id) => c.playlist_tracks(id).map(|t| entries(t, playlist_uri)),
                View::Queue => c.queue().map(|t| entries(t, queue_context)),
                View::Recent => c.recently_played().map(|history| {
                    history
                        .into_iter()
                        .map(|h| Entry {
                            track: h.track,
                            context: h.context.map(|c| c.uri).filter(|uri| !uri.is_empty()),
                        })
                        .collect()
                }),
            };
            Job::Tracks(view, result)
        });
    }

    /// Asks for the names of the playlists and artists `entries` are played
    /// from, when not known yet.
    fn request_context_names(&mut self, entries: &[Entry]) {
        let uris: HashSet<String> = entries.iter().filter_map(|e| e.context.clone()).collect();
        for uri in uris {
            let own = self.playlists.iter().flatten().any(|p| p.uri == uri);
            let context = context_of(&uri);
            let Some(id) = context.id().map(str::to_string) else { continue };
            if own || self.context_names.contains_key(&uri) || !matches!(context.kind.as_str(), "playlist" | "artist") {
                continue;
            }
            self.context_names.insert(uri.clone(), None);
            self.spawn(move |c| {
                let name = c.context_name(&context.kind, &id);
                Job::ContextName(uri, name)
            });
        }
    }

    /// What `uri` (a context songs of `entries` are played from) is called.
    fn context_label(&self, uri: Option<&str>, entries: &[Entry]) -> String {
        let Some(uri) = uri.filter(|u| !u.is_empty()) else {
            return tr("single songs", "músicas avulsas").into();
        };
        if let Some(playlist) = self.playlists.iter().flatten().find(|p| p.uri == uri) {
            return playlist.name.clone();
        }
        let context = context_of(uri);
        if context.is_liked_songs() {
            return tr("Liked Songs", "Músicas Curtidas").into();
        }
        match (context.kind.as_str(), self.context_names.get(uri).cloned().flatten()) {
            ("artist", Some(name)) => trf!("{name} (artist)", "{name} (artista)"),
            (_, Some(name)) => name,
            ("album", None) => entries
                .iter()
                .find(|e| e.context.as_deref() == Some(uri))
                .map(|e| e.track.album.name.clone())
                .filter(|name| !name.is_empty())
                .map(|name| trf!("album {name}", "álbum {name}"))
                .unwrap_or_else(|| tr("an album", "um álbum").into()),
            ("artist", None) => tr("an artist", "um artista").into(),
            _ => {
                // Daily Mixes and radios: Spotify doesn't say their names.
                let artists = top_artists(entries, uri, 3);
                if artists.is_empty() {
                    tr("a Spotify mix or radio", "um mix ou rádio do Spotify").into()
                } else {
                    trf!("Spotify mix/radio: {}", "Mix/rádio do Spotify: {}", artists.join(", "))
                }
            }
        }
    }

    fn scan_library_dirs(&mut self, dirs: Vec<PathBuf>) {
        self.scanning = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let files: Vec<PathBuf> = dirs.iter().flat_map(|d| scan_library(d)).collect();
            let info = read_tab_info(&files, library_cache_path().as_deref());
            let _ = tx.send(Job::Library(dirs, LibraryIndex::with_info(files, info)));
        });
    }

    fn process_jobs(&mut self) {
        while let Ok(job) = self.rx.try_recv() {
            match job {
                Job::SignedIn(result) => {
                    self.signing_in = None;
                    match result {
                        Ok(()) => {
                            self.set_message(tr("Connected to Spotify.", "Conectado ao Spotify."), false);
                            self.load_account();
                        }
                        Err(e) => self.handle_error(e),
                    }
                }
                Job::User(Ok(user)) => self.user = Some(user),
                Job::User(Err(e)) => self.handle_error(e),
                Job::Playlists(result) => {
                    self.loading_playlists = false;
                    match result {
                        Ok(list) => self.playlists = Some(list),
                        Err(e) => self.handle_error(e),
                    }
                }
                Job::Tracks(view, result) => {
                    if self.view.as_ref() != Some(&view) {
                        continue;
                    }
                    self.loading_tracks = false;
                    match result {
                        Ok(entries) => {
                            self.request_context_names(&entries);
                            self.tracks = Some((view, entries));
                        }
                        Err(e) if e.is_missing_scope() => self.set_message(
                            tr(
                                "Spotify refused: the app lacks a permission. Connect again (Disconnect, then Connect).",
                                "O Spotify recusou: falta uma permissão ao app. Conecte de novo (Desconectar e depois Conectar).",
                            ),
                            true,
                        ),
                        Err(SpotifyError::Api { status: 403, .. }) if matches!(view, View::Playlist(_)) => self.set_message(
                            tr(
                                "Spotify only gives access to tracks of playlists you created or collaborate on.",
                                "O Spotify só libera as faixas de playlists que você criou ou em que colabora.",
                            ),
                            true,
                        ),
                        Err(e) => self.handle_error(e),
                    }
                }
                Job::ContextName(uri, result) => {
                    if let Ok(name) = result {
                        self.context_names.insert(uri, Some(name));
                    }
                }
                Job::Playback(result) => {
                    self.polling = false;
                    match result {
                        Ok(state) => {
                            let playing = |s: &Option<PlaybackState>| {
                                s.as_ref().and_then(|s| s.item.as_ref()).and_then(|t| t.id.clone())
                            };
                            let before = playing(&self.playback);
                            self.playback = state.map(|s| *s);
                            self.playback_at = Some(Instant::now());
                            // The queue moves on with each song.
                            if self.view == Some(View::Queue) && playing(&self.playback) != before {
                                self.reload_view(View::Queue);
                            }
                        }
                        Err(e) => self.handle_error(e),
                    }
                    self.request_playback(PLAYBACK_POLL);
                }
                Job::Command(result) => {
                    if let Err(e) = result {
                        self.handle_error(e);
                    }
                    self.request_playback(AFTER_COMMAND_POLL);
                }
                Job::Library(dirs, index) => {
                    self.scanning = false;
                    if self.library_dirs == dirs {
                        self.library = index;
                        self.match_cache.clear();
                    }
                }
            }
        }
    }

    /// The tab for `track`: the user's manual link first, then the best
    /// library match by file name.
    fn tab_for(&mut self, track: &Track, settings: &AppSettings) -> Option<(PathBuf, bool)> {
        let id = track.id.as_deref()?;
        if let Some(path) = settings.spotify_tab_links.get(id) {
            return Some((path.clone(), true));
        }
        let library = &self.library;
        self.match_cache
            .entry(id.to_string())
            .or_insert_with(|| {
                library
                    .best_match(&track.name, &track.artist_names())
                    .cloned()
            })
            .clone()
            .map(|p| (p, false))
    }

    pub fn ui(&mut self, ui: &mut Ui, settings: &mut AppSettings) -> Option<SpotifyAction> {
        self.process_jobs();
        let mut action = None;

        ui.label(RichText::new("Spotify").size(style::text::HEADING + 2.0).strong().color(spotify_ink(ui)));
        ui.label(tr("Play songs from your playlists and open their tabs.", "Toque músicas das suas playlists e abra a tab correspondente."));
        if let Some((text, is_error)) = &self.message {
            let color = if *is_error {
                ui.visuals().error_fg_color
            } else {
                ui.visuals().weak_text_color()
            };
            ui.colored_label(color, text);
        }

        let Some(client) = self.client.clone() else {
            not_configured_ui(ui);
            return None;
        };
        if !client.is_signed_in() {
            self.forget_account();
            let p = Palette::of(ui.ctx());
            ui.add_space(style::space::S);
            style::card_frame(&p).show(ui, |ui| {
                ui.set_width(ui.available_width().min(520.0));
                self.signed_out_ui(ui);
            });
            return None;
        }
        if !self.started {
            self.load_account();
        }
        let wanted: Vec<PathBuf> = settings.tab_library_dir.iter().cloned().chain(repository_dir(settings)).collect();
        if wanted != self.library_dirs {
            self.library_dirs = wanted.clone();
            self.library = LibraryIndex::default();
            self.match_cache.clear();
            self.scan_library_dirs(wanted);
        }
        self.poll_playback_if_due();

        self.account_row(ui, &client);
        self.library_row(ui, settings);
        ui.separator();
        if let Some(a) = self.now_playing(ui, settings) {
            action = Some(a);
        }
        ui.separator();

        if let Some(a) = self.library_browser(ui, settings) { action = Some(a); }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tr("Data, artwork and playback provided by", "Dados, capas e reprodução fornecidos pelo")).small().weak());
            link(ui, RichText::new("Spotify").small().color(spotify_ink(ui)), "https://www.spotify.com");
        });
        action
    }

    fn library_browser(&mut self, ui: &mut Ui, settings: &mut AppSettings) -> Option<SpotifyAction> {
        let mut action = None;
        let available = (ui.available_height() - 24.0).max(160.0);
        if ui.available_width() < 820.0 {
            let width = ui.available_width().min(320.0);
            ui.menu_button(tr("Choose playlist or source", "Escolher playlist ou origem"), |ui| {
                ui.set_width(width - 2.0 * style::space::M);
                ui.set_max_height(available.min(360.0));
                self.playlists_ui(ui);
            });
            if let Some(a) = self.tracks_ui(ui, settings) { action = Some(a); }
        } else {
            ui.horizontal_top(|ui| {
                let list_width = (ui.available_width() * 0.3).clamp(160.0, 320.0);
                ui.allocate_ui_with_layout(egui::vec2(list_width, available), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_width(list_width);
                    ui.set_min_height(available);
                    self.playlists_ui(ui);
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.set_min_height(available);
                    if let Some(a) = self.tracks_ui(ui, settings) { action = Some(a); }
                });
            });
        }
        action
    }

    /// The wait for the browser during a sign-in; false when none is going on.
    fn signing_in_ui(&mut self, ui: &mut Ui) -> bool {
        let Some((url, cancel)) = &self.signing_in else {
            return false;
        };
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tr(
                "Waiting for authorization in the browser...",
                "Aguardando a autorização no navegador...",
            ));
        });
        let url = url.clone();
        ui.horizontal(|ui| {
            link(ui, tr("Open the sign-in page again", "Abrir a página de login de novo"), &url);
            if ui.button(tr("Cancel", "Cancelar")).clicked() {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        true
    }

    /// For a session from before the queue and recently played songs: what
    /// they need, and a button to connect again.
    fn reconnect_ui(&mut self, ui: &mut Ui) {
        ui.label(RichText::new(tr("Permissions missing", "Faltam permissões")).strong());
        ui.label(tr(
            "To list the queue and the recently played songs (the way to reach Daily Mixes and artist radios), \
             the app needs two more Spotify permissions: see what's playing and what you played recently. \
             Connect again to grant them.",
            "Para listar a fila e as tocadas recentemente (o jeito de chegar aos Daily Mix e às rádios de artista), \
             o app precisa de mais duas permissões do Spotify: ver o que está tocando e o que você ouviu \
             recentemente. Conecte de novo para concedê-las.",
        ));
        if !self.signing_in_ui(ui)
            && ui
                .button(RichText::new(tr("Connect to Spotify again", "Conectar de novo com o Spotify")).strong())
                .clicked()
        {
            self.start_sign_in();
        }
    }

    fn signed_out_ui(&mut self, ui: &mut Ui) {
        let p = Palette::of(ui.ctx());
        if self.signing_in_ui(ui) {
            return;
        }
        style::section_title(ui, tr("Connect your account", "Conecte sua conta"));
        ui.label(tr(
            "Playback stays on your Spotify device. To play music, open Spotify on a phone, computer or speaker with a Premium account.",
            "A reprodução fica no seu dispositivo Spotify. Para tocar música, abra o Spotify em um celular, computador ou caixa de som com uma conta Premium.",
        ));
        ui.add_space(style::space::XS);
        ui.label(RichText::new(tr(
            "Your browser will ask for permission to read playlists and listening history, and to see and control playback.",
            "O navegador pedirá permissão para ler suas playlists e seu histórico, ver o que está tocando e controlar a reprodução.",
        )).color(p.text_dim));
        ui.add_space(style::space::S);
        let connect = ui.add(style::primary_button(tr("Connect to Spotify", "Conectar com o Spotify"), &p));
        style::focus_ring(ui, &connect, p.on_accent);
        if connect.clicked() { self.start_sign_in(); }
    }

    fn account_row(&mut self, ui: &mut Ui, client: &SpotifyClient) {
        ui.horizontal_wrapped(|ui| {
            let name = self
                .user
                .as_ref()
                .map(|u| u.display_name.clone().unwrap_or_else(|| u.id.clone()))
                .unwrap_or_else(|| "...".into());
            ui.label(trf!("Connected as {name}", "Conectado como {name}"));
            if ui.button(tr("🔄 Refresh", "🔄 Atualizar")).clicked() {
                self.load_account();
                if let Some(view) = self.view.clone() {
                    self.reload_view(view);
                }
            }
            if ui
                .button(tr("Disconnect", "Desconectar"))
                .on_hover_text(tr(
                    "Deletes the session from this computer. To revoke access for good: spotify.com/account/apps",
                    "Apaga a sessão deste computador. Para revogar o acesso de vez: spotify.com/account/apps",
                ))
                .clicked()
            {
                client.sign_out();
                self.forget_account();
                self.set_message(tr("Disconnected from Spotify.", "Desconectado do Spotify."), false);
            }
        });
    }

    fn library_row(&mut self, ui: &mut Ui, settings: &mut AppSettings) {
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Tab folder:", "Pasta de tabs:"));
            match &settings.tab_library_dir {
                Some(dir) => {
                    ui.monospace(dir.display().to_string());
                }
                None => {
                    ui.label(RichText::new(tr(
                        "none (tabs are found by file name, e.g. \"Artist - Song.gp5\")",
                        "nenhuma (as tabs são procuradas pelo nome do arquivo, ex.: \"Artista - Música.gp5\")",
                    )).weak());
                }
            }
            if self.scanning {
                ui.spinner();
            } else {
                ui.label(RichText::new(trf!(
                    "{} tabs (folder + transcribed by the app)",
                    "{} tabs (pasta + transcritas pelo app)",
                    self.library.len()
                )).weak());
            }
            #[cfg(not(target_os = "android"))]
            if ui.button(tr("📂 Choose folder...", "📂 Escolher pasta...")).clicked()
                && let Some(dir) = rfd::FileDialog::new().pick_folder()
            {
                settings.tab_library_dir = Some(dir);
                save_settings(settings);
            }
            if !self.scanning && ui.button(tr("Rescan", "Reescanear"))
                .on_hover_text(tr("Includes the tabs transcribed by the app", "Inclui as tabs transcritas pelo app")).clicked() {
                self.scan_library_dirs(self.library_dirs.clone());
            }
        });
    }

    fn now_playing(&mut self, ui: &mut Ui, settings: &AppSettings) -> Option<SpotifyAction> {
        let mut action = None;
        let Some(state) = self.playback.clone() else {
            ui.label(RichText::new(tr("Nothing playing on Spotify right now.", "Nada tocando no Spotify agora.")).weak());
            return None;
        };
        let Some(track) = state.item.clone().filter(|t| t.kind == "track") else {
            ui.label(
                RichText::new(tr(
                    "Playing something that isn't a song (ad or podcast).",
                    "Tocando algo que não é uma música (anúncio ou podcast).",
                )).weak(),
            );
            return None;
        };
        ui.horizontal(|ui| {
            if let Some(url) = pick_image(&track.album.images, 64) {
                remote_image(ui, url, Vec2::splat(64.0));
            }
            ui.vertical(|ui| {
                ui.label(RichText::new(&track.name).strong());
                ui.label(format!("{} · {}", track.artists_label(), track.album.name));
                ui.horizontal(|ui| {
                    if ui.button("⏮").on_hover_text(tr("Previous", "Anterior")).clicked() {
                        self.command(|c| c.previous());
                    }
                    let playing = state.is_playing;
                    if ui.button(if playing { "⏸" } else { "▶" }).clicked() {
                        if playing {
                            self.command(|c| c.pause());
                        } else {
                            self.command(|c| c.resume());
                        }
                    }
                    if ui.button("⏭").on_hover_text(tr("Next", "Próxima")).clicked() {
                        self.command(|c| c.next());
                    }
                    let elapsed = if state.is_playing {
                        self.playback_at
                            .map(|t| t.elapsed().as_millis() as u64)
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    let progress =
                        (state.progress_ms.unwrap_or(0) + elapsed).min(track.duration_ms);
                    ui.monospace(format!(
                        "{} / {}",
                        format_ms(progress),
                        format_ms(track.duration_ms)
                    ));
                    if let Some(device) = &state.device {
                        ui.label(RichText::new(trf!("on {}", "em {}", device.name)).weak());
                    }
                    if let Some(url) = &track.external_urls.spotify {
                        link(ui, tr("Open in Spotify", "Abrir no Spotify"), url);
                    }
                });
            });
            ui.separator();
            if let Some((path, _)) = self.tab_for(&track, settings) {
                if ui
                    .button(RichText::new(tr("🎼 Open this song's tab", "🎼 Abrir tab desta música")).strong())
                    .on_hover_text(path.display().to_string())
                    .clicked()
                {
                    action = Some(SpotifyAction::OpenTab(path));
                }
            } else {
                if ui
                    .button(tr("⚡ Transcribe", "⚡ Transcrever"))
                    .on_hover_text(tr(
                        "Makes the tab from an audio file of this song that you have",
                        "Gera a tab a partir de um arquivo de áudio desta música que você tenha",
                    ))
                    .clicked()
                {
                    action = transcribe_action(&track);
                }
                link(ui, tr("🔎 Search the web for a tab", "🔎 Procurar tab na web"), &tab_search_url(&track));
            }
        });
        action
    }

    fn playlists_ui(&mut self, ui: &mut Ui) {
        let special = [
            (
                View::Queue,
                tr("▶ Up next", "▶ Fila atual"),
                tr(
                    "The song playing on Spotify and the next ones. Daily Mixes and artist radios aren't among \
                     the playlists (Spotify doesn't give them to apps): start one on Spotify and open this.",
                    "A música tocando no Spotify e as próximas. Daily Mix e rádios de artista não aparecem entre \
                     as playlists (o Spotify não os libera para apps): comece um no Spotify e abra esta.",
                ),
            ),
            (
                View::Recent,
                tr("🕘 Recently played", "🕘 Tocadas recentemente"),
                tr(
                    "The last 50 songs played, by where they were played from (Daily Mix, radio, playlist...).",
                    "As últimas 50 músicas tocadas, por origem (Daily Mix, rádio, playlist...).",
                ),
            ),
        ];
        for (view, label, tip) in special {
            let selected = self.view.as_ref() == Some(&view);
            if ui.add(egui::Button::selectable(selected, label)).on_hover_text(tip).clicked() {
                self.open_view(view);
            }
        }
        ui.separator();
        ui.label(RichText::new("Playlists").strong());
        if self.loading_playlists {
            ui.spinner();
            return;
        }
        let Some(playlists) = self.playlists.clone() else {
            return;
        };
        if playlists.is_empty() {
            ui.label(RichText::new(tr("No playlists.", "Nenhuma playlist.")).weak());
            return;
        }
        let user_id = self.user.as_ref().map(|u| u.id.clone()).unwrap_or_default();
        egui::ScrollArea::vertical().id_salt("spotify_playlists").auto_shrink([false, false]).show(ui, |ui| {
            for playlist in &playlists {
                let readable = user_id.is_empty() || playlist.tracks_readable_by(&user_id);
                let view = View::Playlist(playlist.id.clone());
                let selected = self.view.as_ref() == Some(&view);
                let count = playlist.track_count().map(|n| format!(" ({n})")).unwrap_or_default();
                let text = RichText::new(format!("{}{count}", playlist.name));
                let text = if readable { text } else { text.weak() };
                let response = ui.add_enabled(readable, egui::Button::selectable(selected, text));
                let response = if readable {
                    response
                } else {
                    response.on_disabled_hover_text(
                        tr(
                                "Spotify only gives access to tracks of playlists you created or collaborate on.",
                                "O Spotify só libera as faixas de playlists que você criou ou em que colabora.",
                            ),
                    )
                };
                if response.clicked() {
                    self.open_view(view);
                }
            }
        });
    }

    /// The header of the list: name, source and filter.
    fn tracks_header(&mut self, ui: &mut Ui, view: &View, entries: &[Entry]) {
        ui.horizontal_wrapped(|ui| {
            match view {
                View::Playlist(id) => {
                    let playlist = self.playlists.iter().flatten().find(|p| p.id == *id).cloned();
                    if let Some(p) = playlist {
                        if let Some(url) = pick_image(&p.images, 40) {
                            remote_image(ui, url, Vec2::splat(28.0));
                        }
                        ui.label(RichText::new(&p.name).strong());
                        if let Some(url) = &p.external_urls.spotify {
                            link(ui, tr("Open in Spotify", "Abrir no Spotify"), url);
                        }
                    }
                }
                View::Queue => {
                    ui.label(RichText::new(tr("Up next", "Fila atual")).strong());
                    if let Some(first) = entries.first() {
                        let source = self.context_label(first.context.as_deref(), entries);
                        ui.label(RichText::new(trf!("playing from {source}", "tocando de {source}")).weak());
                    }
                }
                View::Recent => {
                    ui.label(RichText::new(tr("Recently played", "Tocadas recentemente")).strong());
                    self.recent_source_ui(ui, entries);
                }
            }
            if matches!(view, View::Queue | View::Recent)
                && !self.loading_tracks
                && ui.small_button("🔄").on_hover_text(tr("Refresh", "Atualizar")).clicked()
            {
                self.reload_view(view.clone());
            }
            ui.separator();
            ui.label(tr("Filter:", "Filtrar:"));
            ui.add(egui::TextEdit::singleline(&mut self.filter).desired_width(160.0));
        });
    }

    /// Recently played: which source to show (all, or one Daily Mix,
    /// radio, playlist...).
    fn recent_source_ui(&mut self, ui: &mut Ui, entries: &[Entry]) {
        // (source, label, songs), in order of the most recent play.
        let mut sources: Vec<(String, String, usize)> = Vec::new();
        let mut seen = HashSet::new();
        for entry in entries {
            let key = entry.context.clone().unwrap_or_default();
            if !seen.insert((key.clone(), entry.track.id.clone())) {
                continue;
            }
            match sources.iter_mut().find(|(k, _, _)| *k == key) {
                Some((_, _, count)) => *count += 1,
                None => {
                    let label = self.context_label(Some(&key), entries);
                    sources.push((key, label, 1));
                }
            }
        }
        let all = trf!("all sources ({})", "todas as origens ({})", visible_entries(entries, &View::Recent, None, "").len());
        let selected = match &self.recent_source {
            Some(key) => sources
                .iter()
                .find(|(k, _, _)| k == key)
                .map(|(_, label, n)| format!("{label} ({n})"))
                .unwrap_or_else(|| all.clone()),
            None => all.clone(),
        };
        let before = self.recent_source.clone();
        egui::ComboBox::from_id_salt("spotify_recent_source")
            .selected_text(selected)
            .width(260.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.recent_source, None, all);
                for (key, label, n) in sources {
                    ui.selectable_value(&mut self.recent_source, Some(key), format!("{label} ({n})"));
                }
            });
        if self.recent_source != before {
            self.confirm_batch = false;
        }
    }

    /// "Transcribe all" for the songs of `visible` without a tab, with its
    /// confirmation.
    fn batch_row(&mut self, ui: &mut Ui, visible: &[Entry], settings: &AppSettings) -> Option<SpotifyAction> {
        let mut seen = HashSet::new();
        let mut pending: Vec<&Track> = Vec::new();
        for entry in visible {
            let track = &entry.track;
            if track.id.is_some() && seen.insert(track.id.clone()) && self.tab_for(track, settings).is_none() {
                pending.push(track);
            }
        }
        let ytdlp = *self.ytdlp.get_or_insert_with(|| youtube::find_ytdlp().is_some());
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            if self.confirm_batch && !pending.is_empty() {
                ui.label(
                    RichText::new(trf!(
                        "Transcribe the {} songs without a tab?",
                        "Transcrever as {} músicas sem tab?",
                        pending.len()
                    ))
                    .strong(),
                );
                if ui.button(RichText::new(tr("Start", "Começar")).strong()).clicked() {
                    action = Some(SpotifyAction::TranscribeAll(pending.iter().filter_map(|t| batch_item(t)).collect()));
                    self.confirm_batch = false;
                }
                if ui.button(tr("Cancel", "Cancelar")).clicked() {
                    self.confirm_batch = false;
                }
                return;
            }
            self.confirm_batch = false;
            let button = ui
                .add_enabled(
                    ytdlp && !pending.is_empty(),
                    egui::Button::new(trf!("⚡ Transcribe all ({})", "⚡ Transcrever todas ({})", pending.len())),
                )
                .on_hover_text(tr(
                    "Transcribes, one after another, the songs of this list that have no tab yet",
                    "Transcreve, uma depois da outra, as músicas desta lista que ainda não têm tab",
                ))
                .on_disabled_hover_text(if ytdlp {
                    tr("Every song in this list already has a tab.", "Todas as músicas desta lista já têm tab.")
                } else {
                    tr(
                        "Transcribing from YouTube needs yt-dlp: run scripts/install_ytdlp.sh",
                        "Transcrever do YouTube precisa do yt-dlp: rode scripts/install_ytdlp.sh",
                    )
                });
            if button.clicked() {
                self.confirm_batch = true;
            }
        });
        if self.confirm_batch {
            ui.label(
                RichText::new(tr(
                    "For each song, the app searches YouTube and transcribes the most likely video with the \
                     transcription form's options, one at a time (a few minutes each). Songs whose video is \
                     longer or shorter than on Spotify are skipped and listed at the end, to be picked by hand. \
                     YouTube's terms only allow downloading with permission from YouTube and the rights \
                     holders: use it for personal study.",
                    "Para cada música, o app busca no YouTube e transcreve o vídeo mais provável com as opções \
                     do formulário de transcrição, uma de cada vez (alguns minutos cada). As músicas cujo vídeo \
                     é mais longo ou mais curto que no Spotify são puladas e listadas no fim, para escolher à \
                     mão. Os termos do YouTube só permitem baixar com autorização dele e dos donos dos \
                     direitos: use para estudo pessoal.",
                ))
                .small()
                .weak(),
            );
        }
        action
    }

    fn tracks_ui(
        &mut self,
        ui: &mut Ui,
        settings: &mut AppSettings,
    ) -> Option<SpotifyAction> {
        let mut action = None;
        let Some(view) = self.view.clone() else {
            ui.label(RichText::new(tr("Choose a playlist.", "Escolha uma playlist.")).weak());
            return None;
        };
        if matches!(view, View::Queue | View::Recent) && self.client.as_ref().is_some_and(SpotifyClient::lacks_scopes) {
            self.reconnect_ui(ui);
            return None;
        }
        let entries: Vec<Entry> = self
            .tracks
            .as_ref()
            .filter(|(v, _)| *v == view)
            .map(|(_, entries)| entries.clone())
            .unwrap_or_default();
        self.tracks_header(ui, &view, &entries);
        if self.loading_tracks {
            ui.spinner();
            return None;
        }
        self.tracks.as_ref()?;
        let visible = visible_entries(&entries, &view, self.recent_source.as_deref(), &self.filter);
        if visible.is_empty() {
            let text = match view {
                View::Queue if self.filter.is_empty() => tr(
                    "Nothing playing. Start a Daily Mix, an artist radio or any playlist on Spotify: \
                     its next songs show up here.",
                    "Nada tocando. Comece um Daily Mix, uma rádio de artista ou qualquer playlist no Spotify: \
                     as próximas músicas aparecem aqui.",
                ),
                _ => tr("No songs.", "Nenhuma música."),
            };
            ui.label(RichText::new(text).weak());
            return None;
        }
        if let Some(a) = self.batch_row(ui, &visible, settings) {
            action = Some(a);
        }
        // With every source shown, each recently played song says where it
        // was played from.
        let sources: HashMap<String, String> = if view == View::Recent && self.recent_source.is_none() {
            visible
                .iter()
                .filter_map(|e| e.context.clone())
                .collect::<HashSet<_>>()
                .into_iter()
                .map(|uri| {
                    let label = self.context_label(Some(&uri), &entries);
                    (uri, label)
                })
                .collect()
        } else {
            HashMap::new()
        };
        let playing_id = self
            .playback
            .as_ref()
            .and_then(|s| s.item.as_ref())
            .and_then(|t| t.id.clone());
        egui::ScrollArea::vertical()
            .id_salt("spotify_tracks")
            .auto_shrink([false, false])
            .max_height((ui.available_height() - 8.0).max(120.0))
            .show_rows(ui, ROW_HEIGHT, visible.len(), |ui, range| {
                for entry in &visible[range] {
                    let track = &entry.track;
                    ui.horizontal(|ui| {
                        ui.set_height(ROW_HEIGHT - 4.0);
                        if ui.button("▶").on_hover_text(tr("Play on Spotify", "Tocar no Spotify")).clicked() {
                            let context = entry.context.clone();
                            let uri = track.uri.clone();
                            self.command(move |c| c.play_track(context.as_deref(), &uri));
                        }
                        if let Some(url) = pick_image(&track.album.images, 40) {
                            remote_image(ui, url, Vec2::splat(32.0));
                        }
                        let current = playing_id.is_some() && playing_id == track.id;
                        let title = if current {
                            let state = if self.playback.as_ref().is_some_and(|s| s.is_playing) {
                                tr("Now playing", "Tocando agora")
                            } else { tr("Paused", "Em pausa") };
                            RichText::new(format!("{state} · {}", track.name)).strong().color(spotify_ink(ui))
                        } else {
                            RichText::new(&track.name).strong()
                        };
                        let mut details = format!("{} · {}", track.artists_label(), format_ms(track.duration_ms));
                        if let Some(source) = entry.context.as_ref().and_then(|uri| sources.get(uri)) {
                            details.push_str(&format!(" · {source}"));
                        }
                        ui.vertical(|ui| {
                            ui.label(title);
                            ui.label(RichText::new(details).small().weak());
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if let Some(a) = self.track_tab_controls(ui, track, settings) {
                                action = Some(a);
                            }
                        });
                    });
                }
            });
        action
    }

    /// Right-aligned tab controls of a track row (laid out right to left).
    fn track_tab_controls(
        &mut self,
        ui: &mut Ui,
        track: &Track,
        settings: &mut AppSettings,
    ) -> Option<SpotifyAction> {
        let mut action = None;
        if let Some(url) = &track.external_urls.spotify {
            link(ui, "↗", url);
        }
        let id = track.id.clone()?;
        let found = self.tab_for(track, settings);
        #[cfg(not(target_os = "android"))]
        {
            let label = if found.is_some() {
                tr("Change tab...", "Trocar tab...")
            } else {
                tr("Link tab...", "Associar tab...")
            };
            if ui
                .small_button(label)
                .on_hover_text(tr("Choose this song's Guitar Pro file", "Escolher o arquivo Guitar Pro desta música"))
                .clicked()
            {
                let mut dialog = rfd::FileDialog::new().add_filter(
                    "Guitar Pro",
                    crate::shared::tab::import::SUPPORTED_EXTENSIONS,
                );
                if let Some(dir) = &settings.tab_library_dir {
                    dialog = dialog.set_directory(dir);
                }
                if let Some(path) = dialog.pick_file() {
                    settings.spotify_tab_links.insert(id.clone(), path);
                    save_settings(settings);
                }
            }
        }
        match found {
            Some((path, manual)) => {
                if manual
                    && ui
                        .small_button("✖")
                        .on_hover_text(tr("Remove the manual link", "Remover a associação manual"))
                        .clicked()
                {
                    settings.spotify_tab_links.remove(&id);
                    save_settings(settings);
                }
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if ui
                    .button(tr("🎼 Open tab", "🎼 Abrir tab"))
                    .on_hover_text(format!(
                        "{name}{}",
                        if manual {
                            tr(" (linked by you)", " (associada por você)")
                        } else {
                            tr(" (by file name)", " (pelo nome do arquivo)")
                        }
                    ))
                    .clicked()
                {
                    action = Some(SpotifyAction::OpenTab(path));
                }
            }
            None => {
                link(ui, "🔎", &tab_search_url(track));
                if ui
                    .small_button(tr("⚡ Transcribe", "⚡ Transcrever"))
                    .on_hover_text(tr(
                        "Makes the tab from an audio file of this song that you have",
                        "Gera a tab a partir de um arquivo de áudio desta música que você tenha",
                    ))
                    .clicked()
                {
                    action = transcribe_action(track);
                }
            }
        }
        action
    }
}

fn not_configured_ui(ui: &mut Ui) {
    ui.add_space(8.0);
    ui.label(
        RichText::new(tr(
            "Spotify integration isn't configured in this build.",
            "A integração com o Spotify não está configurada nesta compilação.",
        )).strong(),
    );
    ui.label(tr("To enable it:", "Para ativar:"));
    ui.label(trf!(
        "1. Create an app at {} (check \"Web API\").",
        "1. Crie um app em {} (marque \"Web API\").",
        spotify::DASHBOARD_URL
    ));
    ui.label(trf!(
        "2. Under Redirect URIs, add exactly: {}",
        "2. Em Redirect URIs, adicione exatamente: {}",
        spotify::redirect_uri(spotify::redirect_port())
    ));
    ui.label(tr(
        "3. Copy the Client ID into the SPOTIFY_CLIENT_ID environment variable (or into [env] in .cargo/config.toml) and restart the app.",
        "3. Copie o Client ID para a variável de ambiente SPOTIFY_CLIENT_ID (ou para [env] em .cargo/config.toml) e reinicie o app.",
    ));
    ui.label(RichText::new(tr(
        "Don't use the Client Secret: the app uses PKCE and doesn't need it. Apps in development mode \
         require the owner to have Premium and accept up to 5 users registered in the dashboard.",
        "Não use o Client Secret: o app usa PKCE e não precisa dele. Apps em modo de desenvolvimento \
         exigem que o dono tenha Premium e aceitam até 5 usuários cadastrados no painel.",
    )).weak());
    link(
        ui,
        tr("Open the Spotify developer dashboard", "Abrir o painel de desenvolvedor do Spotify"),
        spotify::DASHBOARD_URL,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_browser_stacks_destinations_or_gives_tracks_the_phone_width() {
        use crate::frontend::ui::tab_start::row_test::{frame, text_rect};
        let mut page = SpotifyPanel::new();
        let mut settings = AppSettings::default();
        // Draw the actual browser with no account, network, artwork or tracks.
        for width in [374.0, 600.0, 1160.0] {
            let ctx = egui::Context::default();
            let out = frame(&ctx, width, vec![], |ui| { page.library_browser(ui, &mut settings); });
            let tracks = text_rect(&out, "Choose a playlist.");
            if width < 820.0 {
                let chooser = text_rect(&out, "Choose playlist or source");
                assert!(chooser.bottom() < tracks.top());
                assert!(tracks.left() < 32.0, "track pane must start at the page edge");
            } else {
                let queue = text_rect(&out, "▶ Up next");
                let recent = text_rect(&out, "🕘 Recently played");
                assert!(recent.top() > queue.bottom());
                assert!(text_rect(&out, "Playlists").top() > recent.bottom());
                assert!(tracks.left() > recent.right());
            }
        }
    }
    use crate::spotify::types::Artist;

    #[test]
    fn daylight_track_rows_name_the_current_song_without_color() {
        use crate::frontend::ui::tab_start::row_test::{frame, text_rect};
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::light());
        let mut page = SpotifyPanel::new();
        page.client = None;
        let current = entry("A", &["Demo"], None);
        page.view = Some(View::Queue);
        page.tracks = Some((View::Queue, vec![current.clone(), entry("B", &["Demo"], None)]));
        for (playing, expected) in [(true, "Now playing · Song A"), (false, "Paused · Song A")] {
            page.playback = Some(PlaybackState { is_playing: playing, item: Some(current.track.clone()), ..Default::default() });
            let out = frame(&ctx, 1160.0, vec![], |ui| { page.tracks_ui(ui, &mut AppSettings::default()); });
            text_rect(&out, expected);
            text_rect(&out, "Song B");
        }
    }

    fn render(panel: &mut SpotifyPanel, settings: &mut AppSettings) {
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                panel.ui(ui, settings);
            });
        });
    }

    #[test]
    fn renders_without_a_client_id() {
        let mut panel = SpotifyPanel {
            client: None,
            ..SpotifyPanel::new()
        };
        render(&mut panel, &mut AppSettings::default());
    }

    #[test]
    fn renders_signed_out() {
        let client = SpotifyClient::with_session("id".into(), 0, None, None);
        let mut panel = SpotifyPanel {
            client: Some(client),
            ..SpotifyPanel::new()
        };
        render(&mut panel, &mut AppSettings::default());
        assert!(!panel.started);
    }

    #[test]
    fn manual_links_win_over_library_matches() {
        let mut panel = SpotifyPanel {
            client: None,
            ..SpotifyPanel::new()
        };
        panel.library = LibraryIndex::new(vec![PathBuf::from("/tabs/AC DC - Back In Black.gp5")]);
        let track = Track {
            id: Some("t1".into()),
            name: "Back In Black".into(),
            artists: vec![Artist {
                name: "AC/DC".into(),
            }],
            kind: "track".into(),
            ..Default::default()
        };
        let mut settings = AppSettings::default();
        assert_eq!(
            panel.tab_for(&track, &settings),
            Some((PathBuf::from("/tabs/AC DC - Back In Black.gp5"), false))
        );
        settings
            .spotify_tab_links
            .insert("t1".into(), PathBuf::from("/mine.gp"));
        assert_eq!(
            panel.tab_for(&track, &settings),
            Some((PathBuf::from("/mine.gp"), true))
        );
    }

    fn entry(id: &str, artists: &[&str], context: Option<&str>) -> Entry {
        Entry {
            track: Track {
                id: Some(id.into()),
                name: format!("Song {id}"),
                uri: format!("spotify:track:{id}"),
                artists: artists.iter().map(|a| Artist { name: (*a).into() }).collect(),
                kind: "track".into(),
                ..Default::default()
            },
            context: context.map(str::to_string),
        }
    }

    const MIX: &str = "spotify:playlist:37i9dQZF1E39vTG3GurFPW";

    #[test]
    fn a_daily_mix_is_named_after_its_artists() {
        let entries = vec![
            entry("a", &["Titãs"], Some(MIX)),
            entry("b", &["Legião Urbana"], Some(MIX)),
            entry("c", &["Legião Urbana", "Herbert Vianna"], Some(MIX)),
            entry("d", &["Someone Else"], None),
        ];
        assert_eq!(top_artists(&entries, MIX, 2), ["Legião Urbana", "Titãs"]);
        let mut panel = SpotifyPanel { client: None, ..SpotifyPanel::new() };
        let label = panel.context_label(Some(MIX), &entries);
        assert!(label.contains("Legião Urbana, Titãs, Herbert Vianna"), "{label}");
        // A name Spotify gave wins, and the user's own playlists are named.
        panel.context_names.insert(MIX.into(), Some("Daily Mix 2".into()));
        assert_eq!(panel.context_label(Some(MIX), &entries), "Daily Mix 2");
        panel.playlists = Some(vec![Playlist { id: "p".into(), name: "Treino".into(), uri: "spotify:playlist:p".into(), ..Default::default() }]);
        assert_eq!(panel.context_label(Some("spotify:playlist:p"), &entries), "Treino");
        assert_ne!(panel.context_label(None, &entries), "");
    }

    #[test]
    fn recently_played_shows_each_song_once_per_source() {
        let entries = vec![
            entry("a", &["X"], Some(MIX)),
            entry("b", &["Y"], None),
            entry("a", &["X"], Some(MIX)),
            entry("c", &["Z"], Some(MIX)),
        ];
        let ids = |v: Vec<Entry>| v.into_iter().map(|e| e.track.id.unwrap()).collect::<Vec<_>>();
        assert_eq!(ids(visible_entries(&entries, &View::Recent, None, "")), ["a", "b", "c"]);
        assert_eq!(ids(visible_entries(&entries, &View::Recent, Some(MIX), "")), ["a", "c"]);
        assert_eq!(ids(visible_entries(&entries, &View::Recent, Some(""), "")), ["b"]);
        assert_eq!(ids(visible_entries(&entries, &View::Recent, None, "song c")), ["c"]);
        // Playlists list every entry, repeats included.
        assert_eq!(visible_entries(&entries, &View::Playlist("p".into()), None, "").len(), 4);
    }

    #[test]
    fn transcribe_all_offers_only_the_songs_without_a_tab() {
        let mut panel = SpotifyPanel { client: None, ytdlp: Some(true), ..SpotifyPanel::new() };
        let mut settings = AppSettings::default();
        settings.spotify_tab_links.insert("a".into(), PathBuf::from("/tabs/a.gp"));
        let entries = vec![entry("a", &["X"], None), entry("b", &["Y"], None), entry("b", &["Y"], None)];
        panel.confirm_batch = true;
        let ctx = egui::Context::default();
        let mut action = None;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                action = panel.batch_row(ui, &entries, &settings);
            });
        });
        assert!(action.is_none());
        assert!(panel.confirm_batch, "still waiting for the user");
        let pending: Vec<&Track> = entries
            .iter()
            .map(|e| &e.track)
            .filter(|t| panel.tab_for(t, &settings).is_none())
            .collect();
        assert_eq!(pending.len(), 2);
        let item = batch_item(pending[0]).unwrap();
        assert_eq!((item.title.as_str(), item.artist.as_str()), ("Song b", "Y"));
        assert_eq!(item.spotify_track_id.as_deref(), Some("b"));
    }

    #[test]
    fn old_sessions_get_a_reconnect_prompt_for_the_queue() {
        let session = crate::tone3000::client::Session {
            access_token: "a".into(),
            refresh_token: "r".into(),
            expires_at: u64::MAX,
            scope: None,
        };
        let client = SpotifyClient::with_session("id".into(), 0, Some(session), None);
        assert!(client.lacks_scopes());
        let mut settings = AppSettings::default();
        let mut panel = SpotifyPanel {
            client: Some(client),
            // Already loaded, and no library scan: no threads, no network.
            started: true,
            library_dirs: settings.tab_library_dir.iter().cloned().chain(repository_dir(&settings)).collect(),
            ..SpotifyPanel::new()
        };
        panel.view = Some(View::Queue);
        panel.reload_view(View::Queue);
        assert!(!panel.loading_tracks, "no request without the permission");
        render(&mut panel, &mut settings);
        // With the permissions, the songs and their sources are listed.
        let session = crate::tone3000::client::Session {
            access_token: "a".into(),
            refresh_token: "r".into(),
            expires_at: u64::MAX,
            scope: Some(spotify::SCOPES.join(" ")),
        };
        panel.client = Some(SpotifyClient::with_session("id".into(), 0, Some(session), None));
        panel.view = Some(View::Recent);
        panel.tracks = Some((View::Recent, vec![entry("a", &["X"], Some(MIX)), entry("b", &["Y"], None)]));
        render(&mut panel, &mut settings);
        assert!(panel.message.is_none());
    }

    #[test]
    fn tab_search_url_is_encoded() {
        let track = Track {
            name: "Ainda É Cedo - Remastered".into(),
            artists: vec![Artist {
                name: "Legião Urbana".into(),
            }],
            ..Default::default()
        };
        let url = tab_search_url(&track);
        assert!(url.starts_with("https://duckduckgo.com/?q="));
        assert!(!url.contains(' '));
        assert!(!url.contains("Remastered"));
    }
}
