//! Settings' take library. Only the UI can start playback; workers return data,
//! never a command to the audio callback or a change to the live pedalboard.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crossbeam::channel::{Receiver, TryRecvError, bounded};
use eframe::egui::{self, RichText, Ui};

use crate::backend::audio_file::{DecodedAudio, decode_file};
use crate::backend::recorder::{self, Recording};
use crate::backend::song_player::SongPlayer;
use crate::frontend::style::{self, Palette};
use crate::shared::i18n::tr;
use crate::shared::pedals::PedalInstance;
use crate::trf;

const PAGE_SIZE: usize = 5;
type Reply<T> = Receiver<Result<T, String>>;

fn worker<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Reply<T> {
    let (tx, rx) = bounded(1);
    // If spawning fails or the worker panics, the disconnected reply is an
    // error, not a spinner (or a locked library) that lasts forever.
    let _ = std::thread::Builder::new().name("take-library".into()).spawn(move || {
        let _ = tx.send(work());
    });
    rx
}

fn finished<T>(rx: &Reply<T>) -> Option<Result<T, String>> {
    match rx.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => {
            Some(Err(tr("The take worker stopped unexpectedly.", "A tarefa da gravação parou inesperadamente.").into()))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stem {
    Di,
    Processed,
    Wav,
}

impl Stem {
    fn label(self) -> &'static str {
        match self {
            Self::Di => "DI",
            Self::Processed => tr("processed guitar", "guitarra processada"),
            Self::Wav => "WAV",
        }
    }

    fn play_label(self) -> &'static str {
        match self {
            Self::Di => tr("Play DI", "Ouvir DI"),
            Self::Processed => tr("Play processed", "Ouvir processada"),
            Self::Wav => tr("Play", "Ouvir"),
        }
    }
}

struct Clip {
    path: PathBuf,
    stem: Stem,
}

struct Decode {
    // None after Stop, replacement, or leaving: even an already-queued
    // success from this receiver must never start the old clip.
    target: Option<Clip>,
    rx: Reply<DecodedAudio>,
}

#[derive(Default)]
struct Preview {
    queued: Option<Clip>,
    decoding: Option<Decode>,
    playing: Option<Clip>,
}

impl Preview {
    fn target(&self) -> Option<&Clip> {
        self.queued.as_ref().or_else(|| self.decoding.as_ref()?.target.as_ref()).or(self.playing.as_ref())
    }

    fn stop(&mut self, player: &SongPlayer) {
        self.queued = None;
        if let Some(load) = &mut self.decoding {
            load.target = None;
        }
        // A tab or a transcription preview also uses this player. Don't
        // stop somebody else's clip just because Settings isn't visible.
        if self.playing.take().is_some() {
            player.stop_preview();
        }
    }

    fn request(&mut self, player: &SongPlayer, clip: Clip) {
        self.stop(player);
        self.queued = Some(clip);
    }

    fn finish_decode(&mut self, player: &SongPlayer) -> Option<String> {
        let result = self.decoding.as_ref().and_then(|load| finished(&load.rx))?;
        let target = self.decoding.take()?.target?;
        match result {
            Ok(audio) => {
                player.start_preview(Arc::new(audio), 0.0);
                self.playing = Some(target);
                None
            }
            Err(e) => Some(trf!("Couldn't play the recording: {e}", "Não foi possível ouvir a gravação: {e}")),
        }
    }

    fn poll(&mut self, player: &SongPlayer) -> Option<String> {
        if self.playing.is_some() && !player.status().previewing() {
            self.stop(player); // release the clip at EOF
        }
        let error = self.finish_decode(player);
        // Decoding a whole WAV isn't interruptible. Coalesce fast stem
        // switches to the latest request instead of decoding N long files.
        if self.decoding.is_none()
            && let Some(clip) = self.queued.take()
        {
            let path = clip.path.clone();
            self.decoding = Some(Decode { target: Some(clip), rx: worker(move || decode_file(&path)) });
        }
        error
    }
}

#[derive(Default)]
struct RenderProgress {
    fraction: AtomicU32,
    cancelled: AtomicBool,
}

