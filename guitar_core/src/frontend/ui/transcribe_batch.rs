//! Transcribing a list of songs one after another ("Transcribe all" on a
//! Spotify list). For each song the worker searches YouTube, takes the
//! best-ranked video ([`youtube::rank`], which weighs the Spotify length)
//! and transcribes it with the transcription form's options.
//!
//! A song whose best video is more than [`DURATION_WARNING_SECS`] longer or
//! shorter than on Spotify is skipped (likely a live take or a video with an
//! intro: better picked by hand in the form). A video that already has a tab
//! isn't transcribed again; its tab is linked to the song.
//!
//! One worker thread runs the whole list, so it keeps going whatever page is
//! open; [`BatchJob::poll`] collects the results and links each tab to its
//! Spotify track without replacing a valid link (`AppSettings::spotify_tab_links`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossbeam::channel::{Receiver, Sender, TryRecvError, unbounded};
use eframe::egui::{self, RichText, Ui};

use crate::frontend::ui::transcribe::DURATION_WARNING_SECS;
use crate::shared::i18n::tr;
use crate::shared::settings::{AppSettings, save_settings};
use crate::shared::tab::repository::youtube_tabs;
use crate::transcribe::youtube::{self, Video};
use crate::transcribe::{self, Progress, Request};
use crate::trf;

/// Search results ranked per song.
const SEARCH_RESULTS: usize = 10;
const CANCELLED: &str = "cancelado";

/// A song to transcribe.
#[derive(Clone, Debug, PartialEq)]
pub struct BatchItem {
    pub title: String,
    pub artist: String,
    pub spotify_track_id: Option<String>,
    /// Length on Spotify, to pick the right video.
    pub duration_secs: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Transcribed(PathBuf),
    /// The chosen video had been transcribed before.
    Existing(PathBuf),
    Skipped(String),
    Failed(String),
}

impl Outcome {
    fn tab(&self) -> Option<&Path> {
        match self {
            Outcome::Transcribed(path) | Outcome::Existing(path) => Some(path),
            _ => None,
        }
    }
}

enum Msg {
    Started(usize),
    Progress(Progress),
    Finished(usize, Outcome),
    Done,
}

