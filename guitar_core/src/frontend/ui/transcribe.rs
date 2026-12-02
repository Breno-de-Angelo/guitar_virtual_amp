//! "Transcrever áudio" form shown on the Tabs page. The audio comes from a
//! local file or from YouTube (search or pasted link, downloaded with
//! yt-dlp); `crate::transcribe` then runs on a worker thread with a
//! progress bar. The result lands in the tab repository and is handed back
//! to the tab player to open.
//!
//! YouTube results can be heard in the app before choosing one (▶ on a
//! row: the audio is downloaded into the cache's preview folder and played
//! through `SongPlayer::start_preview`), more results can be loaded, and
//! videos that already have a tab are marked, with a button to open it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam::channel::{Receiver, TryRecvError, unbounded};
use eframe::egui::{self, Color32, Key, RichText, Ui, Vec2};

use crate::backend::audio_file::{AUDIO_EXTENSIONS, DecodedAudio, decode_file};
use crate::backend::song_player::SongPlayer;
use crate::frontend::style;
use crate::frontend::ui::guitar_calibration::GuitarCalibrationPanel;
use crate::frontend::ui::tone3000::remote_image;
use crate::frontend::ui::transcribe_batch::{BatchItem, BatchJob};
use crate::shared::i18n::{self, Language, tr};
use crate::shared::settings::{AppSettings, save_settings};
use crate::shared::tab::library::{clean_title, words};
use crate::shared::tab::repository::{default_repository_dir, youtube_tabs};
use crate::transcribe::fingering_net::Fingering;
use crate::transcribe::guitar_crnn::GuitarModel;
use crate::transcribe::separation::{self, Separator};
use crate::transcribe::youtube::{self, Video};
use crate::transcribe::{self, InstalledModels, Output, Progress, Request};
use crate::trf;

const SEARCH_RESULTS: usize = 10;
/// A result whose length differs from the expected one (e.g. Spotify's) by
/// more than this is flagged: likely a live take or a video with an intro.
pub(crate) const DURATION_WARNING_SECS: f64 = 10.0;

/// One page of search results, plus the tabs already made from YouTube.
struct SearchPage {
    videos: Vec<Video>,
    existing: HashMap<String, PathBuf>,
}

struct Search {
    rx: Receiver<Result<SearchPage, String>>,
    /// Adds a page to the current results instead of replacing them.
    append: bool,
}

enum PreviewMsg {
    Progress(f32),
    Ready(Result<Arc<DecodedAudio>, String>),
}

/// A preview being downloaded and decoded.
struct PreviewLoad {
    id: String,
    rx: Receiver<PreviewMsg>,
    cancel: Arc<AtomicBool>,
    progress: f32,
}

/// What the user did in the results list.
enum RowAction {
    Select(usize),
    Preview(usize),
    Seek(f64),
    Open(PathBuf),
    More,
}

/// The clip loaded in the player.
struct LoadedPreview {
    id: String,
    duration: f64,
}

enum Msg {
    Progress(Progress),
    Done(Box<Result<Output, String>>),
}

struct Job {
    rx: Receiver<Msg>,
    cancel: Arc<AtomicBool>,
    progress: Option<Progress>,
    title: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    File,
    YouTube,
}

pub struct TranscribePanel {
    pub open: bool,
    source: Source,
    audio_path: Option<PathBuf>,
    title: String,
    artist: String,
    separate: bool,
    spotify_track_id: Option<String>,
    /// Expected song length (e.g. from Spotify), to pick the right video.
    duration_hint: Option<f64>,
    separator: Option<Separator>,
    /// Optional models installed.
    models: InstalledModels,
    ytdlp: Option<PathBuf>,
    /// `ytdlp` was looked for (the page's search bar needs it before the
    /// form is ever opened).
    ytdlp_checked: bool,
    query: String,
    /// The query field is drawn by the Tabs page (`search_bar`), not by
    /// the form.
    query_on_page: bool,
    /// The query behind `results` (for loading more of them).
    results_query: String,
    searching: Option<Search>,
    results: Vec<Video>,
    /// Search positions already fetched for `results_query`.
    fetched: usize,
    more_results: bool,
    /// Tabs made from YouTube videos, by video ID.
    existing: HashMap<String, PathBuf>,
    selected: Option<usize>,
    /// Search for the prefilled song on the next frame (which knows the
    /// repository folder).
    pending_search: bool,
    focus_query: bool,
    repo_dir: Option<PathBuf>,
    player: SongPlayer,
    preview_load: Option<PreviewLoad>,
    preview: Option<LoadedPreview>,
    /// An existing tab the user chose to open instead of transcribing.
    open_request: Option<PathBuf>,
    job: Option<Job>,
    error: Option<String>,
    /// "My guitar": the player's guitar for tone estimates.
    calibration: GuitarCalibrationPanel,
    /// "Transcribe all" from a Spotify list, running or showing its summary.
    batch: Option<BatchJob>,
    #[cfg(target_os = "android")]
    path_input: String,
}

impl Default for TranscribePanel {
    fn default() -> Self {
        Self::new(SongPlayer::new())
    }
}

/// Where transcriptions are saved.
pub fn repository_dir(settings: &AppSettings) -> Option<PathBuf> {
    settings
        .tab_repository_dir
        .clone()
        .or_else(default_repository_dir)
}

/// One line naming the separator and models a transcription would use.
fn engines_summary(
    language: Language,
    separator: Option<&Separator>,
    models: &InstalledModels,
    choice: GuitarModel,
    fingering: Fingering,
) -> String {
    let pt = language == Language::Portuguese;
    let t = |en: &'static str, pt_text: &'static str| if pt { pt_text } else { en };
    let separation = separator.map_or(t("none", "nenhuma"), Separator::label);
    let notes = if choice == GuitarModel::Electric && models.electric_crnn {
        t("electric CRNN (local fine-tune)", "CRNN elétrica (ajuste local)")
    } else if models.guitar_crnn {
        "CRNN GAPS"
    } else {
        "Basic Pitch"
    };
    let beats = match models.beat_tracker {
        Some(transcribe::beat_net::FINAL_ENGINE_NAME) => "Beat This! final0",
        Some(_) => "Beat This! small0",
        None => t("simple detector", "detector simples"),
    };
    let fingering = if fingering == Fingering::Learned && models.fingering_tagger {
        t("learned", "aprendido")
    } else {
        "Viterbi"
    };
    if pt {
        format!("Separação: {separation} · notas: {notes} · tempos: {beats} · dedilhado: {fingering}")
    } else {
        format!("Separation: {separation} · notes: {notes} · beats: {beats} · fingering: {fingering}")
    }
}

/// What the transcription will make, and the hover explaining how: with
/// separation the song's instruments are detected from each stem's level
/// (`transcribe::presence`); without it only guitar and bass, from the mix.
fn instruments_text(language: Language, separating: bool) -> (&'static str, &'static str) {
    let pt = language == Language::Portuguese;
    match (separating, pt) {
        (true, false) => (
            "Instruments: detected in the song (guitar, bass, drums, vocals, piano, other)",
            "Each separated instrument gets tracks when it plays loud enough for long enough in \
             the song. One or more guitars (rhythm and solo) and one or two vocal parts are told \
             apart the same way.",
        ),
        (true, true) => (
            "Instrumentos: detectados na música (guitarra, baixo, bateria, voz, piano, outros)",
            "Cada instrumento separado ganha faixas quando toca alto o bastante por tempo \
             suficiente na música. Uma ou mais guitarras (base e solo) e uma ou duas vozes são \
             identificadas do mesmo jeito.",
        ),
        (false, false) => (
            "Instruments: guitar and bass, from the whole mix (no separation)",
            "Without separation the app can't tell which instruments the song has: it transcribes \
             guitar and bass from the mix.",
        ),
        (false, true) => (
            "Instrumentos: guitarra e baixo, da mixagem inteira (sem separação)",
            "Sem separação o app não sabe quais instrumentos a música tem: transcreve guitarra e \
             baixo da mixagem.",
        ),
    }
}

