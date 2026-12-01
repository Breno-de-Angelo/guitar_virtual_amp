//! A paused, copy-on-write editing session. The player keeps its original
//! score and timeline until a new GP5 has been written AND reopened.

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crossbeam::channel::{Receiver, TryRecvError};
use eframe::egui::{self, Key, Modifiers, Pos2, Rect, RichText, Stroke, Ui, vec2};

use super::tab_player::{LoadedTab, spawn};
use super::tab_view::{LINE_SPACING, TabLayout, TabOverlay, tab_view};
use crate::frontend::lib::pitch::{note_name, pitch_class_name};
use crate::frontend::style::{self, Palette};
use crate::shared::i18n::tr;
use crate::shared::settings::StaffView;
use crate::shared::tab::edit::{Cell, Edit, EditHistory, MAX_FRET, sounding_midi};
use crate::shared::tab::edited_copy::{check_source, check_supported, save_edited_copy};
use crate::shared::tab::model::{Bend, Harmonic, Score, ScoreTrack, SlideOut, TabBeat, TabNote};
use crate::trf;

pub(super) enum Outcome {
    Stay,
    Close { quit: bool },
    Saved(LoadedTab),
    Unsupported(String),
}

pub(super) struct TabEditor {
    source: PathBuf,
    draft: Arc<Score>,
    history: EditHistory,
    pub(super) cell: Cell,
    /// Distinct from an empty string on the staff: a partially typed value
    /// can be corrected without creating an invalid note or an undo step.
    fret: String,
    pending_fret: bool,
    layout: Option<TabLayout>,
    reveal: bool,
    keep_pitch: bool,
    message: Option<(String, bool)>,
    /// `Some(true)` for a window-close request; `Some(false)` for Back.
    confirm_discard: Option<bool>,
    checking: Option<Receiver<Result<(), String>>>,
    saving: Option<Receiver<Result<LoadedTab, String>>>,
}

fn voice(track: &ScoreTrack, bar: usize) -> &[TabBeat] {
    track
        .bars
        .get(bar)
        .and_then(|b| b.voices.first())
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn start_cell(score: &Score, track: usize, near: usize) -> Option<Cell> {
    let t = score.tracks.get(track)?;
    if t.percussion || !(1..=7).contains(&t.tuning.len()) {
        return None;
    }
    let bar = (0..score.bars.len().min(t.bars.len()))
        .filter(|&b| !voice(t, b).is_empty())
        .min_by_key(|b| b.abs_diff(near))?;
    let string = voice(t, bar)[0]
        .notes
        .first()
        .map_or(1, |n| n.string)
        .clamp(1, t.tuning.len() as u8);
    Some(Cell {
        track,
        bar,
        beat: 0,
        string,
    })
}

/// Beat navigation skips empty main voices but never wraps around the song.
fn next_cell(score: &Score, at: Cell, forward: bool) -> Option<Cell> {
    let t = score.tracks.get(at.track)?;
    if forward {
        if at.beat + 1 < voice(t, at.bar).len() {
            return Some(Cell { beat: at.beat + 1, ..at });
        }
        let bar = (at.bar + 1..t.bars.len()).find(|&b| !voice(t, b).is_empty())?;
        Some(Cell { bar, beat: 0, ..at })
    } else if let Some(beat) = at.beat.checked_sub(1) {
        Some(Cell { beat, ..at })
    } else {
        let bar = (0..at.bar).rev().find(|&b| !voice(t, b).is_empty())?;
        Some(Cell {
            bar,
            beat: voice(t, bar).len() - 1,
            ..at
        })
    }
}

/// Resolve the nearest beat and string on the SAME tab staff that was drawn.
/// Header, rhythm lane and whitespace clicks are not fret edits or seeks.
pub(super) fn hit_cell(layout: &TabLayout, bar: usize, local: Pos2, track: usize, strings: usize) -> Option<Cell> {
    let b = layout.bars.get(bar)?;
    let row = ((local.y - layout.string_y(b, 1)) / LINE_SPACING).round();
    if !(0.0..strings as f32).contains(&row) {
        return None;
    }
    let x = local.x - b.x;
    let beat = b
        .beats
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()))?
        .0;
    Some(Cell {
        track,
        bar,
        beat,
        string: row as u8 + 1,
    })
}