impl RenderProgress {
    fn report(&self, fraction: f32) -> bool {
        if fraction.is_finite() {
            self.fraction.store(fraction.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
        !self.cancelled.load(Ordering::Relaxed)
    }

    fn fraction(&self) -> f32 {
        f32::from_bits(self.fraction.load(Ordering::Relaxed))
    }
}

struct WriteJob {
    status: String,
    render: Option<Arc<RenderProgress>>,
    rx: Reply<String>,
}

impl Drop for WriteJob {
    fn drop(&mut self) {
        if let Some(render) = &self.render {
            render.cancelled.store(true, Ordering::Relaxed);
        }
    }
}

enum Edit {
    Rename { path: PathBuf, text: String, focus: bool },
    Delete(PathBuf),
}

enum Action {
    Play(Clip),
    Stop,
    Reamp,
    Rename(String),
    Delete,
}

pub(crate) struct RecordingLibrary {
    dir: Option<PathBuf>,
    player: SongPlayer,
    takes: Vec<Recording>,
    dirty: bool,
    scan: Option<Reply<Vec<Recording>>>,
    page: usize,
    preview: Preview,
    edit: Option<Edit>,
    write: Option<WriteJob>,
    #[cfg(not(target_os = "android"))]
    folder: Option<Reply<()>>,
    feedback: Option<Result<String, String>>,
    new_feedback: bool,
}

impl RecordingLibrary {
    pub(crate) fn new(player: SongPlayer) -> Self {
        Self {
            dir: recorder::recordings_dir(),
            player,
            takes: Vec::new(),
            dirty: true,
            scan: None,
            page: 0,
            preview: Preview::default(),
            edit: None,
            write: None,
            #[cfg(not(target_os = "android"))]
            folder: None,
            feedback: None,
            new_feedback: false,
        }
    }

    pub(crate) fn busy(&self) -> bool {
        self.write.is_some()
    }

    pub(crate) fn stop_preview(&mut self) {
        self.preview.stop(&self.player);
    }

    pub(crate) fn leave(&mut self) {
        self.stop_preview();
        // Discard a late decode even if Settings is never opened again.
        let _ = self.preview.poll(&self.player);
        self.edit = None;
        self.dirty = true; // also discover externally added takes on return
    }

    pub(crate) fn invalidate(&mut self) {
        self.dirty = true;
        self.page = 0; // a new take is on the newest page
        self.edit = None;
        self.stop_preview();
    }

    fn notify(&mut self, result: Result<String, String>) {
        self.feedback = Some(result);
        self.new_feedback = true;
    }

    /// Called even off-page: a finished render cannot keep the recorder
    /// locked, and its result is both a toast and a persistent library notice.
    pub(crate) fn poll_work(&mut self) -> Option<Result<String, String>> {
        if let Some(result) = self.write.as_ref().and_then(|job| finished(&job.rx)) {
            self.write = None;
            if result.is_ok() {
                self.invalidate();
            } else {
                self.dirty = true; // keep a failed rename editable for retry
            }
            self.notify(result);
        }
        #[cfg(not(target_os = "android"))]
        if let Some(result) = self.folder.as_ref().and_then(finished) {
            self.folder = None;
            if let Err(e) = result {
                self.notify(Err(e));
            }
        }
        if std::mem::take(&mut self.new_feedback) { self.feedback.clone() } else { None }
    }

    fn poll_list(&mut self, recording: bool) {
        if let Some(result) = self.scan.as_ref().and_then(finished) {
            self.scan = None;
            // A save, mutation, or page change invalidated this particular scan.
            if !self.dirty && !recording {
                match result {
                    Ok(takes) => {
                        self.takes = takes;
                        self.page = self.page.min(self.takes.len().saturating_sub(1) / PAGE_SIZE);
                    }
                    Err(e) => {
                        self.takes.clear();
                        self.notify(Err(e));
                    }
                }
            }
        }
        if self.dirty
            && !recording
            && !self.busy()
            && self.scan.is_none()
            && let Some(dir) = self.dir.clone()
        {
            self.dirty = false;
            self.scan = Some(worker(move || match std::fs::read_dir(&dir) {
                Ok(_) => Ok(recorder::list_recordings(&dir)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()), // first run
                Err(e) => Err(trf!(
                    "Couldn't read the recordings folder: {e}",
                    "Não foi possível ler a pasta de gravações: {e}"
                )),
            }));
        }
    }

    #[cfg(not(target_os = "android"))]
    pub(crate) fn open_folder(&mut self) {
        if self.folder.is_some() {
            return;
        }
        let Some(dir) = self.dir.clone() else { return };
        self.folder = Some(worker(move || {
            let error = |e: std::io::Error| {
                trf!("Couldn't open the recordings folder: {e}", "Não foi possível abrir a pasta de gravações: {e}")
            };
            let status = super::settings_page::launch_folder(&dir).and_then(|mut child| child.wait()).map_err(error)?;
            // Explorer can return 1 after handing the folder to an existing window.
            if status.success() || (cfg!(windows) && status.code() == Some(1)) {
                Ok(())
            } else {
                Err(trf!(
                    "The file manager couldn't open {} ({status}).",
                    "O gerenciador de arquivos não conseguiu abrir {} ({status}).",
                    dir.display()
                ))
            }
        }));
    }

    fn apply(&mut self, take: Recording, action: Action, chain: &[PedalInstance]) {
        if self.busy() {
            return;
        }
        let name = take.name();
        let job = match action {
            Action::Play(clip) => {
                self.preview.request(&self.player, clip);
                return;
            }
            Action::Stop => {
                self.stop_preview();
                return;
            }
            Action::Reamp => {
                let (Some(dry), Some(dir)) = (take.dry_path, self.dir.clone()) else { return };
                let pedals = chain.to_vec(); // exactly the live board at click time, including bypasses
                let render = Arc::new(RenderProgress::default());
                let progress = render.clone();
                self.edit = None;
                WriteJob {
                    status: trf!("Re-amping “{name}”", "Reamplificando “{name}”"),
                    render: Some(render),
                    rx: worker(move || {
                        let result = recorder::reamp_take(&dry, pedals, &dir, |f| progress.report(f)).map_err(|e| {
                            trf!("Couldn't re-amp “{name}”: {e}", "Não foi possível reamplificar “{name}”: {e}")
                        })?;
                        Ok(match result {
                            Some(path) => {
                                let saved = path.strip_prefix(&dir).unwrap_or(&path).display();
                                trf!("Re-amp saved: {saved}", "Reamplificação salva: {saved}")
                            }
                            None => tr("Re-amp cancelled.", "Reamplificação cancelada.").into(),
                        })
                    }),
                }
            }
            Action::Rename(new_name) => WriteJob {
                status: trf!("Renaming “{name}”…", "Renomeando “{name}”…"),
                render: None,
                rx: worker(move || {
                    recorder::rename_take(&take, &new_name)
                        .map(|_| trf!("Renamed to “{new_name}”.", "Gravação renomeada para “{new_name}”."))
                        .map_err(|e| trf!("Couldn't rename “{name}”: {e}", "Não foi possível renomear “{name}”: {e}"))
                }),
            },
            Action::Delete => {
                self.edit = None; // even a retry requires a fresh confirmation
                WriteJob {
                    status: trf!("Deleting “{name}”…", "Excluindo “{name}”…"),
                    render: None,
                    rx: worker(move || {
                        recorder::delete_take(&take)
                            .map(|_| trf!("Deleted “{name}”.", "Gravação “{name}” excluída."))
                            .map_err(|e| {
                                trf!("Couldn't delete “{name}”: {e}", "Não foi possível excluir “{name}”: {e}")
                            })
                    }),
                }
            }
        };
        self.stop_preview();
        self.feedback = None;
        self.write = Some(job);
    }

    pub(crate) fn ui(&mut self, ui: &mut Ui, chain: &[PedalInstance], recording: bool, no_preview: Option<&str>) {
        if self.dir.is_none() {
            ui.label(tr(
                "Recording needs an app data folder, which isn't available.",
                "A gravação precisa de uma pasta de dados do app, que não está disponível.",
            ));
            return;
        }
        self.poll_list(recording);
        let palette = Palette::of(ui.ctx());
        ui.label(tr(
            "Guitar saves the dry signal (DI) and the pedalboard sound after input gain, without click or song. Mix saves guitar, click and song in one WAV.",
            "Guitarra salva a DI limpa e o som da pedaleira após o ganho de entrada, sem clique nem música. Mix salva guitarra, clique e música em um WAV.",
        ));
        ui.label(RichText::new(tr(
            "Record from the top bar or with Ctrl+R. Re-amp saves a new WAV using your DI and a copy of the current board. The original take stays intact.",
            "Grave pela barra superior ou com Ctrl+R. Reamplificar salva outro WAV com a DI e uma cópia da pedaleira atual, sem alterar a gravação original.",
        )).small().color(palette.text_dim));
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !recording && !self.busy() && self.scan.is_none(),
                    egui::Button::new(tr("Refresh list", "Atualizar lista")),
                )
                .clicked()
            {
                self.invalidate();
                self.feedback = None;
            }
            #[cfg(not(target_os = "android"))]
            if ui.add_enabled(self.folder.is_none(), egui::Button::new(tr("Open folder", "Abrir pasta"))).clicked() {
                self.open_folder();
            }
        });
        let status_anchor = egui::Rect::from_min_size(ui.next_widget_position(), egui::Vec2::ZERO);
        if let Some(feedback) = &self.feedback {
            match feedback {
                Ok(msg) => ui.label(RichText::new(msg).color(palette.text)),
                Err(e) => ui.label(RichText::new(e).color(palette.danger)),
            };
        }
        if let Some(job) = &self.write {
            ui.label(RichText::new(&job.status).strong());
            if let Some(render) = &job.render {
                let fraction = render.fraction();
                ui.add(
                    egui::ProgressBar::new(fraction).desired_width(ui.available_width().min(320.0)).show_percentage(),
                );
                let cancelling = render.cancelled.load(Ordering::Relaxed);
                let label = if cancelling {
                    tr("Cancelling…", "Cancelando…")
                } else {
                    tr("Cancel re-amp", "Cancelar reamplificação")
                };
                if ui.add_enabled(!cancelling, egui::Button::new(label)).clicked() {
                    render.cancelled.store(true, Ordering::Relaxed);
                }
            } else {
                ui.spinner();
            }
        }
        if recording {
            ui.label(tr(
                "Recording… Stop to add the take to your library.",
                "Gravando… Pare para adicionar a gravação à biblioteca.",
            ));
        } else if let Some(reason) = no_preview
            && !self.takes.is_empty()
        {
            ui.label(RichText::new(reason).small().color(palette.text_dim));
        }
        if recording || no_preview.is_some() {
            self.stop_preview();
        }
        if self.scan.is_some() {
            ui.label(tr("Reading recordings…", "Lendo gravações…"));
        } else if self.takes.is_empty() && !recording && self.feedback.as_ref().is_none_or(|r| r.is_ok()) {
            ui.label(tr(
                "No takes yet. Start and stop a recording to see it here.",
                "Nenhuma gravação ainda. Inicie e pare uma gravação para vê-la aqui.",
            ));
        }
        let locked = recording || self.busy() || self.dirty || self.scan.is_some();
        let len = self.takes.len();
        if !self.takes.is_empty() {
            let range = page_range(self.page, len);
            ui.horizontal_wrapped(|ui| {
                ui.label(trf!(
                    "Takes {}–{} of {len} · Newest first",
                    "Gravações {}–{} de {len} · Mais recentes primeiro",
                    range.start + 1,
                    range.end
                ));
                if len > PAGE_SIZE {
                    let prev = ui
                        .add_enabled(
                            !locked && self.page > 0,
                            egui::Button::new(tr("Previous takes", "Gravações anteriores")),
                        )
                        .clicked();
                    let next = ui
                        .add_enabled(
                            !locked && range.end < len,
                            egui::Button::new(tr("Next takes", "Próximas gravações")),
                        )
                        .clicked();
                    if prev || next {
                        self.stop_preview();
                        self.edit = None;
                        self.page = if prev { self.page - 1 } else { self.page + 1 };
                    }
                }
            });
        }
        let mut chosen = None;
        for take in &self.takes[page_range(self.page, len)] {
            ui.separator();
            let action = ui
                .push_id(&take.path, |ui| {
                    take_row(ui, take, &mut self.edit, &self.preview, locked, no_preview.is_none(), &palette)
                })
                .inner;
            if let Some(action) = action {
                chosen = Some((take.clone(), action));
            }
        }
        if let Some((take, action)) = chosen {
            if matches!(action, Action::Reamp) {
                ui.scroll_to_rect(status_anchor, Some(egui::Align::TOP));
            }
            self.apply(take, action, chain);
        }
        // A settings section can also be left by scrolling, without a page
        // switch. Never start a just-decoded clip behind another section.
        if !ui.is_rect_visible(ui.min_rect()) {
            self.stop_preview();
        }
        if let Some(error) = self.preview.poll(&self.player) {
            self.notify(Err(error));
        }
    }
}

