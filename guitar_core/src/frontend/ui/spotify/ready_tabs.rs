//! Local-only projection of the loaded Liked Songs pages. Both index matching
//! and file existence checks run on a worker. No Spotify client, URL or player
//! handle is passed to it. Opening the unfiltered list incurs none of this work.

#[cfg(test)]
mod measure;
#[cfg(test)]
mod tests;

use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicUsize;

pub(super) struct ReadySong {
    pub(super) index: usize,
    pub(super) path: PathBuf,
}

/// Only the fields the matcher needs, not the artwork or full catalog rows.
struct Candidate {
    title: String,
    artists: Vec<String>,
    manual: Option<PathBuf>,
}

impl Candidate {
    fn from_track(track: &Track, links: &BTreeMap<String, PathBuf>) -> Self {
        Self {
            title: track.name.clone(),
            artists: track.artist_names(),
            manual: track.id.as_ref().and_then(|id| links.get(id)).cloned(),
        }
    }

    /// A linked file may have moved. Do not silently substitute a different
    /// arrangement when the player explicitly chose one. All songs still
    /// offers Change so they can repair that link.
    fn existing_tab<'a>(&'a self, library: &'a LibraryIndex) -> Option<&'a PathBuf> {
        self.manual
            .as_ref()
            .or_else(|| library.best_match(&self.title, &self.artists))
            .filter(|path| path.is_file())
    }
}

#[derive(Default)]
pub(super) struct ReadyTabs {
    enabled: bool,
    /// Number of loaded tracks already checked in their original order.
    checked: usize,
    rows: Vec<ReadySong>,
    // A scan snapshots the manual links. Changes (including ones made on the
    // Tabs page) invalidate previous results, even if the map length is equal.
    links: BTreeMap<String, PathBuf>,
    run: Option<Scan>,
}

struct Scan {
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicUsize>,
    rx: Receiver<Vec<ReadySong>>,
    end: usize,
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl ReadyTabs {
    pub(super) fn invalidate(&mut self) {
        self.run = None; // closes the old reply channel and signals cancellation
        self.checked = 0;
        self.rows.clear();
        self.links.clear();
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }
    pub(super) fn rows(&self) -> &[ReadySong] {
        &self.rows
    }

    fn poll(&mut self) {
        let Some(scan) = &self.run else { return };
        if let Ok(rows) = scan.rx.try_recv() {
            self.checked = scan.end;
            self.rows.extend(rows);
            self.run = None;
        }
    }

    fn update(
        &mut self,
        tracks: &[Track],
        links: &BTreeMap<String, PathBuf>,
        library: &Arc<LibraryIndex>,
        ctx: &egui::Context,
    ) {
        if self.links != *links {
            self.invalidate();
            self.links.clone_from(links);
        }
        self.poll();
        if self.run.is_some() || self.checked >= tracks.len() {
            return;
        }
        // Later pages extend the previous results. Do not rescan the prefix
        // or start a second job if a page arrives while a scan is in flight.
        let start = self.checked;
        let pending: Vec<_> = tracks[start..]
            .iter()
            .map(|t| Candidate::from_track(t, links))
            .collect();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicUsize::new(start));
        let (tx, rx) = crossbeam::channel::bounded(1);
        self.run = Some(Scan {
            cancel: cancel.clone(),
            progress: progress.clone(),
            rx,
            end: tracks.len(),
        });
        let library = Arc::clone(library);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut ready = Vec::new();
            for (i, candidate) in pending.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(path) = candidate.existing_tab(&library) {
                    ready.push(ReadySong {
                        index: start + i,
                        path: path.clone(),
                    });
                }
                progress.store(start + i + 1, Ordering::Relaxed);
            }
            if tx.send(ready).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    /// Combine the mode controls with the on-demand pagination button. On a
    /// phone this leaves one more row for the songs instead of repeating counts.
    pub(super) fn controls(&mut self, ui: &mut Ui) {
        let before = self.enabled;
        ui.selectable_value(
            &mut self.enabled,
            false,
            tr("All songs", "Todas as músicas"),
        );
        ui.selectable_value(&mut self.enabled, true, tr("With local tabs", "Com tab local"))
            .on_hover_text(tr("Show loaded Liked Songs with a linked or matching Guitar Pro file on disk", "Mostrar Músicas Curtidas carregadas que têm um arquivo Guitar Pro associado ou encontrado no disco"));
        if before != self.enabled {
            self.invalidate();
        }
    }

    /// List rows that are known to have an existing local file. The commands
    /// for this bar are deliberately independent of Spotify's cooldown.
    pub(super) fn status_ui(
        &mut self,
        ui: &mut Ui,
        tracks: &[Track],
        settings: &AppSettings,
        library: &Arc<LibraryIndex>,
        scanning_library: bool,
    ) {
        if !self.enabled {
            return;
        }
        let total = tracks.len();
        if scanning_library {
            ui.weak(tr("Reading your tab folder…", "Lendo sua pasta de tabs…"));
            return;
        }
        self.update(tracks, &settings.spotify_tab_links, library, ui.ctx());
        let done = self
            .run
            .as_ref()
            .map_or(self.checked, |r| r.progress.load(Ordering::Relaxed));
        if self.run.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(trf!(
                    "Checking local tabs: {done}/{total}",
                    "Verificando tabs locais: {done}/{total}"
                ));
            });
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        } else {
            let matches = self.rows.len();
            ui.weak(trf!(
                "With a tab: {matches} of {total} loaded",
                "Com tab: {matches} de {total} carregadas"
            ));
        }
    }

    pub(super) fn still_checking(&self) -> bool {
        self.run.is_some()
    }
}