pub(super) fn paint_selection(ui: &Ui, painter: &egui::Painter, layout: &TabLayout, origin: Pos2, at: Cell, reveal: bool) {
    let Some(local) = layout.cell_center(at.bar, at.beat, at.string) else { return };
    let center = origin + local.to_vec2();
    let r = Rect::from_center_size(center, vec2(29.0, LINE_SPACING + 2.0));
    // Expose the selected cell's position to assistive clients without
    // intercepting the sheet's pointer events.
    let target = ui.interact(r, ui.id().with("selected_tab_cell"), egui::Sense::hover());
    target.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, trf!(
        "Selected: bar {}, beat {}, string {}", "Seleção: compasso {}, tempo {}, corda {}", at.bar + 1, at.beat + 1, at.string)));
    let accent = Palette::of(ui.ctx()).accent;
    painter.rect_stroke(r, 3, Stroke::new(2.0_f32, accent), egui::StrokeKind::Outside);
    // A short underline also makes an empty string look like a text cursor.
    painter.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(2.5_f32, accent));
    if reveal {
        ui.scroll_to_rect(r.expand2(vec2(0.0, 38.0)), None);
    }
}

impl TabEditor {
    pub(super) fn prepare(source: &Path, score: Arc<Score>, track: usize, near: usize) -> Result<Self, String> {
        let mut editor = Self::open(source, score, track, near)?;
        let (source, score) = (editor.source.clone(), editor.draft.clone());
        editor.checking = Some(spawn(move || check_source(&source, &score)));
        Ok(editor)
    }