fn format_secs(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Song and artist labels stay attached to their inputs when the card is too
/// narrow for both pairs. Avoid egui's generic wrap between a label and field.
fn recording_fields(ui: &mut Ui, artist: &mut String, song: &mut String) {
    let fields = [(tr("Artist:", "Artista:"), artist, 180.0), (tr("Song:", "Música:"), song, 220.0)];
    if ui.available_width() < 540.0 {
        let field_width = (ui.available_width() - 72.0).clamp(68.0, 320.0);
        egui::Grid::new("transcribe_recording_fields").num_columns(2).show(ui, |ui| {
            for (caption, value, _) in fields {
                let label = ui.label(caption);
                let field = egui::TextEdit::singleline(value).desired_width(field_width)
                    .min_size(egui::vec2(0.0, ui.spacing().interact_size.y)).vertical_align(egui::Align::Center);
                ui.add(field).labelled_by(label.id);
                ui.end_row();
            }
        });
    } else {
        ui.horizontal(|ui| {
            for (caption, value, width) in fields {
                let label = ui.label(caption);
                ui.add(egui::TextEdit::singleline(value).desired_width(width)).labelled_by(label.id);
            }
        });
    }
}

/// Keep the timestamp readable and give the rail what remains of the row.
fn preview_seek(ui: &mut Ui, pos: &mut f64, duration: f64) -> egui::Response {
    ui.horizontal(|ui| {
        if ui.available_width() >= style::NARROW_WIDTH {
            ui.add_space(86.0);
        }
        ui.label(RichText::new(format!("{} / {}", format_secs(*pos), format_secs(duration))).small().monospace());
        ui.spacing_mut().slider_width = ui.available_width().min(320.0);
        ui.add(egui::Slider::new(pos, 0.0..=duration).show_value(false))
    }).inner
}

/// A view count the way YouTube writes it in the UI language.
fn format_views(views: u64) -> String {
    views_text(views, i18n::language())
}

/// "1.6M views" in English, "1,6 mi de visualizações" in Portuguese.
fn views_text(views: u64, language: Language) -> String {
    let pt = language == Language::Portuguese;
    let short = |value: f64, unit: &str| {
        let text = if value < 10.0 {
            format!("{:.1}", (value * 10.0).floor() / 10.0)
        } else {
            format!("{}", value.floor())
        };
        let text = text.trim_end_matches(".0");
        if pt { format!("{} {unit}", text.replace('.', ",")) } else { format!("{text}{unit}") }
    };
    let v = views as f64;
    match (pt, v) {
        (true, v) if v >= 1e9 => format!("{} de visualizações", short(v / 1e9, "bi")),
        (true, v) if v >= 1e6 => format!("{} de visualizações", short(v / 1e6, "mi")),
        (true, v) if v >= 1e3 => format!("{} visualizações", short(v / 1e3, "mil")),
        (true, _) if views == 1 => "1 visualização".into(),
        (true, _) => format!("{views} visualizações"),
        (false, v) if v >= 1e9 => format!("{} views", short(v / 1e9, "B")),
        (false, v) if v >= 1e6 => format!("{} views", short(v / 1e6, "M")),
        (false, v) if v >= 1e3 => format!("{} views", short(v / 1e3, "K")),
        (false, _) if views == 1 => "1 view".into(),
        (false, _) => format!("{views} views"),
    }
}

/// Downloads (unless cached) and decodes a video's audio for preview.
fn load_preview(
    ytdlp: &std::path::Path,
    id: &str,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<Arc<DecodedAudio>, String> {
    let cache = youtube::audio_cache_dir()
        .ok_or(tr("no data folder to keep the audio in", "sem pasta de dados para guardar o áudio"))?;
    let path = match youtube::cached_audio(&cache, id) {
        Some(path) => path,
        None => youtube::download_audio(
            ytdlp,
            id,
            &youtube::preview_dir(&cache),
            &mut |p| progress(0.9 * p),
            cancel,
        )?,
    };
    progress(0.9);
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelado".into());
    }
    decode_file(&path).map(Arc::new)
}

impl TranscribePanel {
    /// `player` plays the YouTube previews (the tab player's engine, so they
    /// come out of the same output as the song).
    /// Guitar samples since the last frame (the analysis stream, at
    /// `rate`), for recording the player's guitar.
    pub fn feed_input(&mut self, samples: &[f32], rate: u32) {
        self.calibration.feed_input(samples, rate);
    }

    pub fn new(player: SongPlayer) -> Self {
        Self {
            open: false,
            source: Source::File,
            audio_path: None,
            title: String::new(),
            artist: String::new(),
            separate: true,
            spotify_track_id: None,
            duration_hint: None,
            separator: None,
            models: InstalledModels::default(),
            ytdlp: None,
            ytdlp_checked: false,
            query: String::new(),
            query_on_page: false,
            results_query: String::new(),
            searching: None,
            results: Vec::new(),
            fetched: 0,
            more_results: false,
            existing: HashMap::new(),
            selected: None,
            pending_search: false,
            focus_query: false,
            repo_dir: None,
            player,
            preview_load: None,
            preview: None,
            open_request: None,
            job: None,
            error: None,
            calibration: GuitarCalibrationPanel::default(),
            batch: None,
            #[cfg(target_os = "android")]
            path_input: String::new(),
        }
    }

    pub fn is_running(&self) -> bool {
        self.job.is_some() || self.batch.as_ref().is_some_and(BatchJob::is_running)
    }

    /// Transcribes `items` one after another from YouTube with the form's
    /// options (see `transcribe_batch`). Refused while a transcription runs
    /// or when yt-dlp or the repository folder is missing.
    pub fn start_batch(&mut self, items: Vec<BatchItem>, settings: &AppSettings) -> Result<(), String> {
        if self.is_running() {
            return Err(tr("Wait for the current transcription to finish.", "Espere a transcrição atual terminar.").into());
        }
        if items.is_empty() {
            return Err(tr("No songs without a tab to transcribe.", "Nenhuma música sem tab para transcrever.").into());
        }
        let ytdlp = youtube::find_ytdlp().ok_or(tr(
            "Transcribing from YouTube needs yt-dlp: run scripts/install_ytdlp.sh",
            "Transcrever do YouTube precisa do yt-dlp: rode scripts/install_ytdlp.sh",
        ))?;
        let output_dir = repository_dir(settings)
            .ok_or(tr("No folder for the tab repository.", "Sem pasta para o repositório de tabs."))?;
        let separating = self.separate && separation::find_separator().is_some();
        let template = Request {
            audio_path: PathBuf::new(),
            title: String::new(),
            artist: String::new(),
            separate: separating,
            guitar_model: settings.transcription_guitar_model,
            fingering: settings.transcription_fingering,
            tone: settings.transcription_tone && separating,
            guitar_colour: settings.tone_guitar.as_ref().map(|g| g.colour.clone()),
            // The song's instruments are detected (`transcribe::presence`).
            guitar: true,
            bass: true,
            drums: true,
            others: true,
            output_dir,
            spotify_track_id: None,
            youtube_video_id: None,
        };
        self.batch = Some(BatchJob::start(ytdlp, template, items));
        Ok(())
    }

    /// Collects the batch's results (links each new tab to its Spotify
    /// track). Call every frame, whatever page is open.
    pub fn poll_batch(&mut self, settings: &mut AppSettings) {
        if let Some(batch) = &mut self.batch {
            batch.poll(settings);
        }
    }

    /// A tab the user chose to open from the results (already transcribed).
    pub fn take_open_request(&mut self) -> Option<PathBuf> {
        self.open_request.take()
    }

    /// Opens the form, optionally prefilled (e.g. from a Spotify track).
    /// With a title and yt-dlp installed, it goes straight to a YouTube search.
    pub fn show_form(
        &mut self,
        title: Option<String>,
        artist: Option<String>,
        spotify_track_id: Option<String>,
        duration_hint: Option<f64>,
    ) {
        self.open = true;
        self.error = None;
        self.separator = separation::find_separator();
        self.models = crate::transcribe::installed_models();
        self.ytdlp = youtube::find_ytdlp();
        self.ytdlp_checked = true;
        if !self.has_preview() {
            // Leftovers from a session that ended without closing the form.
            if let Some(cache) = youtube::audio_cache_dir() {
                youtube::clear_previews(&cache);
            }
        }
        self.pending_search = self.prefill(title, artist, spotify_track_id, duration_hint);
        self.focus_query = !self.pending_search && self.source == Source::YouTube;
    }

    /// Whether the Tabs page draws the query field (with no tab open) or
    /// the form does.
    pub fn set_query_on_page(&mut self, on_page: bool) {
        self.query_on_page = on_page;
    }

    /// Whether yt-dlp is installed (as last looked for).
    pub fn can_search_youtube(&self) -> bool {
        self.ytdlp.is_some()
    }

    /// What's typed in the search field.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The Tabs page's search bar: the query field (shared with the form)
    /// and "Search YouTube", which opens the form with the results.
    pub fn search_bar(&mut self, ui: &mut Ui) {
        if !self.ytdlp_checked {
            self.ytdlp = youtube::find_ytdlp();
            self.ytdlp_checked = true;
        }
        if self.query_row(ui, tr("Filter your tabs or paste a YouTube link", "Filtre suas tabs ou cole um link do YouTube")) {
            if !self.open {
                self.open_for_search();
            }
            self.start_search(false);
        }
    }

    /// Opens the form for a search typed on the page: YouTube, nothing
    /// carried over from an earlier song.
    fn open_for_search(&mut self) {
        self.show_form(None, None, None, None);
        self.source = Source::YouTube;
        self.focus_query = false;
    }

    /// Empties the search and its results; on the page (no tab open) it
    /// also closes the form unless a file was picked to transcribe.
    pub fn clear_search(&mut self) {
        self.query.clear();
        if self.job.is_none() && self.open && self.source == Source::YouTube && self.query_on_page {
            self.close();
        }
        self.discard_search();
    }

    /// Forget the old search, not the query text shared with the library.
    fn discard_search(&mut self) {
        self.pending_search = false;
        self.searching = None; // Drop the receiver so the worker can't publish a late page.
        self.stop_preview();
        self.results.clear();
        self.results_query.clear();
        self.selected = None;
        self.fetched = 0;
        self.more_results = false;
        self.existing.clear();
        self.error = None;
    }

    /// "Transcribe an audio file": picks the file (desktop), then opens the
    /// form with it.
    pub fn transcribe_file(&mut self) {
        #[cfg(not(target_os = "android"))]
        {
            let Some(path) = rfd::FileDialog::new().add_filter(tr("Audio", "Áudio"), AUDIO_EXTENSIONS).pick_file() else {
                return;
            };
            self.show_form(None, None, None, None);
            self.set_audio(path);
        }
        #[cfg(target_os = "android")]
        self.show_form(None, None, None, None);
        self.source = Source::File;
        self.focus_query = false;
    }

    fn has_preview(&self) -> bool {
        self.preview.is_some() || self.preview_load.is_some()
    }

    /// Stops and forgets the preview (the downloads stay until `close`).
    fn stop_preview(&mut self) {
        if let Some(load) = self.preview_load.take() {
            load.cancel.store(true, Ordering::Relaxed);
        }
        if self.preview.take().is_some() {
            self.player.stop_preview();
        }
    }

    /// Closes the form, deleting the preview downloads.
    fn close(&mut self) {
        self.open = false;
        self.calibration.cancel();
        // Closing returns to the page-level search without erasing its text.
        self.searching = None;
        self.pending_search = false;
        let had_preview = self.has_preview();
        self.stop_preview();
        if (had_preview || !self.results.is_empty())
            && let Some(cache) = youtube::audio_cache_dir()
        {
            youtube::clear_previews(&cache);
        }
    }

    /// Fills the form; returns whether a YouTube search should start.
    fn prefill(
        &mut self,
        title: Option<String>,
        artist: Option<String>,
        spotify_track_id: Option<String>,
        duration_hint: Option<f64>,
    ) -> bool {
        // A new request needs its own recording, even if the form was already open.
        self.discard_search();
        self.audio_path = None;
        #[cfg(target_os = "android")]
        self.path_input.clear();
        let prefilled = title.is_some();
        self.title = title.unwrap_or_default();
        self.artist = artist.unwrap_or_default();
        self.spotify_track_id = spotify_track_id;
        self.duration_hint = duration_hint;
        self.source = if self.ytdlp.is_some() { Source::YouTube } else { Source::File };
        if prefilled && self.ytdlp.is_some() {
            self.query = format!("{} {}", self.artist, self.title).trim().to_string();
            return true;
        }
        false
    }

    fn set_audio(&mut self, path: PathBuf) {
        let (artist, title) = transcribe::guess_artist_title(&path);
        // A different file supplies its own names unless this request is linked to Spotify.
        let replace_names = self.spotify_track_id.is_none() && self.audio_path.as_ref() != Some(&path);
        if replace_names || self.title.trim().is_empty() {
            self.title = title;
        }
        if replace_names || self.artist.trim().is_empty() {
            self.artist = artist;
        }
        self.audio_path = Some(path);
    }

    /// Searches for the query (or looks up a pasted link). With `more`, the
    /// next page of the last search is added to the results.
    fn start_search(&mut self, more: bool) {
        let Some(ytdlp) = self.ytdlp.clone() else {
            return;
        };
        let query = if more { self.results_query.clone() } else { self.query.trim().to_string() };
        if query.is_empty() || self.searching.is_some() {
            return;
        }
        let skip = if more { self.fetched } else { 0 };
        let (title, artist) = self.ranking_names(&query);
        let hint = self.duration_hint;
        let repo_dir = self.repo_dir.clone();
        let (tx, rx) = crossbeam::channel::bounded(1);
        let q = query.clone();
        std::thread::spawn(move || {
            let result = match youtube::parse_video_id(&q) {
                Some(id) => youtube::video_info(&ytdlp, &id).map(|v| vec![v]),
                None => youtube::search_page(&ytdlp, &q, skip, SEARCH_RESULTS)
                    .map(|videos| youtube::rank(videos, &title, &artist, hint)),
            };
            let existing = repo_dir.as_deref().map(youtube_tabs).unwrap_or_default();
            let _ = tx.send(result.map(|videos| SearchPage { videos, existing }));
        });
        if !more {
            self.discard_search();
            self.results_query = query;
        }
        self.fetched = skip + SEARCH_RESULTS;
        self.error = None;
        self.searching = Some(Search { rx, append: more });
    }

    /// `(title, artist)` to rank results for `query` against: the form's
    /// names when the query contains the title (they came from Spotify or
    /// match what was typed), else the query itself, so a new search isn't
    /// ranked against the previous song.
    fn ranking_names(&self, query: &str) -> (String, String) {
        let title_words = words(&clean_title(&self.title));
        let query_words = words(query);
        if !title_words.is_empty() && title_words.iter().all(|w| query_words.contains(w)) {
            (self.title.clone(), self.artist.clone())
        } else {
            (query.to_string(), String::new())
        }
    }

    /// Plays the preview of result `index`, or pauses/resumes it.
    fn toggle_preview(&mut self, index: usize) {
        let Some(video) = self.results.get(index).cloned() else { return };
        if self.selected != Some(index) {
            self.select(index);
        }
        if let Some(loaded) = &self.preview
            && loaded.id == video.id
        {
            let playing = self.player.status().previewing();
            self.player.set_preview_playing(!playing);
            return;
        }
        if self.preview_load.as_ref().is_some_and(|l| l.id == video.id) {
            return;
        }
        self.stop_preview();
        let Some(ytdlp) = self.ytdlp.clone() else { return };
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = unbounded();
        let (flag, id) = (cancel.clone(), video.id.clone());
        std::thread::spawn(move || {
            let progress_tx = tx.clone();
            let mut report = |p| {
                let _ = progress_tx.send(PreviewMsg::Progress(p));
            };
            let result = load_preview(&ytdlp, &id, &mut report, &flag);
            let _ = tx.send(PreviewMsg::Ready(result));
        });
        self.error = None;
        self.preview_load = Some(PreviewLoad { id: video.id, rx, cancel, progress: 0.0 });
    }

    fn poll_preview(&mut self) {
        let Some(load) = &mut self.preview_load else { return };
        let result = loop {
            match load.rx.try_recv() {
                Ok(PreviewMsg::Progress(p)) => load.progress = p,
                Ok(PreviewMsg::Ready(result)) => break result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => break Err(tr("The preview stopped unexpectedly. Try again.", "A prévia parou inesperadamente. Tente de novo.").into()),
            }
        };
        let id = load.id.clone();
        self.preview_load = None;
        match result {
            Ok(audio) => {
                let duration = audio.duration_secs();
                self.player.start_preview(audio, 0.0);
                self.preview = Some(LoadedPreview { id, duration });
            }
            Err(e) if e == "cancelado" => {}
            Err(e) => self.error = Some(trf!("Couldn't play the video: {e}", "Não foi possível ouvir o vídeo: {e}")),
        }
    }

    fn select(&mut self, index: usize) {
        self.selected = Some(index);
        if let Some(video) = self.results.get(index) {
            let (artist, title) = video.guess_artist_title();
            // Spotify's names win; otherwise use the video's.
            if self.spotify_track_id.is_none() {
                self.artist = artist;
                self.title = title;
            } else {
                if self.title.trim().is_empty() {
                    self.title = title;
                }
                if self.artist.trim().is_empty() {
                    self.artist = artist;
                }
            }
        }
    }

    fn poll_search(&mut self) {
        let Some(search) = &self.searching else { return };
        let result = match search.rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(tr("The search stopped unexpectedly. Try searching again.", "A busca parou inesperadamente. Tente buscar de novo.").into()),
        };
        let append = search.append;
        self.searching = None;
        match result {
            Ok(page) => self.add_results(page, append),
            Err(e) => self.error = Some(e),
        }
    }

    fn add_results(&mut self, page: SearchPage, append: bool) {
        self.existing = page.existing;
        let link = youtube::parse_video_id(&self.results_query).is_some();
        let before = self.results.len();
        for video in page.videos {
            if !self.results.iter().any(|v| v.id == video.id) {
                self.results.push(video);
            }
        }
        let added = self.results.len() - before;
        self.more_results = !link && added > 0 && self.fetched < youtube::MAX_SEARCH_RESULTS;
        if self.results.is_empty() {
            self.error = Some(tr("Nothing found on YouTube.", "Nada encontrado no YouTube.").into());
        } else if !append {
            self.select(0);
        } else if added == 0 {
            self.error = Some(tr("No more results.", "Não há mais resultados.").into());
        }
    }

    fn ready(&self) -> bool {
        match self.source {
            Source::File => self.audio_path.is_some(),
            Source::YouTube => self.ytdlp.is_some() && self.selected.is_some(),
        }
    }

    fn start(&mut self, settings: &AppSettings) {
        self.stop_preview();
        let Some(output_dir) = repository_dir(settings) else {
            self.error = Some(tr("No folder for the tab repository.", "Sem pasta para o repositório de tabs.").into());
            return;
        };
        let video = match self.source {
            Source::YouTube => match (
                self.ytdlp.clone(),
                self.selected.and_then(|i| self.results.get(i)).cloned(),
            ) {
                (Some(ytdlp), Some(video)) => Some((ytdlp, video)),
                _ => {
                    self.error = Some(tr("Choose a video.", "Escolha um vídeo.").into());
                    return;
                }
            },
            Source::File => None,
        };
        let audio_path = match (&video, &self.audio_path) {
            (Some(_), _) => PathBuf::new(),
            (None, Some(path)) => path.clone(),
            (None, None) => {
                self.error = Some(tr("Choose an audio file.", "Escolha um arquivo de áudio.").into());
                return;
            }
        };
        let request = Request {
            audio_path,
            title: self.title.trim().to_string(),
            artist: self.artist.trim().to_string(),
            separate: self.separate && self.separator.is_some(),
            guitar_model: settings.transcription_guitar_model,
            fingering: settings.transcription_fingering,
            tone: settings.transcription_tone && self.separate && self.separator.is_some(),
            guitar_colour: settings.tone_guitar.as_ref().map(|g| g.colour.clone()),
            // The song's instruments are detected (`transcribe::presence`).
            guitar: true,
            bass: true,
            drums: true,
            others: true,
            output_dir,
            spotify_track_id: self.spotify_track_id.clone(),
            youtube_video_id: None,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = unbounded();
        let flag = cancel.clone();
        std::thread::spawn(move || {
            let progress_tx = tx.clone();
            let mut report = |p| {
                let _ = progress_tx.send(Msg::Progress(p));
            };
            let result = match video {
                Some((ytdlp, video)) => {
                    // A previewed video is already downloaded: keep that copy.
                    if let Some(cache) = youtube::audio_cache_dir() {
                        youtube::keep_preview(&cache, &video.id);
                        youtube::clear_previews(&cache);
                    }
                    transcribe::run_youtube(&ytdlp, &video.id, request, &mut report, &flag)
                }
                None => transcribe::run(&request, &mut report, &flag),
            };
            let _ = tx.send(Msg::Done(Box::new(result)));
        });
        self.error = None;
        self.job = Some(Job {
            rx,
            cancel,
            progress: None,
            title: self.title.clone(),
        });
    }

    /// Polls the running job; returns the finished transcription once.
    fn poll(&mut self) -> Option<Output> {
        let job = self.job.as_mut()?;
        let done = loop {
            match job.rx.try_recv() {
                Ok(Msg::Progress(p)) => job.progress = Some(p),
                Ok(Msg::Done(result)) => break *result,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => break Err(tr(
                    "Transcription stopped unexpectedly. You can try again.",
                    "A transcrição parou inesperadamente. Você pode tentar de novo.",
                ).into()),
            }
        };
        match done {
            Ok(output) => {
                self.job = None;
                self.open = false;
                self.audio_path = None;
                self.title.clear();
                self.artist.clear();
                self.clear_search();
                self.spotify_track_id = None;
                self.duration_hint = None;
                Some(output)
            }
            Err(e) => {
                self.job = None;
                if e != "cancelado" {
                    self.error = Some(e);
                }
                None
            }
        }
    }

    /// Draws the form (when open) and returns a finished transcription.
    pub fn ui(&mut self, ui: &mut Ui, settings: &mut AppSettings) -> Option<Output> {
        let finished = self.poll();
        self.poll_batch(settings);
        let batch_running = match &mut self.batch {
            Some(batch) => {
                let close = batch.ui(ui);
                let running = batch.is_running();
                if close {
                    self.batch = None;
                }
                running
            }
            None => false,
        };
        if batch_running {
            return finished;
        }
        self.repo_dir = repository_dir(settings);
        if std::mem::take(&mut self.pending_search) {
            self.start_search(false);
        }
        self.poll_search();
        self.poll_preview();
        if self.searching.is_some() || self.preview_load.is_some() || self.player.status().previewing() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        if let Some(job) = &self.job {
            ui.group(|ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    let stopping = job.cancel.load(Ordering::Relaxed);
                    let label = if stopping {
                        tr("Stopping…", "Parando…")
                    } else {
                        job.progress.map(|p| p.stage.label()).unwrap_or(tr("Preparing", "Preparando"))
                    };
                    ui.label(
                        RichText::new(trf!("Transcribing \"{}\": {label}...", "Transcrevendo \"{}\": {label}...", job.title))
                            .strong(),
                    );
                    if ui.add_enabled(!stopping, egui::Button::new(tr("Cancel", "Cancelar"))).clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                });
                let fraction = job.progress.map(|p| p.overall).unwrap_or(0.0);
                ui.add(egui::ProgressBar::new(fraction).show_percentage());
            });
            return finished;
        }
        if !self.open {
            return finished;
        }
        let narrow = ui.ctx().screen_rect().width() < style::NARROW_WIDTH;
        ui.group(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(tr("⚡ Transcribe audio", "⚡ Transcrever áudio")).strong());
                ui.add(egui::Label::new(RichText::new(tr(
                    "makes the tab from a recording, all on this computer",
                    "gera a tab a partir de uma gravação, tudo neste computador",
                )).weak()).wrap());
            });
            ui.horizontal(|ui| {
                ui.label(tr("Source:", "Origem:"));
                ui.selectable_value(&mut self.source, Source::YouTube, "▶ YouTube");
                ui.selectable_value(&mut self.source, Source::File, tr("📁 File", "📁 Arquivo"));
            });
            match self.source {
                Source::File => self.file_source_ui(ui),
                Source::YouTube => self.youtube_source_ui(ui),
            }
            recording_fields(ui, &mut self.artist, &mut self.title);
            // Collapsed, the header says what will be made and with what.
            let (summary, missing) = self.options_summary(settings);
            let mut header = egui::text::LayoutJob::default();
            let body_font = egui::TextStyle::Body.resolve(ui.style());
            header.append(
                tr("⚙ Options", "⚙ Opções"),
                0.0,
                egui::TextFormat::simple(body_font, ui.visuals().text_color()),
            );
            let summary_color = if missing { ui.visuals().warn_fg_color } else { ui.visuals().weak_text_color() };
            header.append(
                &summary,
                8.0,
                egui::TextFormat::simple(egui::FontId::proportional(style::text::SMALL), summary_color),
            );
            // CollapsingHeader otherwise lays out its caption without wrapping,
            // widening the whole form beyond the query and preview on phones.
            header.wrap.max_width = (ui.available_width() - ui.spacing().indent - ui.spacing().button_padding.x).max(1.0);
            let header = ui.fonts(|fonts| fonts.layout_job(header));
            let options = egui::CollapsingHeader::new(header)
                .id_salt("transcribe_options")
                .default_open(false)
                .show(ui, |ui| self.options_ui(ui, settings));
            if narrow && options.body_response.is_none() {
                ui.add(egui::Label::new(RichText::new(summary.trim()).small().color(summary_color)).wrap());
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.horizontal(|ui| {
                let label = match self.source {
                    Source::YouTube
                        if self
                            .selected
                            .and_then(|i| self.results.get(i))
                            .is_some_and(|v| self.existing.contains_key(&v.id)) =>
                    {
                        tr("Transcribe again", "Transcrever de novo")
                    }
                    Source::YouTube => tr("Download and transcribe", "Baixar e transcrever"),
                    Source::File => tr("Transcribe", "Transcrever"),
                };
                if ui.add_enabled(self.ready(), egui::Button::new(RichText::new(label).strong())).clicked() {
                    self.start(settings);
                }
                if ui.button(tr("Close", "Fechar")).clicked() {
                    self.close();
                }
            });
            ui.label(
                RichText::new(tr(
                    "Review the tab: some wrong notes, and strings other than the original's, are expected.",
                    "Revise a tab: algumas notas erradas, e cordas diferentes das do original, são esperadas.",
                ))
                .small()
                .weak(),
            );
        });
        finished
    }

    /// One line saying what a transcription will make and with what, for
    /// the collapsed options; `true` when something isn't installed.
    fn options_summary(&self, settings: &AppSettings) -> (String, bool) {
        let separating = self.separate && self.separator.is_some();
        let mut summary = if separating {
            tr("instruments detected in the song", "instrumentos detectados na música")
        } else {
            tr("guitar and bass from the mix", "guitarra e baixo da mixagem")
        }
        .to_string();
        match (&self.separator, separating) {
            (Some(separator), true) => summary.push_str(&trf!(" · separation {}", " · separação {}", separator.label())),
            _ => summary.push_str(tr(" · no separation", " · sem separação")),
        }
        if settings.transcription_tone && separating {
            summary.push_str(tr(" · estimated tone", " · timbre estimado"));
        }
        let missing = self.separator.is_none() || !self.models.complete();
        if missing {
            summary.push_str(tr(" · ⚠ models missing", " · ⚠ faltam modelos"));
        }
        (summary, missing)
    }

    /// The transcription options: what to transcribe, separation, models,
    /// tone estimate and where the tab is saved.
    fn options_ui(&mut self, ui: &mut Ui, settings: &mut AppSettings) {
        let (instruments, instruments_hover) =
            instruments_text(i18n::language(), self.separate && self.separator.is_some());
        ui.label(RichText::new(instruments).small()).on_hover_text(instruments_hover);
        ui.horizontal_wrapped(|ui| {
            let narrow = ui.ctx().screen_rect().width() < style::NARROW_WIDTH;
            let label = match &self.separator {
                Some(separator) => trf!("Separate instruments ({})", "Separar instrumentos ({})", separator.label()),
                None => tr("Separate instruments", "Separar instrumentos").to_string(),
            };
            ui.add_enabled(self.separator.is_some(), egui::Checkbox::new(&mut self.separate, label))
                .on_hover_text(tr(
                    "Isolates guitar and bass before transcribing. Better for recordings with a band.",
                    "Isola guitarra e baixo antes de transcrever. Melhor em gravações com banda.",
                ));
            if narrow { ui.end_row(); }
            match &self.separator {
                None => {
                    ui.label(
                        RichText::new(tr(
                            "Separator not installed: run scripts/install_bs_roformer.sh (or install_demucs.sh)",
                            "Separador não instalado: rode scripts/install_bs_roformer.sh (ou install_demucs.sh)",
                        ))
                            .color(ui.visuals().warn_fg_color),
                    )
                    .on_hover_text(tr(
                        "Without separation, guitar and bass are transcribed from the whole mix (worse with a band).",
                        "Sem separação, guitarra e baixo são transcritos da mixagem inteira (pior com banda).",
                    ));
                }
                Some(Separator::Demucs(_)) => {
                    ui.label(
                        RichText::new(tr(
                            "scripts/install_bs_roformer.sh separates the guitar better",
                            "scripts/install_bs_roformer.sh separa melhor a guitarra",
                        ))
                        .small()
                        .weak(),
                    )
                        .on_hover_text(tr(
                            "BS-RoFormer SW (6 instruments) isolates the guitar better than Demucs; \
                             the app uses it once it's installed. Needs ~4 GB of video card memory.",
                            "O BS-RoFormer SW (6 instrumentos) isola a guitarra melhor que o Demucs; \
                             o app passa a usá-lo quando está instalado. Precisa de ~4 GB de memória na placa de vídeo.",
                        ));
                }
                Some(Separator::BsRoformer(_)) => {}
            }
        });
        if self.models.electric_crnn {
            ui.horizontal(|ui| {
                ui.label(tr("Note model:", "Modelo de notas:"));
                let mut choice = settings.transcription_guitar_model;
                ui.selectable_value(&mut choice, GuitarModel::Gaps, tr("GAPS (default)", "GAPS (padrão)"))
                    .on_hover_text(tr(
                        "The guitar model from install_transcription_models.sh (Riley et al., classical guitar).",
                        "O modelo de guitarra do install_transcription_models.sh (Riley et al., violão clássico).",
                    ));
                ui.selectable_value(&mut choice, GuitarModel::Electric, tr("Electric (local fine-tune)", "Elétrica (ajuste local)"))
                    .on_hover_text(tr(
                        "guitar_electric_crnn.onnx from the models folder: the same model fine-tuned on amplified \
                         electric guitar. Trained on unlicensed data: for local use only.",
                        "guitar_electric_crnn.onnx da pasta de modelos: o mesmo modelo ajustado em guitarra \
                         elétrica com amplificador. Treinado com dados sem licença: só para uso local.",
                    ));
                if choice != settings.transcription_guitar_model {
                    settings.transcription_guitar_model = choice;
                    save_settings(settings);
                }
            });
        }
        if self.models.fingering_tagger {
            ui.horizontal(|ui| {
                ui.label(tr("Fingering:", "Dedilhado:"));
                let mut choice = settings.transcription_fingering;
                ui.selectable_value(&mut choice, Fingering::Learned, tr("Learned (default)", "Aprendido (padrão)"))
                    .on_hover_text(tr(
                        "fingering_tagger.onnx from the models folder: picks each note's string the way \
                         guitarists play it (more hits on solos and electric guitar). Trained on unlicensed \
                         data: for local use only.",
                        "fingering_tagger.onnx da pasta de modelos: escolhe a corda de cada nota como \
                         guitarristas tocam (mais acertos em solos e guitarra elétrica). Treinado com dados \
                         sem licença: só para uso local.",
                    ));
                ui.selectable_value(&mut choice, Fingering::Viterbi, "Viterbi")
                    .on_hover_text(tr(
                        "The old method: fewer stretches and position shifts.",
                        "O método antigo: menos esticadas e mudanças de posição.",
                    ));
                if choice != settings.transcription_fingering {
                    settings.transcription_fingering = choice;
                    save_settings(settings);
                }
            });
        }
        ui.horizontal(|ui| {
            let can = self.separate && self.separator.is_some();
            let mut tone = settings.transcription_tone;
            ui.add_enabled(can, egui::Checkbox::new(&mut tone, tr("Estimate the tone (experimental)", "Estimar o timbre (experimental)")))
                .on_hover_text(tr(
                    "After the tab, searches the app's pedals for a tone close to each guitar in the \
                     recording and saves it as a preset for this song (shown under 💡 Tone on the tabs page). \
                     Needs instrument separation; takes ~30 s per guitar. It's a starting point: \
                     adjust by ear.",
                    "Depois da tab, procura nos pedais do app um timbre parecido com cada guitarra da \
                     gravação e salva como preset desta música (aparece em 💡 Timbre na página de tabs). \
                     Precisa da separação de instrumentos; leva ~30 s por guitarra. É um ponto de \
                     partida: ajuste de ouvido.",
                ));
            if tone != settings.transcription_tone {
                settings.transcription_tone = tone;
                save_settings(settings);
            }
        });
        if settings.transcription_tone || self.calibration.is_busy() {
            self.calibration.ui(ui, settings);
        }
        ui.label(
            RichText::new(engines_summary(
                i18n::language(),
                self.separate.then_some(self.separator.as_ref()).flatten(),
                &self.models,
                settings.transcription_guitar_model,
                settings.transcription_fingering,
            ))
            .small()
            .weak(),
        );
        if !self.models.complete() {
            ui.label(
                RichText::new(tr(
                    "Guitar/beat models not installed: run scripts/install_transcription_models.sh",
                    "Modelos de guitarra/tempo não instalados: rode scripts/install_transcription_models.sh",
                ))
                    .color(ui.visuals().warn_fg_color),
            )
            .on_hover_text(tr(
                "A model trained on guitar only (more accurate notes) and the Beat This! beat detector \
                 (tempo, bars and 3/4). Without them the transcription uses Basic Pitch and the simple detector.",
                "Um modelo treinado só com guitarra (notas mais precisas) e o detector de tempos Beat This! \
                 (andamento, compassos e 3/4). Sem eles a transcrição usa o Basic Pitch e o detector simples.",
            ));
        }
        if let Some(dir) = repository_dir(settings) {
            ui.label(RichText::new(trf!("Saved in {}", "Salva em {}", dir.display())).small().weak());
        }
    }

    /// The shared search control. Typing filters the page locally; return true
    /// only for an explicit YouTube search or a pasted video link.
    fn query_row(&mut self, ui: &mut Ui, hint: &str) -> bool {
        let available = ui.available_width();
        let width = if available < style::NARROW_WIDTH {
            available // Put the actions together on the next line.
        } else if self.query_on_page {
            available - 240.0
        } else {
            320.0
        };
        ui.horizontal_wrapped(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text(hint)
                    .desired_width(width)
                    .min_size(egui::vec2(0.0, ui.spacing().interact_size.y))
                    .vertical_align(egui::Align::Center),
            );
            if std::mem::take(&mut self.focus_query) {
                field.request_focus();
            }
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            // A pasted link needs no extra click.
            let pasted_link = field.changed() && youtube::parse_video_id(&self.query).is_some();
            if !self.query.is_empty() && ui.button(tr("Clear", "Limpar")).clicked() {
                self.clear_search();
            }
            let new_search = self.searching.as_ref().is_some_and(|s| !s.append);
            if new_search {
                ui.spinner();
                ui.label(RichText::new(tr("searching YouTube...", "buscando no YouTube...")).weak());
                return false;
            }
            let can = self.ytdlp.is_some() && !self.query.trim().is_empty();
            let clicked = ui
                .add_enabled(can, egui::Button::new(tr("Search YouTube", "Buscar no YouTube")))
                .on_hover_text(tr("Search YouTube for recordings to transcribe", "Buscar no YouTube gravações para transcrever"))
                .on_disabled_hover_text(if self.ytdlp.is_none() {
                    tr(
                        "Searching YouTube needs yt-dlp: run scripts/install_ytdlp.sh",
                        "Buscar no YouTube precisa do yt-dlp: rode scripts/install_ytdlp.sh",
                    )
                } else {
                    tr("Type an artist and song", "Digite artista e música")
                })
                .clicked();
            can && (clicked || enter || pasted_link)
        }).inner
    }

    fn file_source_ui(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Audio:", "Áudio:"));
            match &self.audio_path {
                Some(p) => {
                    ui.monospace(
                        p.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    );
                }
                None => {
                    ui.label(RichText::new(tr("none", "nenhum")).weak());
                }
            }
            #[cfg(not(target_os = "android"))]
            if ui.button(tr("Choose...", "Escolher...")).clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter(tr("Audio", "Áudio"), AUDIO_EXTENSIONS)
                    .pick_file()
            {
                self.set_audio(path);
            }
            #[cfg(target_os = "android")]
            {
                ui.text_edit_singleline(&mut self.path_input);
                if ui.button(tr("Use path", "Usar caminho")).clicked() {
                    self.set_audio(PathBuf::from(self.path_input.trim()));
                }
            }
        });
    }

    fn youtube_source_ui(&mut self, ui: &mut Ui) {
        if self.ytdlp.is_none() {
            ui.label(
                RichText::new(tr(
                    "yt-dlp not installed: run scripts/install_ytdlp.sh and reopen this form.",
                    "yt-dlp não instalado: rode scripts/install_ytdlp.sh e reabra este formulário.",
                ))
                .color(ui.visuals().warn_fg_color),
            );
            return;
        }
        if !self.query_on_page
            && self.query_row(ui, tr("artist and song, or paste a YouTube link", "artista e música, ou cole um link do YouTube"))
        {
            self.start_search(false);
        }
        let mut action = None;
        egui::ScrollArea::vertical()
            .id_salt("yt_results")
            .max_height(300.0)
            .show(ui, |ui| {
                for i in 0..self.results.len() {
                    if let Some(a) = self.result_row(ui, i) {
                        action = Some(a);
                    }
                }
                if self.more_results || self.searching.as_ref().is_some_and(|s| s.append) {
                    ui.horizontal(|ui| {
                        if self.searching.is_some() {
                            ui.spinner();
                        } else if ui.button(tr("More results", "Mais resultados")).clicked() {
                            action = Some(RowAction::More);
                        }
                    });
                }
            });
        match action {
            Some(RowAction::Select(i)) => self.select(i),
            Some(RowAction::Preview(i)) => self.toggle_preview(i),
            Some(RowAction::Seek(secs)) => self.player.seek_preview(secs),
            Some(RowAction::Open(path)) => {
                self.open_request = Some(path);
                self.close();
            }
            Some(RowAction::More) => self.start_search(true),
            None => {}
        }
        if !self.results.is_empty() {
            ui.label(
                RichText::new(tr(
                    "▶ plays the audio here to check the version before transcribing. YouTube's terms only \
                     allow downloading with permission from YouTube and the rights holders: use it for personal \
                     study. The audio stays in the app's cache.",
                    "▶ toca o áudio aqui para conferir a versão antes de transcrever. Os termos do YouTube só \
                     permitem baixar com autorização dele e dos donos dos direitos: use para estudo pessoal. \
                     O áudio fica só no cache do app.",
                ))
                .small()
                .weak(),
            );
        }
    }

    /// One search result: thumbnail, title, channel and details, a play
    /// button, and the preview's position while it plays.
    fn result_row(&self, ui: &mut Ui, i: usize) -> Option<RowAction> {
        let video = &self.results[i];
        let selected = self.selected == Some(i);
        let existing = self.existing.get(&video.id);
        let loading = self.preview_load.as_ref().filter(|l| l.id == video.id);
        let loaded = self.preview.as_ref().filter(|p| p.id == video.id);
        let mut action = None;
        let row = ui.scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
            let (_, preview_clicked) = egui::containers::Sides::new().shrink_left().show(ui, |ui| {
                remote_image(ui, &video.thumbnail_url(), Vec2::new(80.0, 45.0));
                let info_width = (ui.available_width() - 72.0).max(40.0);
                ui.vertical(|ui| {
                    // Reserve the play button's column even for a long title.
                    ui.set_width(info_width);
                    let title = RichText::new(&video.title);
                    ui.add(egui::Label::new(if selected { title.strong() } else { title }).wrap());
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let channel = if video.is_verified() {
                            format!("{} ✔", video.channel_name())
                        } else {
                            video.channel_name().to_string()
                        };
                        ui.label(RichText::new(channel).small().weak());
                        if let Some(d) = video.duration {
                            ui.label(RichText::new("·").small().weak());
                            match self.duration_hint.filter(|h| (d - h).abs() > DURATION_WARNING_SECS) {
                                Some(hint) => {
                                    ui.label(RichText::new(format_secs(d)).small().color(ui.visuals().warn_fg_color))
                                        .on_hover_text(trf!(
                                            "The song on Spotify is {} long: this may be live or have an intro.",
                                            "A música no Spotify tem {}: pode ser ao vivo ou ter introdução.",
                                            format_secs(hint)
                                        ));
                                }
                                None => {
                                    ui.label(RichText::new(format_secs(d)).small().weak());
                                }
                            }
                        }
                        if let Some(views) = video.view_count {
                            ui.label(RichText::new(format!("· {}", format_views(views))).small().weak());
                        }
                        if video.is_official_audio() {
                            ui.label(
                                RichText::new(tr("official audio", "áudio oficial")).small().color(Color32::from_rgb(110, 190, 120)),
                            )
                            .on_hover_text(tr(
                                "The studio recording uploaded by the label: the best to transcribe.",
                                "A gravação de estúdio enviada pela gravadora: a melhor para transcrever.",
                            ));
                        }
                        if let Some(path) = existing {
                            ui.label(RichText::new(tr("✔ has a tab", "✔ já tem tab")).small().color(Color32::from_rgb(110, 170, 230)));
                            if ui.small_button(tr("Open tab", "Abrir tab")).on_hover_text(path.display().to_string()).clicked() {
                                action = Some(RowAction::Open(path.clone()));
                            }
                        }
                    });
                });
            }, |ui| {
                // Reserve the play/progress control before laying out a long title.
                if let Some(load) = loading {
                    ui.label(RichText::new(format!("{:.0}%", load.progress * 100.0)).small().weak());
                    ui.spinner();
                    false
                } else {
                    let playing = loaded.is_some() && self.player.status().previewing();
                    let (icon, tip) = if playing {
                        ("⏸", tr("Pause", "Pausar"))
                    } else if loaded.is_some() {
                        ("▶", tr("Resume", "Continuar"))
                    } else {
                        ("▶", tr("Listen here (downloads the audio, ~3 s)", "Ouvir aqui (baixa o áudio, ~3 s)"))
                    };
                    ui.button(RichText::new(icon).size(16.0)).on_hover_text(tip).clicked()
                }
            });
            if preview_clicked {
                action = Some(RowAction::Preview(i));
            }
            if let Some(loaded) = loaded {
                let mut pos = self.player.status().preview_secs().min(loaded.duration);
                if preview_seek(ui, &mut pos, loaded.duration).changed() {
                    action = Some(RowAction::Seek(pos));
                }
            }
        });
        if selected {
            ui.painter().rect_stroke(
                row.response.rect.expand(2.0),
                3.0,
                (1.0, ui.visuals().selection.stroke.color),
                egui::StrokeKind::Outside,
            );
        }
        if action.is_none() && row.response.clicked() {
            action = Some(RowAction::Select(i));
        }
        if row.response.double_clicked() {
            action = Some(RowAction::Preview(i));
        }
        ui.add_space(4.0);
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_panel() -> TranscribePanel {
        TranscribePanel::new(SongPlayer::new())
    }

    #[test]
    fn compact_recording_fields_keep_each_label_with_its_value() {
        use crate::frontend::ui::tab_start::row_test::{frame, text_rect};
        let ctx = egui::Context::default();
        let (mut artist, mut song) = (String::from("A band"), String::from("A tune"));
        let mut draw = || frame(&ctx, 320.0, vec![], |ui| recording_fields(ui, &mut artist, &mut song));
        draw(); // egui Grid measures its columns on the first pass.
        let out = draw();
        let artist = text_rect(&out, "Artist:");
        let song = text_rect(&out, "Song:");
        assert!(song.top() > artist.bottom());
        for (label, value) in [(artist, "A band"), (song, "A tune")] {
            let value = text_rect(&out, value);
            assert!((value.center().y - label.center().y).abs() < 2.0);
            assert!(value.left() > label.right());
        }
    }

    #[test]
    fn phone_query_names_the_remote_action_and_preserves_enter_and_clear() {
        use crate::frontend::ui::tab_start::row_test::{click, frame, key, text_rect};
        let ctx = egui::Context::default();
        let mut panel = new_panel();
        panel.ytdlp = Some(PathBuf::from("unused")); // Exercise submission intent, not a worker.
        panel.focus_query = true;
        panel.ytdlp_checked = true;
        panel.set_query_on_page(true);
        let page = frame(&ctx, 320.0, vec![], |ui| panel.search_bar(ui));
        text_rect(&page, "Search YouTube");
        let draw = |panel: &mut TranscribePanel, events| {
            let mut submit = false;
            let output = frame(&ctx, 320.0, events, |ui| submit |= panel.query_row(ui, "Song"));
            (submit, output)
        };
        let (submit, typed) = draw(&mut panel, vec![egui::Event::Text("One".into())]);
        assert_eq!(panel.query(), "One");
        assert!(!submit, "typing only changes the local filter");
        let field = ctx.read_response(ctx.memory(|m| m.focused()).unwrap()).unwrap().rect;
        let search = text_rect(&typed, "Search YouTube");
        let clear = text_rect(&typed, "Clear");
        assert!(search.top() > field.bottom() && clear.top() > field.bottom());
        assert!(draw(&mut panel, vec![key(Key::Enter)]).0);
        assert!(draw(&mut panel, click(search.center())).0);
        assert!(!draw(&mut panel, click(clear.center())).0);
        assert!(panel.query().is_empty());

        panel.set_query_on_page(false);
        panel.source = Source::YouTube;
        panel.open = true;
        let form = frame(&ctx, 320.0, vec![], |ui| {
            assert!(panel.ui(ui, &mut AppSettings::default()).is_none());
        });
        text_rect(&form, "Search YouTube");
    }

    #[test]
    fn preview_rail_fits_after_the_clock_and_accepts_keyboard_seek() {
        use crate::frontend::ui::tab_start::row_test::{frame, key};
        let ctx = egui::Context::default();
        let mut pos = 0.0;
        frame(&ctx, 280.0, vec![], |ui| {
            let right = ui.max_rect().right();
            let rail = preview_seek(ui, &mut pos, 3600.0);
            assert!((rail.rect.right() - right).abs() < 1.0);
            assert!(rail.rect.width() > style::TOUCH_TARGET);
            rail.request_focus();
        });
        frame(&ctx, 280.0, vec![key(Key::ArrowRight)], |ui| {
            assert!(preview_seek(ui, &mut pos, 3600.0).changed());
        });
        assert!(pos > 0.0);
        frame(&ctx, 1000.0, vec![], |ui| {
            assert!((preview_seek(ui, &mut pos, 3600.0).rect.width() - 320.0).abs() < 1.0);
        });
    }

    #[test]
    fn form_renders_and_prefills_from_spotify_then_file_name() {
        let mut panel = new_panel();
        panel.ytdlp = Some(PathBuf::from("/x/yt-dlp"));
        panel.open = true;
        assert!(panel.prefill(
            Some("One".into()),
            Some("Metallica".into()),
            Some("t1".into()),
            Some(446.0)
        ));
        assert_eq!(panel.query, "Metallica One");
        assert_eq!(panel.source, Source::YouTube);
        panel.source = Source::File;
        panel.set_audio(PathBuf::from("/m/01 - Other - Name.mp3"));
        assert_eq!(
            (panel.artist.as_str(), panel.title.as_str()),
            ("Metallica", "One")
        );
        let mut blank = new_panel();
        blank.set_audio(PathBuf::from("/m/Band - Song.flac"));
        assert_eq!(
            (blank.artist.as_str(), blank.title.as_str()),
            ("Band", "Song")
        );

        let ctx = egui::Context::default();
        for source in [Source::File, Source::YouTube] {
            panel.source = source;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(panel.ui(ui, &mut AppSettings::default()).is_none());
                });
            });
        }
    }

    #[test]
    fn disconnected_workers_are_retriable_without_losing_the_request() {
        let mut panel = new_panel();
        panel.open = true;
        panel.set_audio("Artist - Song.wav".into());
        let (tx, rx) = unbounded();
        panel.job = Some(Job { rx, title: "Song".into(), progress: None, cancel: Arc::default() });
        assert!(panel.poll().is_none() && panel.is_running(), "an empty but connected channel is not a failure");
        drop(tx);
        assert!(panel.poll().is_none() && !panel.is_running() && panel.ready());
        assert!(panel.error.take().is_some());

        let (tx, rx) = unbounded();
        panel.searching = Some(Search { rx, append: false });
        drop(tx);
        panel.poll_search();
        assert!(panel.searching.is_none() && panel.error.take().is_some());

        let (tx, rx) = unbounded();
        tx.send(PreviewMsg::Progress(0.5)).unwrap();
        panel.preview_load = Some(PreviewLoad { id: "aaaaaaaaaaa".into(), rx, cancel: Arc::default(), progress: 0.0 });
        drop(tx);
        panel.poll_preview();
        assert!(!panel.has_preview() && panel.error.is_some());
    }

    #[test]
    fn file_form_and_model_options_fit_a_phone() {
        let ctx = egui::Context::default();
        let mut panel = new_panel();
        panel.open = true;
        panel.source = Source::File;
        let mut settings = AppSettings::default();
        let mut applied = None;
        let mut overflow = 0.0;
        for _ in 0..3 {
            let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(360.0, 844.0))), ..Default::default() };
            let _ = ctx.run(raw, |ctx| {
                style::apply(ctx, &settings.ui, true, &mut applied);
                egui::CentralPanel::default().show(ctx, |ui| {
                    let right = ui.max_rect().right();
                    panel.ui(ui, &mut settings);
                    panel.options_ui(ui, &mut settings); // also cover expanded controls
                    overflow = ui.min_rect().right() - right;
                });
            });
        }
        assert!(overflow <= 1.0, "form exceeded the phone width by {overflow} pt");
    }

    #[test]
    fn choosing_a_video_fills_names_unless_spotify_did() {
        let video = Video {
            id: "M4uG1MmZVl0".into(),
            title: "Tempo Perdido".into(),
            channel: Some("Legião Urbana - Topic".into()),
            duration: Some(303.0),
            ..Default::default()
        };
        let mut panel = new_panel();
        panel.results = vec![video.clone()];
        panel.select(0);
        assert_eq!(
            (panel.artist.as_str(), panel.title.as_str()),
            ("Legião Urbana", "Tempo Perdido")
        );
        panel.ytdlp = Some(PathBuf::from("/x/yt-dlp"));
        panel.source = Source::YouTube;
        assert!(panel.ready());

        let mut from_spotify = new_panel();
        from_spotify.spotify_track_id = Some("t".into());
        from_spotify.title = "Tempo Perdido - Remastered".into();
        from_spotify.artist = "Legião Urbana".into();
        from_spotify.results = vec![video];
        from_spotify.select(0);
        assert_eq!(from_spotify.title, "Tempo Perdido - Remastered");
    }

    fn yt(id: &str, title: &str) -> Video {
        Video {
            id: id.into(),
            title: title.into(),
            channel: Some("Metallica".into()),
            duration: Some(447.0),
            ..Default::default()
        }
    }

    #[test]
    fn spotify_prefill_with_ytdlp_discards_the_old_file_video_and_preview() {
        let mut panel = new_panel();
        panel.ytdlp = Some("/unused/yt-dlp".into());
        panel.results = vec![yt("aaaaaaaaaaa", "Old video")];
        panel.select(0);
        let audio = Arc::new(DecodedAudio { samples: vec![0.0; 2], sample_rate: 48_000 });
        panel.preview = Some(LoadedPreview { id: panel.results[0].id.clone(), duration: audio.duration_secs() });
        panel.player.start_preview(audio, 0.0); // In-memory player, no output stream.
        let (tx, rx) = crossbeam::channel::bounded(1);
        panel.searching = Some(Search { rx, append: true });
        panel.set_audio("Old artist - Old file.flac".into());
        assert!(panel.ready());

        assert!(panel.prefill(Some("New song".into()), Some("New artist".into()), Some("new-id".into()), Some(120.0)));
        assert!(panel.searching.is_none(), "the new search must not wait for the old worker");
        // A worker finishing after the prefill must not add its old page.
        let _ = tx.send(Ok(SearchPage { videos: vec![yt("bbbbbbbbbbb", "Late video")], existing: HashMap::new() }));
        panel.poll_search();
        assert_eq!(panel.source, Source::YouTube);
        assert_eq!(panel.query(), "New artist New song");
        assert_eq!(panel.spotify_track_id.as_deref(), Some("new-id"));
        assert_eq!(panel.duration_hint, Some(120.0));
        assert!(panel.audio_path.is_none());
        assert!(panel.results.is_empty() && panel.selected.is_none());
        assert!(!panel.has_preview() && !panel.player.status().previewing());
        assert!(!panel.ready());
    }

    #[test]
    fn spotify_prefill_without_ytdlp_waits_for_a_new_local_file() {
        let mut panel = new_panel();
        panel.set_audio("Old artist - Old file.flac".into());
        assert!(panel.ready());
        panel.source = Source::YouTube; // The last source choice is unavailable now.
        panel.query = "library filter".into();
        let cancel = Arc::new(AtomicBool::new(false));
        let (_tx, rx) = unbounded();
        panel.preview_load = Some(PreviewLoad { id: "aaaaaaaaaaa".into(), rx, cancel: cancel.clone(), progress: 0.5 });

        assert!(!panel.prefill(Some("New song".into()), Some("New artist".into()), Some("new-id".into()), None));
        assert_eq!(panel.source, Source::File);
        assert_eq!(panel.query(), "library filter"); // No YouTube search replaces it.
        assert!(panel.audio_path.is_none() && !panel.ready());
        assert!(cancel.load(Ordering::Relaxed) && !panel.has_preview());
        panel.set_audio("Other artist - New file.wav".into());
        assert!(panel.ready());
        assert_eq!(panel.spotify_track_id.as_deref(), Some("new-id"));
        assert_eq!((panel.artist.as_str(), panel.title.as_str()), ("New artist", "New song"));
    }

    #[test]
    fn clearing_search_discards_a_page_waiting_to_be_polled() {
        let mut panel = new_panel();
        panel.query = "old query".into();
        panel.results_query = panel.query.clone();
        panel.pending_search = true;
        panel.fetched = SEARCH_RESULTS;
        panel.existing.insert("aaaaaaaaaaa".into(), "old.gp5".into());
        let (tx, rx) = crossbeam::channel::bounded(1);
        panel.searching = Some(Search { rx, append: false });
        let page = SearchPage { videos: vec![yt("aaaaaaaaaaa", "Late video")], existing: panel.existing.clone() };
        tx.send(Ok(page)).unwrap();

        panel.clear_search();
        panel.poll_search();
        assert!(panel.results.is_empty() && panel.selected.is_none());
        assert!(panel.searching.is_none() && !panel.pending_search);
        assert!(panel.results_query.is_empty() && !panel.more_results && panel.existing.is_empty());
        assert_eq!(panel.fetched, 0);
    }

    #[test]
    fn switching_unlinked_local_files_refreshes_the_names_not_the_library_query() {
        let mut panel = new_panel();
        panel.ytdlp = Some("/unused/yt-dlp".into());
        panel.query = "library filter".into();
        assert!(!panel.prefill(None, None, None, None));
        panel.source = Source::File;
        panel.set_audio("First artist - First song.wav".into());
        panel.set_audio("Second artist - Second song.flac".into());
        assert_eq!((panel.artist.as_str(), panel.title.as_str()), ("Second artist", "Second song"));
        panel.title = "Edited title".into();
        panel.set_audio("Second artist - Second song.flac".into());
        assert_eq!(panel.title, "Edited title");
        assert_eq!(panel.query(), "library filter");
    }

    fn render(panel: &mut TranscribePanel) {
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(panel.ui(ui, &mut AppSettings::default()).is_none());
            });
        });
    }

    #[test]
    fn views_are_written_like_youtube_does() {
        let pt = |views| views_text(views, Language::Portuguese);
        assert_eq!(pt(1), "1 visualização");
        assert_eq!(pt(532), "532 visualizações");
        assert_eq!(pt(12_400), "12 mil visualizações");
        assert_eq!(pt(1_619_070), "1,6 mi de visualizações");
        assert_eq!(pt(2_000_000), "2 mi de visualizações");
        assert_eq!(pt(394_547_030), "394 mi de visualizações");
        assert_eq!(pt(1_290_000_000), "1,2 bi de visualizações");
        let en = |views| views_text(views, Language::English);
        assert_eq!(en(1), "1 view");
        assert_eq!(en(532), "532 views");
        assert_eq!(en(1_500), "1.5K views");
        assert_eq!(en(12_400), "12K views");
        assert_eq!(en(1_619_070), "1.6M views");
        assert_eq!(en(2_000_000), "2M views");
        assert_eq!(en(394_547_030), "394M views");
        assert_eq!(en(1_290_000_000), "1.2B views");
        assert_eq!(format_views(12_400), "12K views", "tests run in English");
    }

    #[test]
    fn more_results_are_appended_without_duplicates() {
        let mut panel = new_panel();
        panel.results_query = "metallica one".into();
        panel.fetched = SEARCH_RESULTS;
        let existing = HashMap::from([("bbbbbbbbbbb".to_string(), PathBuf::from("/r/One.gp5"))]);
        panel.add_results(
            SearchPage { videos: vec![yt("aaaaaaaaaaa", "One"), yt("bbbbbbbbbbb", "One (Live)")], existing },
            false,
        );
        assert_eq!(panel.selected, Some(0));
        assert!(panel.more_results);
        panel.select(1);
        panel.fetched += SEARCH_RESULTS;
        panel.add_results(
            SearchPage {
                videos: vec![yt("bbbbbbbbbbb", "One (Live)"), yt("ccccccccccc", "One (Demo)")],
                existing: panel.existing.clone(),
            },
            true,
        );
        let ids: Vec<&str> = panel.results.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(ids, ["aaaaaaaaaaa", "bbbbbbbbbbb", "ccccccccccc"]);
        assert_eq!(panel.selected, Some(1), "loading more keeps the choice");
        // A page with nothing new ends the list.
        panel.add_results(SearchPage { videos: vec![yt("ccccccccccc", "One (Demo)")], existing: HashMap::new() }, true);
        assert!(!panel.more_results);
        assert!(panel.error.is_some());
        // A pasted link has no further pages.
        let mut link = new_panel();
        link.results_query = "https://youtu.be/aaaaaaaaaaa".into();
        link.add_results(SearchPage { videos: vec![yt("aaaaaaaaaaa", "One")], existing: HashMap::new() }, false);
        assert!(!link.more_results);
    }

    #[test]
    fn results_with_a_preview_and_an_existing_tab_render() {
        let mut panel = new_panel();
        panel.open = true;
        panel.source = Source::YouTube;
        panel.ytdlp = Some(PathBuf::from("/x/yt-dlp"));
        panel.duration_hint = Some(300.0);
        let mut official = yt("aaaaaaaaaaa", "One (Remastered)");
        official.description = Some("Provided to YouTube by Blackened Recordings".into());
        official.view_count = Some(34_000_000);
        official.channel_is_verified = Some(true);
        panel.results = vec![official, yt("bbbbbbbbbbb", "One (Live)")];
        panel.existing.insert("bbbbbbbbbbb".into(), PathBuf::from("/r/One.gp5"));
        panel.more_results = true;
        panel.select(0);
        let clip = Arc::new(DecodedAudio { samples: vec![0.0; 4800], sample_rate: 48_000 });
        panel.player.start_preview(clip, 0.0);
        panel.preview = Some(LoadedPreview { id: "aaaaaaaaaaa".into(), duration: 0.1 });
        render(&mut panel);
        // The play button on the loaded row pauses and resumes it.
        panel.toggle_preview(0);
        assert!(!panel.player.status().previewing());
        panel.toggle_preview(0);
        assert!(panel.player.status().previewing());
        // Choosing the video that already has a tab offers to redo it.
        panel.select(1);
        render(&mut panel);
        // Closing stops the preview.
        panel.close();
        assert!(!panel.player.status().previewing());
        assert!(panel.preview.is_none());
    }

    #[test]
    fn a_new_search_ranks_against_the_query_unless_it_names_the_song() {
        let mut panel = new_panel();
        // A previous choice filled the names; a different query must not be
        // ranked against them.
        panel.title = "Tempo Perdido".into();
        panel.artist = "Legião Urbana".into();
        panel.query = "metallica one".into();
        assert_eq!(panel.ranking_names("metallica one"), ("metallica one".into(), String::new()));
        // Spotify's names (with a decorated title) are used for their own search.
        panel.title = "One - Remastered".into();
        panel.artist = "Metallica".into();
        assert_eq!(panel.ranking_names("Metallica One"), ("One - Remastered".into(), "Metallica".into()));
        panel.ytdlp = Some(PathBuf::from("/nonexistent/yt-dlp"));
        panel.start_search(false);
        assert!(panel.searching.is_some());
        assert_eq!(panel.results_query, "metallica one");
        assert_eq!(panel.fetched, SEARCH_RESULTS);
        // Only one search at a time.
        panel.start_search(true);
        assert_eq!(panel.fetched, SEARCH_RESULTS);
    }

    #[test]
    fn engines_summary_names_the_separator_and_models() {
        let none = InstalledModels::default();
        assert_eq!(
            engines_summary(Language::English, None, &none, GuitarModel::Electric, Fingering::Learned),
            "Separation: none · notes: Basic Pitch · beats: simple detector · fingering: Viterbi"
        );
        assert_eq!(
            engines_summary(Language::Portuguese, None, &none, GuitarModel::Electric, Fingering::Learned),
            "Separação: nenhuma · notas: Basic Pitch · tempos: detector simples · dedilhado: Viterbi"
        );
        let all = InstalledModels {
            guitar_crnn: true,
            electric_crnn: true,
            beat_tracker: Some(transcribe::beat_net::FINAL_ENGINE_NAME),
            fingering_tagger: true,
        };
        let roformer = Separator::BsRoformer(separation::Roformer {
            python: "/p".into(),
            runner: "/r".into(),
            msst: "/m".into(),
            config: "/c".into(),
            checkpoint: "/k".into(),
        });
        assert_eq!(
            engines_summary(Language::English, Some(&roformer), &all, GuitarModel::Electric, Fingering::Learned),
            "Separation: BS-RoFormer · notes: electric CRNN (local fine-tune) · beats: Beat This! final0 \
             · fingering: learned"
        );
        assert_eq!(
            engines_summary(Language::Portuguese, Some(&roformer), &all, GuitarModel::Electric, Fingering::Learned),
            "Separação: BS-RoFormer · notas: CRNN elétrica (ajuste local) · tempos: Beat This! final0 \
             · dedilhado: aprendido"
        );
        let demucs = Separator::Demucs("/d".into());
        let small = InstalledModels {
            electric_crnn: false,
            beat_tracker: Some(transcribe::beat_net::SMALL_ENGINE_NAME),
            ..all
        };
        // The electric choice falls back to GAPS when that file is gone.
        assert_eq!(
            engines_summary(Language::English, Some(&demucs), &small, GuitarModel::Electric, Fingering::Viterbi),
            "Separation: Demucs · notes: CRNN GAPS · beats: Beat This! small0 · fingering: Viterbi"
        );
        assert_eq!(
            engines_summary(Language::Portuguese, Some(&demucs), &small, GuitarModel::Electric, Fingering::Viterbi),
            "Separação: Demucs · notas: CRNN GAPS · tempos: Beat This! small0 · dedilhado: Viterbi"
        );
    }

    #[test]
    fn model_choice_renders_when_the_electric_model_is_installed() {
        let mut panel = new_panel();
        panel.open = true;
        panel.models.electric_crnn = true;
        let mut settings = AppSettings {
            transcription_guitar_model: GuitarModel::Electric,
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(panel.ui(ui, &mut settings).is_none());
            });
        });
        assert_eq!(settings.transcription_guitar_model, GuitarModel::Electric);
    }

    #[test]
    fn starting_without_audio_reports_an_error() {
        let mut panel = new_panel();
        panel.source = Source::File;
        panel.start(&AppSettings {
            tab_repository_dir: Some(PathBuf::from("/tmp/x")),
            ..Default::default()
        });
        assert!(panel.error.is_some());
        assert!(!panel.is_running());
        panel.source = Source::YouTube;
        panel.start(&AppSettings {
            tab_repository_dir: Some(PathBuf::from("/tmp/x")),
            ..Default::default()
        });
        assert!(!panel.is_running());
    }

    #[test]
    fn clearing_the_page_search_closes_the_youtube_form_but_not_a_file_one() {
        let mut panel = new_panel();
        panel.set_query_on_page(true);
        panel.open = true;
        panel.source = Source::YouTube;
        panel.query = "metallica one".into();
        panel.results = vec![yt("aaaaaaaaaaa", "One")];
        panel.selected = Some(0);
        panel.clear_search();
        assert!(!panel.open);
        assert!(panel.query().is_empty() && panel.results.is_empty() && panel.selected.is_none());

        panel.open = true;
        panel.source = Source::File;
        panel.query = "x".into();
        panel.clear_search();
        assert!(panel.open, "a file picked to transcribe stays");
    }

    #[test]
    fn options_summary_names_what_will_be_made() {
        let mut panel = new_panel();
        panel.separator = None;
        let (summary, missing) = panel.options_summary(&AppSettings::default());
        assert!(summary.starts_with("guitar and bass from the mix"), "{summary}");
        assert!(summary.contains(" · no separation"), "{summary}");
        assert!(missing);
    }

    #[test]
    fn instruments_are_detected_with_separation_in_both_languages() {
        assert!(instruments_text(Language::English, true).0.contains("detected"));
        assert!(instruments_text(Language::Portuguese, true).0.contains("bateria"));
        assert!(instruments_text(Language::Portuguese, false).0.contains("sem separação"));
    }
}