fn format_secs(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// The video to transcribe for `item` among search results, or why the
/// song is left out.
pub(crate) fn pick_video(videos: Vec<Video>, item: &BatchItem) -> Result<Video, Outcome> {
    let best = youtube::rank(videos, &item.title, &item.artist, item.duration_secs)
        .into_iter()
        .next()
        .ok_or_else(|| Outcome::Failed(tr("nothing found on YouTube", "nada encontrado no YouTube").into()))?;
    if let (Some(hint), Some(length)) = (item.duration_secs, best.duration)
        && (length - hint).abs() > DURATION_WARNING_SECS
    {
        return Err(Outcome::Skipped(trf!(
            "the best video ({}) is {} long and the song on Spotify {}: pick the video by hand",
            "o vídeo mais provável ({}) tem {} e a música no Spotify {}: escolha o vídeo à mão",
            best.title,
            format_secs(length),
            format_secs(hint)
        )));
    }
    Ok(best)
}

fn transcribe_one(
    ytdlp: &Path,
    template: &Request,
    item: &BatchItem,
    existing: &mut HashMap<String, PathBuf>,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Outcome {
    let skipped = || Outcome::Skipped(tr("skipped by you", "pulada por você").into());
    if cancel.load(Ordering::Relaxed) {
        return skipped();
    }
    let query = format!("{} {}", item.artist, item.title).trim().to_string();
    let videos = match youtube::search_page(ytdlp, &query, 0, SEARCH_RESULTS) {
        _ if cancel.load(Ordering::Relaxed) => return skipped(),
        Ok(videos) => videos,
        Err(e) => return Outcome::Failed(e),
    };
    let video = match pick_video(videos, item) {
        Ok(video) => video,
        Err(outcome) => return outcome,
    };
    if let Some(path) = existing.get(&video.id) {
        return Outcome::Existing(path.clone());
    }
    let request = Request {
        title: item.title.clone(),
        artist: item.artist.clone(),
        spotify_track_id: item.spotify_track_id.clone(),
        ..template.clone()
    };
    match transcribe::run_youtube(ytdlp, &video.id, request, progress, cancel) {
        Ok(output) => {
            existing.insert(video.id, output.tab_path.clone());
            Outcome::Transcribed(output.tab_path)
        }
        Err(e) if e == CANCELLED => skipped(),
        Err(e) => Outcome::Failed(e),
    }
}

/// The worker can be a song ahead of the UI. Never reuse or reset a song's flag.
struct BatchCancel {
    stopped: AtomicBool,
    by_item: Vec<AtomicBool>,
}

impl BatchCancel {
    fn begin(&self, index: usize) -> Option<&AtomicBool> {
        (!self.stopped.load(Ordering::Relaxed)).then(|| &self.by_item[index])
    }

    fn skip(&self, displayed: usize) {
        self.by_item[displayed].store(true, Ordering::Relaxed);
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        // Also reach any item that already passed the stop check in `begin`.
        for flag in &self.by_item {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

fn work(
    ytdlp: PathBuf,
    template: Request,
    items: Vec<BatchItem>,
    tx: Sender<Msg>,
    cancel: Arc<BatchCancel>,
) {
    let mut existing = youtube_tabs(&template.output_dir);
    for (index, item) in items.iter().enumerate() {
        let Some(flag) = cancel.begin(index) else { break };
        let _ = tx.send(Msg::Started(index));
        let progress_tx = tx.clone();
        let mut report = |p| {
            let _ = progress_tx.send(Msg::Progress(p));
        };
        let outcome = transcribe_one(&ytdlp, &template, item, &mut existing, &mut report, flag);
        let _ = tx.send(Msg::Finished(index, outcome));
    }
    let _ = tx.send(Msg::Done);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BatchState {
    Running,
    Done,
    Interrupted,
}

/// A list being transcribed, or its summary once it's over.
pub struct BatchJob {
    items: Vec<BatchItem>,
    outcomes: Vec<Option<Outcome>>,
    rx: Receiver<Msg>,
    cancel: Arc<BatchCancel>,
    current: Option<usize>,
    progress: Option<Progress>,
    state: BatchState,
}

impl BatchJob {
    /// Starts the worker. `template` holds the options; its title, artist
    /// and Spotify ID are replaced by each item's.
    pub fn start(ytdlp: PathBuf, template: Request, items: Vec<BatchItem>) -> Self {
        let (job, tx) = Self::pending(items.clone());
        let cancel = job.cancel.clone();
        std::thread::spawn(move || work(ytdlp, template, items, tx, cancel));
        job
    }

    fn pending(items: Vec<BatchItem>) -> (Self, Sender<Msg>) {
        let (tx, rx) = unbounded();
        let job = Self {
            outcomes: vec![None; items.len()],
            cancel: Arc::new(BatchCancel {
                stopped: AtomicBool::new(false),
                by_item: (0..items.len()).map(|_| AtomicBool::new(false)).collect(),
            }),
            items,
            rx,
            current: None,
            progress: None,
            state: BatchState::Running,
        };
        (job, tx)
    }

    pub fn is_running(&self) -> bool {
        self.state == BatchState::Running
    }

    /// Collects the worker's messages and links each tab to its Spotify
    /// track. Call every frame, on any page.
    pub fn poll(&mut self, settings: &mut AppSettings) {
        if self.collect(settings) {
            save_settings(settings);
        }
    }

    /// [`Self::poll`] without saving; true when links changed.
    fn collect(&mut self, settings: &mut AppSettings) -> bool {
        if !self.is_running() {
            return false;
        }
        let mut linked = false;
        self.state = loop {
            match self.rx.try_recv() {
                Ok(Msg::Started(index)) => {
                    self.current = Some(index);
                    self.progress = None;
                }
                Ok(Msg::Progress(p)) => self.progress = Some(p),
                Ok(Msg::Finished(index, outcome)) => {
                    // A manual link may have been made since this song was queued.
                    if let (Some(tab), Some(id)) = (
                        outcome.tab(),
                        self.items.get(index).and_then(|i| i.spotify_track_id.as_ref()),
                    ) && settings.spotify_tab_links.get(id)
                        .is_none_or(|old| old.as_path() != tab && !old.is_file())
                    {
                        settings.spotify_tab_links.insert(id.clone(), tab.to_path_buf());
                        linked = true;
                    }
                    if let Some(slot) = self.outcomes.get_mut(index) {
                        *slot = Some(outcome);
                    }
                    self.current = None;
                    self.progress = None;
                }
                Ok(Msg::Done) => break BatchState::Done,
                Err(TryRecvError::Empty) => return linked,
                Err(TryRecvError::Disconnected) => break BatchState::Interrupted,
            }
        };
        self.current = None;
        self.progress = None;
        linked
    }

    fn count(&self, matches: fn(&Outcome) -> bool) -> usize {
        self.outcomes.iter().flatten().filter(|o| matches(o)).count()
    }

    fn tally(&self) -> String {
        let made = self.count(|o| matches!(o, Outcome::Transcribed(_)));
        let existing = self.count(|o| matches!(o, Outcome::Existing(_)));
        let skipped = self.count(|o| matches!(o, Outcome::Skipped(_)));
        let failed = self.count(|o| matches!(o, Outcome::Failed(_)));
        trf!(
            "{made} new tabs · {existing} already had one · {skipped} skipped · {failed} failed",
            "{made} tabs novas · {existing} já tinham · {skipped} puladas · {failed} com erro"
        )
    }

    fn summary_title(&self) -> String {
        if self.cancel.stopped.load(Ordering::Relaxed) {
            let processed = self.outcomes.iter().flatten().count();
            let total = self.items.len();
            trf!("Batch stopped: {processed} of {total} processed", "Lote interrompido: {processed} de {total} processadas")
        } else if self.outcomes.iter().flatten().any(|o| matches!(o, Outcome::Failed(_))) {
            tr("Batch finished with errors", "Lote concluído com erros").into()
        } else {
            tr("Transcribe all: done", "Transcrever todas: terminado").into()
        }
    }

    /// Draws the progress, or the summary when over. Returns true when the
    /// user closes the summary.
    pub fn ui(&mut self, ui: &mut Ui) -> bool {
        let mut close = false;
        let total = self.items.len();
        ui.group(|ui| {
            if self.is_running() {
                ui.ctx().request_repaint_after(Duration::from_millis(250));
                let done = self.outcomes.iter().flatten().count();
                let stopping = self.cancel.stopped.load(Ordering::Relaxed);
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    let song = self.current.and_then(|i| self.items.get(i));
                    let text = match song {
                        _ if self.cancel.stopped.load(Ordering::Relaxed) => tr("Stopping… completed tabs are kept.", "Interrompendo… as tabs concluídas serão mantidas.").to_string(),
                        Some(item) => {
                            let stage = self
                                .progress
                                .map(|p| p.stage.label())
                                .unwrap_or(tr("searching YouTube", "buscando no YouTube"));
                            trf!(
                                "Transcribing all: {} of {total} · \"{}\": {stage}...",
                                "Transcrevendo todas: {} de {total} · \"{}\": {stage}...",
                                done + 1,
                                item.title
                            )
                        }
                        None => tr("Transcribing all...", "Transcrevendo todas...").to_string(),
                    };
                    ui.label(RichText::new(text).strong());
                    if !stopping {
                        // A press on one song must not become a click on the next frame's song.
                        ui.push_id(("skip", self.current), |ui| {
                            if let Some(index) = self.current
                                && ui.button(tr("Skip this one", "Pular esta"))
                                    .on_hover_text(tr("Cancels this song and goes on with the next", "Cancela esta música e segue para a próxima"))
                                    .clicked()
                            {
                                self.cancel.skip(index);
                            }
                        });
                        if ui.button(tr("Cancel all", "Cancelar todas"))
                            .on_hover_text(tr("The tabs already made are kept", "As tabs já feitas ficam"))
                            .clicked()
                        {
                            self.cancel.stop();
                        }
                    }
                });
                let current = self.progress.map(|p| p.overall).unwrap_or(0.0);
                let overall = (done as f32 + current) / total.max(1) as f32;
                ui.add(egui::ProgressBar::new(overall).show_percentage());
                ui.label(RichText::new(self.tally()).small().weak());
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(self.summary_title()).strong());
                    if ui.button(tr("Close", "Fechar")).clicked() {
                        close = true;
                    }
                });
                ui.label(self.tally());
                let not_started = self.outcomes.iter().filter(|o| o.is_none()).count();
                if not_started != 0 {
                    ui.label(trf!("Not started: {not_started}", "Não iniciadas: {not_started}"));
                }
            }
            let problems: Vec<(&BatchItem, &Outcome)> = self
                .items
                .iter()
                .zip(&self.outcomes)
                .filter_map(|(item, outcome)| match outcome {
                    Some(o @ (Outcome::Skipped(_) | Outcome::Failed(_))) => Some((item, o)),
                    _ => None,
                })
                .collect();
            if !problems.is_empty() {
                egui::CollapsingHeader::new(trf!(
                    "Skipped or failed ({})",
                    "Puladas ou com erro ({})",
                    problems.len()
                ))
                .id_salt("batch_problems")
                .default_open(!self.is_running())
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                        for (item, outcome) in problems {
                            let (reason, color) = match outcome {
                                Outcome::Failed(e) => (e.as_str(), ui.visuals().error_fg_color),
                                Outcome::Skipped(why) => (why.as_str(), ui.visuals().warn_fg_color),
                                _ => continue,
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(format!("{} – {}", item.artist, item.title)).strong());
                                ui.colored_label(color, reason);
                            });
                        }
                    });
                });
            }
        });
        close
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(id: &str, title: &str, channel: &str, duration: f64) -> Video {
        Video {
            id: id.into(),
            title: title.into(),
            channel: Some(channel.into()),
            duration: Some(duration),
            ..Default::default()
        }
    }

    fn item(duration: Option<f64>) -> BatchItem {
        BatchItem {
            title: "Tempo Perdido".into(),
            artist: "Legião Urbana".into(),
            spotify_track_id: Some("t".into()),
            duration_secs: duration,
        }
    }

    #[test]
    fn takes_the_best_ranked_video() {
        let videos = vec![
            video("live", "Legião Urbana - Tempo Perdido (Ao Vivo)", "Fan", 300.0),
            video("studio", "Legião Urbana - Tempo Perdido", "Legião Urbana", 302.0),
        ];
        assert_eq!(pick_video(videos, &item(Some(301.0))).unwrap().id, "studio");
    }

    #[test]
    fn skips_when_the_best_video_has_another_length() {
        let videos = vec![video("v", "Legião Urbana - Tempo Perdido", "Legião Urbana", 360.0)];
        assert!(matches!(pick_video(videos, &item(Some(301.0))), Err(Outcome::Skipped(_))));
        // Within the tolerance, or with no length to compare, it goes ahead.
        let videos = vec![video("v", "Legião Urbana - Tempo Perdido", "Legião Urbana", 305.0)];
        assert!(pick_video(videos, &item(Some(301.0))).is_ok());
        let videos = vec![video("v", "Legião Urbana - Tempo Perdido", "Legião Urbana", 360.0)];
        assert!(pick_video(videos, &item(None)).is_ok());
    }

    #[test]
    fn no_results_is_a_failure() {
        assert!(matches!(pick_video(Vec::new(), &item(None)), Err(Outcome::Failed(_))));
    }

    #[test]
    fn summary_distinguishes_failure_from_a_partially_stopped_batch() {
        use crate::frontend::ui::tab_start::row_test::{frame, text_rect};
        let (mut job, _tx) = BatchJob::pending(vec![item(None); 3]);
        job.outcomes = vec![Some(Outcome::Failed("offline".into())), None, None];
        job.state = BatchState::Done;
        assert_eq!(job.summary_title(), "Batch finished with errors");
        job.cancel.stopped.store(true, Ordering::Relaxed);
        let ctx = egui::Context::default();
        let output = frame(&ctx, 374.0, vec![], |ui| { job.ui(ui); });
        text_rect(&output, "Batch stopped: 1 of 3 processed");
        text_rect(&output, "Not started: 2");
    }

    #[test]
    fn finished_tabs_are_linked_to_their_spotify_tracks() {
        let (mut job, tx) = BatchJob::pending(vec![
            item(None),
            BatchItem { spotify_track_id: Some("u".into()), ..item(None) },
        ]);
        tx.send(Msg::Started(0)).unwrap();
        tx.send(Msg::Finished(0, Outcome::Transcribed(PathBuf::from("/repo/a.gp")))).unwrap();
        tx.send(Msg::Finished(1, Outcome::Skipped("x".into()))).unwrap();
        tx.send(Msg::Done).unwrap();
        let mut settings = AppSettings::default();
        assert!(job.collect(&mut settings));
        assert!(!job.is_running());
        assert_eq!(settings.spotify_tab_links.get("t"), Some(&PathBuf::from("/repo/a.gp")));
        assert!(!settings.spotify_tab_links.contains_key("u"));
        assert!(job.tally().contains('1'));
        drop(tx);
        assert!(!job.collect(&mut settings));
        assert_eq!(job.state, BatchState::Done, "disconnect after Done is normal");
    }

    #[test]
    fn a_manual_link_made_before_collection_wins() {
        // Only file existence matters; no tab, media or settings files are needed.
        let manual = std::env::current_exe().unwrap();
        let auto = PathBuf::from("batch.gp");
        for outcome in [Outcome::Transcribed(auto.clone()), Outcome::Existing(auto)] {
            let (mut job, tx) = BatchJob::pending(vec![item(None)]);
            tx.send(Msg::Finished(0, outcome.clone())).unwrap();
            let mut settings = AppSettings::default();
            settings.spotify_tab_links.insert("t".into(), manual.clone());
            assert!(!job.collect(&mut settings));
            assert_eq!(settings.spotify_tab_links.get("t"), Some(&manual));
            assert_eq!(job.outcomes, [Some(outcome)]);
        }
    }

    #[test]
    fn an_automatic_link_can_repair_a_stale_link() {
        let (mut job, tx) = BatchJob::pending(vec![item(None)]);
        let mut settings = AppSettings::default();
        let missing = std::env::current_exe().unwrap().join("missing.gp");
        settings.spotify_tab_links.insert("t".into(), missing);
        let tab = PathBuf::from("found.gp");
        tx.send(Msg::Finished(0, Outcome::Existing(tab.clone()))).unwrap();
        assert!(job.collect(&mut settings));
        assert_eq!(settings.spotify_tab_links.get("t"), Some(&tab));
    }
}