    fn open(source: &Path, score: Arc<Score>, track: usize, near: usize) -> Result<Self, String> {
        if !source
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("gp5"))
        {
            return Err(tr(
                "Edit a GP5 tab, such as a transcription saved by the app.",
                "Edite uma tab GP5, como uma transcrição salva pelo app.",
            )
            .into());
        }
        check_supported(&score)?;
        let cell = start_cell(&score, track, near).ok_or_else(|| {
            tr(
                "Choose a fretted track with beats in its first voice to edit.",
                "Para editar, escolha uma faixa com trastes e tempos na primeira voz.",
            )
        })?;
        let mut editor = Self {
            source: source.to_path_buf(),
            draft: score,
            history: EditHistory::default(),
            cell,
            fret: String::new(),
            pending_fret: false,
            layout: None,
            reveal: true,
            keep_pitch: true,
            message: None,
            confirm_discard: None,
            checking: None,
            saving: None,
        };
        editor.read_fret();
        Ok(editor)
    }

    fn beat(&self) -> &TabBeat {
        &voice(&self.draft.tracks[self.cell.track], self.cell.bar)[self.cell.beat]
    }

    fn note(&self) -> Option<&TabNote> {
        self.beat().notes.iter().find(|n| n.string == self.cell.string)
    }

    fn read_fret(&mut self) {
        self.fret = self.note().map(|n| n.fret.to_string()).unwrap_or_default();
        self.pending_fret = false;
    }

    fn dirty(&self) -> bool {
        self.pending_fret || self.history.dirty()
    }

    /// Returns true if a native close must be canceled this frame.
    pub(super) fn guard_close(&mut self, quit: bool) -> bool {
        if self.saving.is_some() {
            return true;
        }
        if self.dirty() {
            self.confirm_discard = Some(quit);
            true
        } else {
            false
        }
    }

    pub(super) fn refuse_open(&mut self) {
        self.message = Some((
            tr(
                "Finish editing before opening another tab.",
                "Termine a edição antes de abrir outra tab.",
            )
            .into(),
            true,
        ));
    }

    fn set_cell(&mut self, cell: Cell, changed: bool) {
        if changed || self.cell.track != cell.track {
            self.layout = None;
        }
        self.cell = cell;
        self.reveal = true;
        self.message = None;
        self.read_fret();
    }

    fn apply(&mut self, edit: Edit) -> bool {
        match self.history.apply(Arc::make_mut(&mut self.draft), self.cell, edit) {
            Ok(cell) => {
                self.set_cell(cell, true);
                true
            }
            Err(e) => {
                self.message = Some((e, true));
                false
            }
        }
    }

    /// Commit once, not once per digit. A mistyped fret cannot be lost by
    /// clicking the next note or saved as a different value by clamping.
    fn commit_fret(&mut self) -> bool {
        if !self.pending_fret {
            return true;
        }
        match self.fret.parse::<i16>() {
            Ok(f) if (0..=MAX_FRET).contains(&f) => self.apply(if self.note().is_some() {
                Edit::SetFret(f)
            } else {
                Edit::Insert(f)
            }),
            _ => {
                self.message = Some((
                    trf!("Enter a fret from 0 to {MAX_FRET}.", "Digite uma casa de 0 a {MAX_FRET}."),
                    true,
                ));
                false
            }
        }
    }

    fn select(&mut self, dest: Option<Cell>) {
        if let Some(cell) = dest
            && self.commit_fret()
        {
            self.set_cell(cell, false);
        }
    }

    fn step(&mut self, forward: bool) {
        self.select(next_cell(&self.draft, self.cell, forward));
    }

    fn undo(&mut self, redo: bool) {
        if self.pending_fret {
            self.read_fret();
            self.message = None;
            return;
        }
        let score = Arc::make_mut(&mut self.draft);
        let cell = if redo {
            self.history.redo(score)
        } else {
            self.history.undo(score)
        };
        if let Some(cell) = cell {
            self.set_cell(cell, true);
        }
    }

    fn copy(&mut self) {
        if self.commit_fret() {
            self.message = Some(match self.history.copy_bar(&self.draft, self.cell) {
                Ok(()) => (trf!("Copied bar {}.", "Compasso {} copiado.", self.cell.bar + 1), false),
                Err(e) => (e, true),
            });
        }
    }

    fn start_save(&mut self, repo: Option<&Path>) {
        if !self.commit_fret() || !self.history.dirty() {
            return;
        }
        let Some(repo) = repo.map(Path::to_owned) else {
            self.message = Some((
                tr(
                    "Choose a tab repository folder first.",
                    "Escolha primeiro uma pasta de repositório para as tabs.",
                )
                .into(),
                true,
            ));
            return;
        };
        let (source, score) = (self.source.clone(), self.draft.clone());
        self.saving = Some(spawn(move || {
            let path = save_edited_copy(&repo, &source, &score)?;
            LoadedTab::read(path.clone()).map_err(|e| {
                trf!(
                    "Saved {}, but could not reopen it: {e}",
                    "A cópia foi salva em {}, mas não foi possível reabri-la: {e}",
                    path.display()
                )
            })
        }));
        self.message = None;
    }

    fn shortcuts(&mut self, ui: &Ui, field: egui::Id, repo: Option<&Path>) {
        let ctx = ui.ctx();
        if egui::Popup::is_any_open(ctx) {
            return;
        }
        let key = |mods, key| ctx.input_mut(|i| i.consume_key(mods, key));
        if key(Modifiers::COMMAND, Key::S) {
            self.start_save(repo);
            return;
        }
        // When typing into the actual field, let egui own caret movement,
        // copy/paste, and text undo. Buttons also retain standard Tab focus.
        if ctx.memory(|m| m.has_focus(field)) || ctx.wants_keyboard_input() {
            return;
        }
        if key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || key(Modifiers::COMMAND, Key::Y) {
            self.undo(true);
            return;
        }
        if key(Modifiers::COMMAND, Key::Z) {
            self.undo(false);
            return;
        }
        if key(Modifiers::COMMAND, Key::C) || ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy))) {
            self.copy();
            return;
        }
        if key(Modifiers::COMMAND, Key::V) || ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)))) {
            if self.commit_fret() {
                self.apply(Edit::PasteBar);
            }
            return;
        }
        // Text events, rather than physical digit keys, work with the top
        // number row, a number pad and different keyboard layouts alike.
        let digits = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Text(s) if !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) => Some(s.as_str()),
                    _ => None,
                })
                .collect::<String>()
        });
        if !digits.is_empty() {
            if !self.pending_fret {
                self.fret.clear();
            }
            self.fret.push_str(&digits);
            self.pending_fret = true;
        }
        if key(Modifiers::NONE, Key::Escape) {
            self.read_fret();
            self.message = None;
        }
        if key(Modifiers::NONE, Key::Enter) {
            self.commit_fret();
        }
        if key(Modifiers::NONE, Key::ArrowLeft) {
            self.step(false);
        }
        if key(Modifiers::NONE, Key::ArrowRight) {
            self.step(true);
        }
        for (keycode, delta) in [(Key::ArrowUp, -1), (Key::ArrowDown, 1)] {
            if key(Modifiers::NONE, keycode) {
                let string =
                    (i16::from(self.cell.string) + delta).clamp(1, self.draft.tracks[self.cell.track].tuning.len() as i16) as u8;
                self.select(Some(Cell { string, ..self.cell }));
            }
        }
        if key(Modifiers::NONE, Key::Delete) {
            self.apply(Edit::Delete);
        }
    }

    fn track_picker(&mut self, ui: &mut Ui) {
        let track = self.cell.track;
        let mut next = None;
        let label = |i: usize, t: &ScoreTrack| {
            if t.name.is_empty() {
                trf!("Track {}", "Faixa {}", i + 1)
            } else {
                t.name.clone()
            }
        };
        egui::ComboBox::from_id_salt("editor_track")
            .selected_text(label(track, &self.draft.tracks[track]))
            .width(138.0)
            .truncate()
            .show_ui(ui, |ui| {
                for (i, t) in self.draft.tracks.iter().enumerate() {
                    let at = start_cell(&self.draft, i, self.cell.bar);
                    if ui
                        .add_enabled(at.is_some(), egui::Button::selectable(track == i, label(i, t)))
                        .clicked()
                    {
                        next = at;
                    }
                }
            })
            .response
            .on_hover_text(tr("Track to edit", "Faixa para editar"));
        self.select(next);
    }

    fn navigation(&mut self, ui: &mut Ui) {
        let at = self.cell;
        let prev = next_cell(&self.draft, at, false);
        let next = next_cell(&self.draft, at, true);
        let button = |ui: &mut Ui, enabled: bool, label, hint| {
            ui.add_enabled(
                enabled,
                egui::Button::new(label).min_size(vec2(style::TOUCH_TARGET, ui.spacing().interact_size.y)),
            )
            .on_hover_text(hint)
            .clicked()
        };
        ui.horizontal_wrapped(|ui| {
            if button(
                ui,
                prev.is_some(),
                "◀",
                tr("Previous beat (Left)", "Tempo anterior (esquerda)"),
            ) {
                self.select(prev);
            }
            ui.strong(trf!("Bar {} · Beat {}", "Compasso {} · Tempo {}", at.bar + 1, at.beat + 1));
            if button(ui, next.is_some(), "▶", tr("Next beat (Right)", "Próximo tempo (direita)")) {
                self.select(next);
            }
            let mut dest = None;
            egui::ComboBox::from_id_salt("editor_string")
                .width(94.0)
                .selected_text(trf!("String {}", "Corda {}", at.string))
                .show_ui(ui, |ui| {
                    for (i, &p) in self.draft.tracks[at.track].tuning.iter().enumerate() {
                        let string = (i + 1) as u8;
                        let name = pitch_class_name(i32::from(p));
                        if ui
                            .selectable_label(
                                at.string == string,
                                trf!("String {string} · {name}", "Corda {string} · {name}"),
                            )
                            .clicked()
                        {
                            dest = Some(Cell { string, ..at });
                        }
                    }
                });
            self.select(dest);
        });
    }

    fn fret_field(&mut self, ui: &mut Ui, field: egui::Id) {
        use egui::text::{CCursor, CCursorRange};
        let label = ui.label(tr("Fret", "Casa"));
        let mut input = egui::TextEdit::singleline(&mut self.fret)
            .id(field)
            .hint_text("0–99")
            .desired_width(48.0)
            .vertical_align(egui::Align::Center)
            .horizontal_align(egui::Align::Center)
            .min_size(vec2(44.0, ui.spacing().interact_size.y))
            .show(ui);
        let response = input.response.labelled_by(label.id);
        if response.gained_focus() {
            // A tap followed by “12” must replace “5”, not enter “512”.
            let end = CCursor::new(self.fret.chars().count());
            input
                .state
                .cursor
                .set_char_range(Some(CCursorRange::two(CCursor::new(0), end)));
            input.state.store(ui.ctx(), field);
        }
        if response.changed() {
            self.pending_fret = true;
        }
        let apply = if self.note().is_some() {
            tr("Set fret", "Aplicar casa")
        } else {
            tr("Insert note", "Inserir nota")
        };
        let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if ui.add_enabled(self.pending_fret, egui::Button::new(apply)).clicked() || enter {
            self.commit_fret();
        }
    }

    fn note_tools(&mut self, ui: &mut Ui, field: egui::Id) {
        let note = self.note().cloned();
        let mut command = None;
        ui.horizontal_wrapped(|ui| {
            self.fret_field(ui, field);
            let value = self.beat().value;
            let rhythm = trf!("Duration: 1/{value}", "Duração: 1/{value}");
            ui.menu_button(rhythm, |ui| {
                for v in [1, 2, 4, 8, 16, 32, 64, 128] {
                    if ui.selectable_label(v == value, format!("1/{v}")).clicked() {
                        command = Some(Edit::Duration(v)); ui.close();
                    }
                }
            });
            ui.menu_button(tr("Technique", "Técnica"), |ui| {
                if let Some(n) = &note { command = techniques(ui, n); }
                else { ui.weak(tr("Insert a note first.", "Insira uma nota primeiro.")); }
            });
            ui.menu_button(tr("Actions", "Ações"), |ui| {
                if let Some(n) = &note {
                    ui.menu_button(tr("Move to string", "Mover para corda"), |ui| {
                        ui.checkbox(&mut self.keep_pitch, tr("Keep pitch", "Manter altura"));
                        for (i, &p) in self.draft.tracks[self.cell.track].tuning.iter().enumerate() {
                            let string = (i + 1) as u8;
                            let name = pitch_class_name(i32::from(p));
                            if ui.add_enabled(n.string != string, egui::Button::new(trf!("String {string} · {name}", "Corda {string} · {name}"))).clicked() {
                                command = Some(if self.keep_pitch { Edit::MoveToString(string) } else {
                                    Edit::SetPosition { string, fret: self.fret.parse().unwrap_or(n.fret) }
                                }); ui.close();
                            }
                        }
                    });
                    for (label, edit) in [(tr("Pitch +1 semitone", "Altura +1 semitom"), Edit::Transpose(1)),
                        (tr("Pitch −1 semitone", "Altura −1 semitom"), Edit::Transpose(-1)),
                        (tr("Delete note", "Excluir nota"), Edit::Delete)] {
                        if ui.button(label).clicked() { command = Some(edit); ui.close(); }
                    }
                    ui.separator();
                }
                if ui.button(tr("Copy bar", "Copiar compasso")).clicked() { self.copy(); ui.close(); }
                if ui.add_enabled(self.history.has_clipboard(), egui::Button::new(tr("Paste bar", "Colar compasso"))).clicked() { command = Some(Edit::PasteBar); ui.close(); }
                ui.separator();
                ui.menu_button(tr("Keyboard shortcuts", "Atalhos de teclado"), |ui| {
                    ui.label(tr("Arrows: beat / string\nDigits, Enter: set fret\nDelete: remove note\nCtrl/Cmd+C, V: copy / paste bar\nCtrl/Cmd+Z, Shift+Z: undo / redo\nCtrl/Cmd+S: save edited copy",
                        "Setas: tempo / corda\nDígitos, Enter: aplicar casa\nDelete: excluir nota\nCtrl/Cmd+C, V: copiar / colar compasso\nCtrl/Cmd+Z, Shift+Z: desfazer / refazer\nCtrl/Cmd+S: salvar cópia editada"));
                });
            });
        });
        if let Some(edit) = command
            && self.commit_fret()
        {
            self.apply(edit);
        }
    }

    fn score_view(&mut self, ui: &mut Ui) {
        let width = ui
            .available_width()
            .min((ui.clip_rect().right() - ui.cursor().left()).max(200.0));
        let track = &self.draft.tracks[self.cell.track];
        if self.layout.as_ref().is_none_or(|l| (l.width - width).abs() > 1.0) {
            self.layout = Some(TabLayout::build(&self.draft, track, width, StaffView::Tab));
        }
        if let Some(layout) = &self.layout {
            let follow = std::mem::take(&mut self.reveal);
            let r = tab_view(
                ui,
                "editing",
                &self.draft,
                track,
                layout,
                None,
                follow,
                TabOverlay {
                    edit_cell: Some(self.cell),
                    ..Default::default()
                },
            );
            if let Some(cell) = r.clicked_cell {
                self.select(Some(cell));
                ui.memory_mut(|m| {
                    if let Some(id) = m.focused() {
                        m.surrender_focus(id);
                    }
                });
            }
        }
    }

    pub(super) fn ui(&mut self, ui: &mut Ui, repo: Option<&Path>) -> Outcome {
        if let Some(job) = &self.checking {
            match job.try_recv() {
                Ok(Ok(())) => self.checking = None,
                Ok(Err(e)) => return Outcome::Unsupported(e),
                Err(TryRecvError::Disconnected) => return Outcome::Unsupported(tr("Could not check the original tab.", "Não foi possível verificar a tab original.").into()),
                Err(TryRecvError::Empty) => {
                    ui.horizontal(|ui| { ui.spinner(); ui.label(tr("Checking GP5 edit support…", "Verificando se o GP5 pode ser editado…")); });
                    if ui.button(tr("Back to player", "Voltar ao player")).clicked() { return Outcome::Close { quit: false }; }
                    ui.ctx().request_repaint_after(Duration::from_millis(40));
                    return Outcome::Stay;
                }
            }
        }
        if let Some(job) = &self.saving {
            let finished = match job.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err(tr(
                    "Saving stopped. Your changes are still here.",
                    "O salvamento parou. Suas alterações continuam aqui.",
                )
                .into())),
                Err(TryRecvError::Empty) => None,
            };
            match finished {
                Some(Ok(tab)) => return Outcome::Saved(tab),
                Some(Err(e)) => {
                    self.saving = None;
                    self.message = Some((e, true));
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr(
                            "Saving and reopening the edited copy…",
                            "Salvando e reabrindo a cópia editada…",
                        ));
                    });
                    ui.ctx().request_repaint_after(Duration::from_millis(60));
                    return Outcome::Stay;
                }
            }
        }
        let p = Palette::of(ui.ctx());
        if let Some(quit) = self.confirm_discard {
            ui.heading(tr("Discard your tab edits?", "Descartar as alterações na tab?"));
            ui.label(tr(
                "The original is unchanged. Save an edited copy to keep this version.",
                "O original não foi alterado. Salve uma cópia editada para manter esta versão.",
            ));
            let mut close = false;
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr("Keep editing", "Continuar editando")).clicked() {
                    self.confirm_discard = None;
                }
                if ui.button(tr("Save edited copy", "Salvar cópia editada")).clicked() {
                    self.confirm_discard = None;
                    self.start_save(repo);
                }
                close = ui.button(tr("Discard changes", "Descartar alterações")).clicked();
            });
            return if close { Outcome::Close { quit } } else { Outcome::Stay };
        }
        let field = ui.make_persistent_id("tab_edit_fret");
        self.shortcuts(ui, field, repo);
        if self.saving.is_some() { ui.ctx().request_repaint(); return Outcome::Stay; }
        let mut close = false;
        egui::ScrollArea::vertical()
            .id_salt("editor_controls")
            .auto_shrink([false, true])
            .max_height((ui.available_height() * 0.57).max(160.0))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    style::section_title(ui, tr("Tab editor", "Editor de tab"));
                    if self.dirty() {
                        style::badge(ui, tr("Unsaved", "Não salva"), p.accent);
                    }
                    self.track_picker(ui);
                });
                if !self.draft.title.is_empty() {
                    ui.add(egui::Label::new(RichText::new(&self.draft.title).color(p.text_dim)).truncate());
                }
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(self.dirty(), {
                            let label = tr("Save edited copy", "Salvar cópia editada");
                            if self.dirty() { egui::Button::new(RichText::new(label).strong().color(p.on_accent)).fill(p.accent) }
                            else { egui::Button::new(label) }
                        })
                        .on_hover_text(tr(
                            "Save a separate GP5 to your tab repository and open it. The original stays unchanged.",
                            "Salva um GP5 separado no repositório de tabs e o abre. O original não muda.",
                        ))
                        .clicked()
                    {
                        self.start_save(repo);
                        if self.saving.is_some() { return; }
                    }
                    if ui
                        .add_enabled(
                            self.history.can_undo() || self.pending_fret,
                            egui::Button::new(tr("Undo", "Desfazer")),
                        )
                        .clicked()
                    {
                        self.undo(false);
                    }
                    if ui
                        .add_enabled(self.history.can_redo(), egui::Button::new(tr("Redo", "Refazer")))
                        .clicked()
                    {
                        self.undo(true);
                    }
                    if ui.button(tr("Back to player", "Voltar ao player")).clicked() {
                        close = !self.guard_close(false);
                    }
                });
                if self.saving.is_none() && self.confirm_discard.is_none() && !close {
                    ui.separator();
                    self.navigation(ui);
                    self.note_tools(ui, field);
                }
            });
        if close { return Outcome::Close { quit: false }; }
        if self.saving.is_some() || self.confirm_discard.is_some() { ui.ctx().request_repaint(); return Outcome::Stay; }
        if let Some((s, error)) = &self.message {
            ui.colored_label(if *error { p.danger } else { p.ok }, s);
        } else {
            ui.horizontal_wrapped(|ui| {
                if let Some(pitch) = self.note().and_then(|n| sounding_midi(&self.draft.tracks[self.cell.track], n)) {
                    ui.monospace(note_name(i32::from(pitch))).on_hover_text(tr("Sounding pitch", "Nota que soa"));
                } else if self.note().is_none() {
                    ui.strong(tr("Empty string", "Corda vazia"));
                }
                let hint = if ui.ctx().screen_rect().width() < style::NARROW_WIDTH {
                    tr("Tap a fret to select it; tap the field to replace it.", "Toque na casa para selecioná-la e no campo para alterá-la.")
                } else {
                    tr("Select a string at a beat. Type a fret and press Enter.", "Selecione uma corda no tempo desejado. Digite a casa e pressione Enter.")
                };
                ui.label(RichText::new(hint).small().color(p.text_dim));
            });
        }
        ui.separator();
        self.score_view(ui);
        Outcome::Stay
    }
}