impl Drop for RecordingLibrary {
    fn drop(&mut self) {
        self.stop_preview();
    }
}

fn page_range(page: usize, len: usize) -> std::ops::Range<usize> {
    let start = page.min(len.saturating_sub(1) / PAGE_SIZE) * PAGE_SIZE;
    start..start.saturating_add(PAGE_SIZE).min(len)
}

fn take_row(
    ui: &mut Ui,
    take: &Recording,
    edit: &mut Option<Edit>,
    preview: &Preview,
    locked: bool,
    can_play: bool,
    palette: &Palette,
) -> Option<Action> {
    let name = take.name();
    ui.add(egui::Label::new(RichText::new(&name).strong()).wrap());
    let paired = take.dry_path.is_some();
    let kind = if paired {
        tr("Guitar · DI + processed", "Guitarra · DI + processada")
    } else {
        tr("Standalone WAV", "WAV avulso")
    };
    let tenths = (take.duration_secs * 10.0).round() as u64;
    ui.label(
        RichText::new(format!("{kind}  ·  {}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10))
            .color(palette.text_dim),
    );
    let mut action = None;
    // In particular on Windows, don't move/remove files while the old
    // decoder still has one open, even if its playback was cancelled.
    let can_edit = preview.decoding.is_none() && preview.queued.is_none();
    ui.add_enabled_ui(!locked, |ui| {
        ui.horizontal_wrapped(|ui| {
            let mut play = |ui: &mut Ui, path: &Path, stem: Stem| {
                let active = preview.target().is_some_and(|clip| clip.path == path);
                let label = if active { tr("Stop", "Parar") } else { stem.play_label() };
                if ui.add_enabled(can_play, egui::Button::new(label).selected(active)).clicked() {
                    action =
                        Some(if active { Action::Stop } else { Action::Play(Clip { path: path.to_owned(), stem }) });
                }
            };
            if let Some(dry) = &take.dry_path {
                play(ui, dry, Stem::Di);
            }
            play(ui, &take.path, if paired { Stem::Processed } else { Stem::Wav });
            if paired
                && ui
                    .add_enabled(can_edit, egui::Button::new(tr("Re-amp", "Reamplificar")))
                    .on_hover_text(tr(
                        "Render the DI with a copy of the current pedalboard",
                        "Renderizar a DI com uma cópia da pedaleira atual",
                    ))
                    .clicked()
            {
                action = Some(Action::Reamp);
            }
            if ui.add_enabled(can_edit, egui::Button::new(tr("Rename", "Renomear"))).clicked() {
                *edit = Some(Edit::Rename { path: take.path.clone(), text: name.clone(), focus: true });
            }
            if ui.add_enabled(can_edit, egui::Button::new(tr("Delete", "Excluir"))).clicked() {
                *edit = Some(Edit::Delete(take.path.clone()));
            }
        });
        if let Some(clip) = preview.target()
            && (clip.path == take.path || take.dry_path.as_ref() == Some(&clip.path))
        {
            let stem = clip.stem.label();
            ui.label(if preview.playing.is_some() {
                trf!("Playing: {stem}", "Tocando: {stem}")
            } else {
                trf!("Loading: {stem}…", "Carregando: {stem}…")
            });
        }
        match edit {
            Some(Edit::Rename { path, text, focus }) if *path == take.path => {
                let label = ui.label(tr("New take name", "Novo nome da gravação"));
                let field = ui
                    .add(egui::TextEdit::singleline(text).desired_width(ui.available_width().min(320.0)))
                    .labelled_by(label.id);
                if std::mem::take(focus) {
                    field.request_focus();
                }
                let submit = !locked && field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let new_name = text.trim();
                let valid = can_edit && !new_name.is_empty() && new_name != name;
                let mut cancel = false;
                ui.horizontal_wrapped(|ui| {
                    if (ui.add_enabled(valid, egui::Button::new(tr("Save name", "Salvar nome"))).clicked() || submit)
                        && valid
                    {
                        action = Some(Action::Rename(new_name.to_owned()));
                    }
                    cancel = ui.button(tr("Cancel", "Cancelar")).clicked();
                });
                if cancel {
                    *edit = None;
                }
            }
            Some(Edit::Delete(path)) if *path == take.path => {
                ui.label(if paired {
                    trf!(
                        "Permanently delete “{name}” and both tracks?",
                        "Excluir permanentemente “{name}” e as duas faixas?"
                    )
                } else {
                    trf!("Permanently delete “{name}”?", "Excluir permanentemente “{name}”?")
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button(tr("Keep take", "Manter gravação")).clicked() {
                        *edit = None;
                    }
                    if ui
                        .add_enabled(
                            can_edit,
                            egui::Button::new(
                                RichText::new(tr("Confirm delete", "Confirmar exclusão")).color(palette.danger),
                            ),
                        )
                        .clicked()
                    {
                        action = Some(Action::Delete);
                    }
                });
            }
            _ => {}
        }
    });
    ui.add_space(style::space::XS);
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paired(name: &str) -> Recording {
        let package = PathBuf::from(format!("{name}.gvatake"));
        Recording { path: package.join("processed.wav"), dry_path: Some(package.join("di.wav")), duration_secs: 18.5 }
    }

    fn samples(level: f32) -> DecodedAudio {
        DecodedAudio { samples: vec![level; 32], sample_rate: 48_000 }
    }

    #[test]
    fn all_takes_are_pageable_and_deletions_clamp_the_last_page() {
        assert_eq!(page_range(8, 0), 0..0);
        let seen: Vec<_> = (0..5).flat_map(|page| page_range(page, 23)).collect();
        assert_eq!(seen, (0..23).collect::<Vec<_>>());
        assert_eq!(page_range(4, 20), 15..20);
    }

    #[test]
    fn switching_stems_drops_a_ready_old_decode_before_playback() {
        let player = SongPlayer::new();
        let take = paired("first");
        let (tx, rx) = bounded(1);
        let mut preview = Preview {
            decoding: Some(Decode { target: Some(Clip { path: take.dry_path.unwrap(), stem: Stem::Di }), rx }),
            ..Preview::default()
        };
        tx.send(Ok(samples(-0.5))).unwrap(); // ready, but not yet polled by the UI
        preview.request(&player, Clip { path: take.path, stem: Stem::Processed });
        assert_eq!(preview.finish_decode(&player), None);
        assert!(!player.status().previewing());
        assert!(preview.decoding.is_none());

        // Deliver the newest worker's reply deterministically.
        let (tx, rx) = bounded(1);
        preview.decoding = Some(Decode { target: preview.queued.take(), rx });
        tx.send(Ok(samples(0.25))).unwrap();
        assert_eq!(preview.poll(&player), None);
        let mut out = [0.0; 8];
        player.try_render(&mut out);
        assert_eq!(out, [0.25; 8]);
        preview.stop(&player);
        assert!(!player.status().previewing());
    }

    #[test]
    fn late_result_after_leaving_neither_autoplays_nor_stops_another_pages_clip() {
        let player = SongPlayer::new();
        let mut library = RecordingLibrary::new(player.clone());
        let (tx, rx) = bounded(1);
        library.preview.decoding = Some(Decode { target: Some(Clip { path: "mix.wav".into(), stem: Stem::Wav }), rx });
        library.leave();
        player.start_preview(Arc::new(samples(0.5)), 0.0);
        tx.send(Ok(samples(-0.5))).unwrap();
        library.leave();
        assert!(library.preview.decoding.is_none());
        drop(library);
        let mut out = [0.0; 4];
        player.try_render(&mut out);
        assert_eq!(out, [0.5; 4]);
    }

    #[test]
    fn a_recording_saved_during_a_scan_invalidates_its_reply() {
        let mut library = RecordingLibrary::new(SongPlayer::new());
        library.dir = None; // supply the scan replies without touching a real data directory
        let (tx, rx) = bounded(1);
        library.scan = Some(rx);
        library.dirty = false;
        library.page = 2;
        library.invalidate();
        tx.send(Ok(vec![paired("old")])).unwrap();
        library.poll_list(false);
        assert!(library.takes.is_empty() && library.dirty);
        assert_eq!(library.page, 0);

        let (tx, rx) = bounded(1);
        library.scan = Some(rx);
        library.dirty = false;
        tx.send(Ok(vec![paired("new"), paired("old")])).unwrap();
        library.poll_list(false);
        assert_eq!(library.takes, [paired("new"), paired("old")]);
        library.poll_list(false);
        assert!(library.scan.is_none() && !library.dirty);
    }

    #[test]
    fn cancel_is_a_request_until_the_render_reports_its_actual_result() {
        let mut library = RecordingLibrary::new(SongPlayer::new());
        let render = Arc::new(RenderProgress::default());
        let (tx, rx) = bounded(1);
        library.write = Some(WriteJob { status: String::new(), render: Some(render.clone()), rx });
        assert!(render.report(0.375));
        assert_eq!(render.fraction(), 0.375);
        render.cancelled.store(true, Ordering::Relaxed);
        assert!(!render.report(0.5));
        assert!(library.poll_work().is_none() && library.busy());
        // A last-moment cancel may have arrived after publication.
        tx.send(Ok("saved.wav".into())).unwrap();
        assert_eq!(library.poll_work(), Some(Ok("saved.wav".into())));
        assert!(!library.busy() && library.dirty);
        assert_eq!(library.poll_work(), None);
    }

    #[test]
    fn paired_actions_and_inline_edits_fit_a_phone() {
        let ctx = egui::Context::default();
        let mut library = RecordingLibrary::new(SongPlayer::new());
        library.dir = Some("recordings".into());
        library.dirty = false;
        let take = paired(&"long-take-name-".repeat(8));
        library.takes = vec![take.clone(), Recording { path: "mix.wav".into(), dry_path: None, duration_secs: 3.5 }];
        library.takes.extend((2..=PAGE_SIZE).map(|n| paired(&format!("take-{n}"))));
        let mut applied_style = None;
        for edit in [
            None,
            Some(Edit::Rename { path: take.path.clone(), text: take.name(), focus: true }),
            Some(Edit::Delete(take.path.clone())),
        ] {
            library.edit = edit;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(390.0, 844.0))),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                style::apply(ctx, &crate::shared::settings::UiPrefs::default(), true, &mut applied_style);
                egui::CentralPanel::default().show(ctx, |ui| {
                    style::card_frame(&Palette::of(ctx)).show(ui, |ui| {
                        let right = ui.max_rect().right();
                        ui.set_width(ui.available_width());
                        library.ui(ui, &[], false, None);
                        assert!(ui.min_rect().right() <= right + 1.0, "take library overflowed the card");
                    });
                });
            });
        }
    }
}