fn techniques(ui: &mut Ui, n: &TabNote) -> Option<Edit> {
    let mut edit = None;
    if ui
        .selectable_label(n.hammer, tr("Hammer-on / pull-off", "Hammer-on / pull-off"))
        .clicked()
    {
        edit = Some(Edit::Hammer(!n.hammer));
        ui.close();
    }
    if ui.selectable_label(n.palm_mute, tr("Palm mute", "Palm mute")).clicked() {
        edit = Some(Edit::PalmMute(!n.palm_mute));
        ui.close();
    }
    let none = tr("None", "Nenhum");
    ui.menu_button(tr("Bend", "Bend"), |ui| {
        for (label, value) in [
            (none, None),
            (tr("Half step", "Meio tom"), Some(Bend::up(2, false))),
            (tr("Whole step", "Um tom"), Some(Bend::up(4, false))),
            (tr("Whole step + release", "Um tom + soltar"), Some(Bend::up(4, true))),
        ] {
            if ui.selectable_label(n.bend == value, label).clicked() {
                edit = Some(Edit::Bend(value));
                ui.close();
            }
        }
    });
    ui.menu_button(tr("Slide", "Slide"), |ui| {
        for (label, value) in [
            (none, None),
            (tr("Shift slide", "Slide com palhetada"), Some(SlideOut::Shift)),
            (tr("Legato slide", "Slide ligado"), Some(SlideOut::Legato)),
            (tr("Slide off down", "Sair descendo"), Some(SlideOut::Down)),
            (tr("Slide off up", "Sair subindo"), Some(SlideOut::Up)),
        ] {
            if ui.selectable_label(n.slide == value, label).clicked() {
                edit = Some(Edit::Slide(value));
                ui.close();
            }
        }
    });
    ui.menu_button(tr("Harmonic", "Harmônico"), |ui| {
        for (label, value) in [
            (none, None),
            (tr("Natural", "Natural"), Some(Harmonic::Natural)),
            (tr("Artificial", "Artificial"), Some(Harmonic::Artificial)),
            (tr("Pinch", "Pinçado"), Some(Harmonic::Pinch)),
            (tr("Tapped", "Com tapping"), Some(Harmonic::Tapped)),
            (tr("Semi", "Semi"), Some(Harmonic::Semi)),
        ] {
            if ui.selectable_label(n.harmonic == value, label).clicked() {
                edit = Some(Edit::Harmonic(value));
                ui.close();
            }
        }
    });
    edit
}
