//! Settings for one controller. Learn/dispatch and the monitor belong to the router;
//! picking a destination, opening a row or previewing an import must not edit a profile.

use std::collections::HashMap;

use eframe::egui::{self, RichText, Ui};

use crate::backend::midi::MidiInputManager;
use crate::frontend::style::{self, Palette};
use crate::shared::i18n::tr;
use crate::shared::midi::{
    Curve, Expression, MidiAction, MidiBinding, MidiPrefs, MidiProfile, MidiTrigger, ProgramMap, SwitchMode, SyncDivision,
    knob::PedalKnob,
    router::{Learn, MidiMonitor},
    wire::MidiEvent,
};
use crate::shared::pedals::PedalInstance;
use crate::shared::settings::PresetRef;
use crate::trf;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Controls,
    Programs,
    Clock,
    Json,
}

/// A row is edited on a private copy until Save. Only one form is open at a time;
/// changing port/pane and starting Learn discard the draft before another row can move.
#[derive(Clone, Copy)]
struct Draft<T> {
    index: Option<usize>,
    row: T,
}

enum RowChange<T> {
    Set(Option<usize>, T),
    Remove(usize),
}

impl<T> RowChange<T> {
    fn apply(self, rows: &mut Vec<T>) {
        match self {
            Self::Set(None, row) => rows.push(row),
            Self::Set(Some(i), row) => rows[i] = row,
            Self::Remove(i) => {
                rows.remove(i);
            }
        }
    }
}

/// `profile_mut()` forks the base profile for a new port. Return a command only for an
/// explicit, non-noop edit, never just to give an egui widget a mutable reference.
fn row_buttons<T: Copy + PartialEq>(
    ui: &mut Ui,
    draft: &mut Option<Draft<T>>,
    rows: &[T],
    problem: Option<&str>,
) -> Option<RowChange<T>> {
    let d = (*draft)?;
    if d.index.is_some_and(|i| i >= rows.len()) {
        *draft = None;
        ui.label(tr("This mapping no longer exists.", "Este mapeamento já não existe."));
        return None;
    }
    if let Some(problem) = problem {
        ui.colored_label(Palette::of(ui.ctx()).warn, problem);
    }
    let mut change = None;
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(problem.is_none(), egui::Button::new(tr("Save mapping", "Salvar mapeamento"))).clicked() {
            if d.index.and_then(|i| rows.get(i)) != Some(&d.row) {
                change = Some(RowChange::Set(d.index, d.row));
            }
            *draft = None;
        }
        if ui.button(tr("Cancel", "Cancelar")).clicked() {
            *draft = None;
        }
        if let Some(i) = d.index
            && ui.button(tr("Remove mapping", "Remover mapeamento")).clicked()
        {
            change = Some(RowChange::Remove(i));
            *draft = None;
        }
    });
    change
}

pub struct MidiEditor {
    pub learning: Option<Learn>,
    pub monitor: MidiMonitor,
    /// Latched until the app releases held switches and cancels expression ramps.
    pub invalidate: bool,
    pane: Pane,
    destination: MidiAction,
    binding: Option<Draft<MidiBinding>>,
    program: Option<Draft<ProgramMap>>,
    learn_slot: usize,
    focus_form: bool,
    transfer: Transfer,
}

impl Default for MidiEditor {
    fn default() -> Self {
        Self {
            learning: None,
            monitor: MidiMonitor::default(),
            invalidate: false,
            pane: Pane::Controls,
            destination: MidiAction::OutputVolume,
            binding: None,
            program: None,
            learn_slot: 0,
            focus_form: false,
            transfer: Transfer::default(),
        }
    }
}

impl MidiEditor {
    /// Returns whether the app should save settings. Routine port scans are performed by
    /// `AudioApp`; the editor requests an extra scan only when the user asks for one.
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        prefs: &mut MidiPrefs,
        setlist: &[PresetRef],
        chain: &[PedalInstance],
        midi: &mut MidiInputManager,
    ) -> bool {
        let port_changed = port_ui(ui, prefs, midi);
        if port_changed {
            self.clear_drafts();
            self.monitor = MidiMonitor::default();
        }
        let profile_name = prefs.input_port.as_deref().unwrap_or(tr("Default", "Padrão"));
        let inherited = prefs.input_port.as_ref().is_some_and(|p| !prefs.profiles.contains_key(p));
        ui.label(if inherited {
            trf!("Profile: {profile_name} · using defaults until edited", "Perfil: {profile_name} · usa o padrão até ser editado")
        } else {
            trf!("Profile: {profile_name}", "Perfil: {profile_name}")
        });
        monitor_ui(ui, &self.monitor);
        if let Some(learn) = &self.learning {
            let prompt = match learn {
                Learn::Binding(action) if action.range().is_some() => {
                    trf!("Move a CC for {}", "Mova um CC para {}", action.label())
                }
                Learn::Binding(MidiAction::SetlistSlot) => tr("Send a program change", "Envie um program change").into(),
                Learn::Binding(action) => trf!("Play a control for {}", "Acione um controle para {}", action.label()),
                Learn::Program { slot } => {
                    trf!("Send bank select + PC for slot {}", "Envie banco + PC para o item {}", slot.saturating_add(1))
                }
            };
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(Palette::of(ui.ctx()).accent, prompt);
                if ui.button(tr("Cancel learn", "Cancelar aprendizado")).clicked() {
                    self.learning = None;
                }
            });
        }
        ui.separator();
        let before = self.pane;
        ui.horizontal_wrapped(|ui| {
            for (pane, text) in [
                (Pane::Controls, tr("Controls", "Controles")),
                (Pane::Programs, tr("Program map", "Programas")),
                (Pane::Clock, tr("Clock & sync", "Clock e sinc.")),
                (Pane::Json, "JSON"),
            ] {
                ui.selectable_value(&mut self.pane, pane, text);
            }
        });
        if self.pane != before {
            self.clear_drafts();
        }
        ui.add_space(style::space::XS);
        let edited = match self.pane {
            Pane::Controls => self.controls_ui(ui, prefs, chain),
            Pane::Programs => self.programs_ui(ui, prefs, setlist),
            Pane::Clock => clock_ui(ui, prefs),
            Pane::Json => self.transfer.ui(ui, prefs),
        };
        let changed = port_changed || edited;
        if changed {
            self.invalidate = true;
            self.learning = None;
        }
        changed
    }

    fn clear_drafts(&mut self) {
        self.learning = None;
        self.binding = None;
        self.program = None;
        self.focus_form = false;
        self.transfer = Transfer::default();
    }

    fn controls_ui(&mut self, ui: &mut Ui, prefs: &mut MidiPrefs, chain: &[PedalInstance]) -> bool {
        let profile = prefs.profile();
        if let Some(d) = &mut self.binding {
            let title = ui.strong(tr("Edit control mapping", "Editar mapeamento de controle"));
            if std::mem::take(&mut self.focus_form) {
                title.scroll_to_me(Some(egui::Align::TOP));
            }
            let old_action = d.row.action;
            destination_picker(ui, &mut d.row.action, chain);
            if old_action != d.row.action {
                let trigger = if d.row.action.accepts(d.row.trigger) { d.row.trigger } else { default_trigger(d.row.action) };
                d.row = MidiBinding::new(trigger, d.row.action); // Different knob, different native range.
            }
            if !available(d.row.action, chain) {
                unavailable_label(ui);
            }
            trigger_ui(ui, &mut d.row);
            response_ui(ui, &mut d.row);
            let problem = if !d.row.trigger.valid() || !d.row.action.accepts(d.row.trigger) {
                Some(tr("Choose a compatible MIDI source.", "Escolha uma origem MIDI compatível."))
            } else if d.row.action.range().is_some() && d.row.expression_value(0).is_none() {
                Some(tr("Check the native endpoints and smoothing time.", "Confira os limites nativos e o tempo de suavização."))
            } else {
                profile.bindings.iter().enumerate().any(|(i, b)| Some(i) != d.index && b.action == d.row.action).then(|| {
                    tr(
                        "This destination already has a mapping. Edit that row instead.",
                        "Este destino já está mapeado. Edite essa linha.",
                    )
                })
            };
            binding_warnings(ui, profile, d.row, d.index);
            if let Some(change) = row_buttons(ui, &mut self.binding, &profile.bindings, problem) {
                change.apply(&mut prefs.profile_mut().bindings);
                return true;
            }
            return false;
        }

        let previous = self.destination;
        if !available(self.destination, chain) {
            self.destination = MidiAction::OutputVolume;
        }
        destination_picker(ui, &mut self.destination, chain);
        if previous != self.destination {
            self.learning = None;
        }
        let existing = profile.bindings.iter().position(|b| b.action == self.destination);
        ui.horizontal_wrapped(|ui| {
            if learn_button(ui, tr("Learn control", "Aprender controle")) {
                self.learning = Some(Learn::Binding(self.destination));
            }
            let manual = if existing.is_some() {
                tr("Edit manually", "Editar manualmente")
            } else {
                tr("Map manually", "Mapear manualmente")
            };
            if ui.button(manual).clicked() {
                self.learning = None;
                self.binding = Some(Draft {
                    index: existing,
                    row: existing
                        .map(|i| profile.bindings[i])
                        .unwrap_or_else(|| MidiBinding::new(default_trigger(self.destination), self.destination)),
                });
            }
        });
        ui.separator();
        ui.strong(trf!("Mapped controls ({})", "Controles mapeados ({})", profile.bindings.len()));
        if profile.bindings.is_empty() {
            ui.weak(tr(
                "Choose a destination, then learn a controller or enter its numbers.",
                "Escolha um destino e acione Aprender ou informe os números do controle.",
            ));
        }
        let mut counts = HashMap::new();
        for b in &profile.bindings {
            *counts.entry(b.trigger).or_insert(0usize) += 1;
        }
        for (i, &b) in profile.bindings.iter().enumerate() {
            ui.push_id(("binding", i), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(action_label(b.action, chain));
                    ui.monospace(b.trigger.label());
                    if ui.button(tr("Edit", "Editar")).clicked() {
                        self.learning = None;
                        self.binding = Some(Draft { index: Some(i), row: b });
                        self.focus_form = true;
                    }
                    if learn_button(ui, tr("Relearn", "Reaprender")) {
                        self.learning = Some(Learn::Binding(b.action));
                    }
                });
                if !available(b.action, chain) {
                    unavailable_label(ui);
                }
                if counts[&b.trigger] > 1 {
                    let count = counts[&b.trigger];
                    ui.colored_label(
                        Palette::of(ui.ctx()).warn,
                        trf!("Shared trigger: {count} destinations", "Controle compartilhado: {count} destinos"),
                    );
                }
                if shadows_pc(profile, b.trigger) {
                    exact_label(ui);
                }
            });
        }
        false
    }

    fn programs_ui(&mut self, ui: &mut Ui, prefs: &mut MidiPrefs, setlist: &[PresetRef]) -> bool {
        let mut fallback = prefs.profile().program_fallback;
        let changed =
            ui.checkbox(&mut fallback, tr("Direct slot for unmapped programs", "Item direto para programas sem mapa")).changed();
        if changed {
            prefs.profile_mut().program_fallback = fallback;
        }
        ui.weak(tr("Priority: exact channel/bank/PC first, then PC bindings for the channel, then direct slot. Direct slot = 1 + PC + 128 × LSB + 16384 × MSB.",
                   "Prioridade: primeiro canal/banco/PC exatos, depois vínculos de PC do canal, por último o item direto. Item direto = 1 + PC + 128 × LSB + 16384 × MSB."));
        let rows = &prefs.profile().programs;
        if let Some(d) = &mut self.program {
            let title = ui.strong(tr("Program entry", "Entrada de programa"));
            if std::mem::take(&mut self.focus_form) {
                title.scroll_to_me(Some(egui::Align::TOP));
            }
            ui.horizontal_wrapped(|ui| {
                channel_field(ui, &mut d.row.address.channel);
                integer(ui, "MSB", &mut d.row.address.msb, 0..=127);
                integer(ui, "LSB", &mut d.row.address.lsb, 0..=127);
                integer(ui, "PC", &mut d.row.address.program, 0..=127);
            });
            ui.horizontal_wrapped(|ui| {
                slot_field(ui, &mut d.row.slot);
                ui.label(slot_caption(d.row.slot, setlist));
            });
            let problem = rows.iter().enumerate().any(|(i, m)| Some(i) != d.index && m.address == d.row.address).then(|| {
                tr(
                    "That address is already mapped. Edit its row instead.",
                    "Esse endereço já está mapeado. Edite a linha correspondente.",
                )
            });
            if let Some(change) = row_buttons(ui, &mut self.program, rows, problem) {
                change.apply(&mut prefs.profile_mut().programs);
                return true;
            }
            return changed;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr("Add entry", "Adicionar entrada")).clicked() {
                self.learning = None;
                self.program = Some(Draft {
                    index: None,
                    row: ProgramMap { address: self.monitor.program.unwrap_or_default(), slot: self.learn_slot },
                });
            }
            slot_field(ui, &mut self.learn_slot);
            if learn_button(ui, tr("Learn program for slot", "Aprender programa para o item")) {
                self.learning = Some(Learn::Program { slot: self.learn_slot });
            }
        });
        ui.weak(tr(
            "Learn stores the next program with its current bank; an existing exact address is reassigned to this slot.",
            "Aprender grava o próximo programa com seu banco atual; se o endereço já existir, ele passa para este item.",
        ));
        ui.separator();
        ui.strong(trf!("Program entries ({})", "Entradas de programa ({})", rows.len()));
        for (i, &row) in rows.iter().enumerate() {
            ui.push_id(("pc", i), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.monospace(row.address.label());
                    ui.strong(trf!("Slot {}", "Item {}", row.slot.saturating_add(1)));
                    ui.label(slot_caption(row.slot, setlist));
                    if ui.button(tr("Edit", "Editar")).clicked() {
                        self.learning = None;
                        self.program = Some(Draft { index: Some(i), row });
                        self.focus_form = true;
                    }
                });
            });
        }
        changed
    }
}

fn learn_button(ui: &mut Ui, text: &str) -> bool {
    ui.add_enabled(!cfg!(target_os = "android"), egui::Button::new(text)).clicked()
}

#[cfg(target_os = "android")]
fn port_ui(ui: &mut Ui, _: &mut MidiPrefs, _: &mut MidiInputManager) -> bool {
    ui.label(tr(
        "MIDI hardware is unavailable on Android. You can still edit profiles manually.",
        "O MIDI por hardware não está disponível no Android. Você ainda pode editar perfis manualmente.",
    ));
    false
}

#[cfg(not(target_os = "android"))]
fn port_ui(ui: &mut Ui, prefs: &mut MidiPrefs, midi: &mut MidiInputManager) -> bool {
    let palette = Palette::of(ui.ctx());
    let none = tr("None", "Nenhuma");
    let mut picked = None;
    let width = (ui.available_width() - 94.0).clamp(80.0, 280.0);
    let name = tr("MIDI input", "Entrada MIDI");
    let label = ui.label(name);
    ui.horizontal_wrapped(|ui| {
        combo(ui, "midi_port", name, prefs.input_port.as_deref().unwrap_or(none), width, |ui| {
            if ui.selectable_label(prefs.input_port.is_none(), none).clicked() {
                picked = Some(None);
            }
            // Saved devices remain editable even when unplugged.
            for port in midi.ports().iter().chain(prefs.profiles.keys().filter(|p| !midi.ports().contains(p))) {
                if ui.selectable_label(prefs.input_port.as_ref() == Some(port), port).clicked() {
                    picked = Some(Some(port.clone()));
                }
            }
        })
        .labelled_by(label.id);
        if ui.button(tr("Refresh", "Atualizar")).clicked() {
            midi.refresh(prefs.input_port.as_deref(), true);
        }
    });
    let mut changed = false;
    if let Some(next) = picked
        && next != prefs.input_port
    {
        if let Some(port) = &next {
            let _ = midi.connect(port);
        } else {
            midi.disconnect();
        }
        // Keep the desired name even on failure; the manager reports the error and retries.
        prefs.input_port = next;
        changed = true;
    }
    let (color, status) = if midi.active_sense_lost() {
        (palette.warn, tr(
            "MIDI heartbeat lost. Check the controller cable.",
            "Sinal MIDI interrompido. Verifique o cabo do controlador.",
        ))
    } else if midi.port().is_some() {
        (palette.ok, tr("Connected", "Conectado"))
    } else if prefs.input_port.is_some() {
        (palette.warn, tr("Waiting for the selected port", "Aguardando a porta selecionada"))
    } else {
        (palette.text_dim, tr("No input selected", "Nenhuma entrada selecionada"))
    };
    ui.colored_label(color, status);
    if let Some(e) = midi.scan_error() {
        ui.colored_label(palette.warn, trf!("Port scan: {e}", "Busca de portas: {e}"));
    }
    if let Some(e) = midi.error() {
        ui.colored_label(palette.danger, trf!("Connection: {e}", "Conexão: {e}"));
    }
    changed
}

fn monitor_ui(ui: &mut Ui, monitor: &MidiMonitor) {
    let control = |(t, v): (MidiTrigger, u8)| format!("{} = {v}", t.label());
    let last = match monitor.last {
        Some(MidiEvent::Input(t, v)) => control((t, v)),
        Some(MidiEvent::Clock) => tr("Clock tick", "Pulso de clock").into(),
        Some(MidiEvent::Start) => tr("Start", "Início").into(),
        Some(MidiEvent::Continue) => tr("Continue", "Continuar").into(),
        Some(MidiEvent::Stop) => tr("Stop", "Parar").into(),
        None => "—".into(),
    };
    let played = monitor.control.map(control).unwrap_or_else(|| "—".into());
    let bpm = monitor.bpm.map(|v| format!("{v:.1} BPM")).unwrap_or_else(|| "—".into());
    ui.horizontal_wrapped(|ui| {
        ui.label(trf!("Last message: {last}", "Última mensagem: {last}"));
        ui.label(trf!("Last control: {played}", "Último controle: {played}"));
        ui.label(RichText::new(trf!("Clock: {bpm}", "Clock: {bpm}")).strong());
    });
    if let Some(addr) = monitor.program {
        ui.small(trf!("Last program: {}", "Último programa: {}", addr.label()));
    }
}

fn action_slot(action: MidiAction) -> Option<usize> {
    match action {
        MidiAction::TogglePedal(i) | MidiAction::PedalKnob { slot: i, .. } => Some(i),
        _ => None,
    }
}

fn available(action: MidiAction, chain: &[PedalInstance]) -> bool {
    match action {
        MidiAction::TogglePedal(i) => i < chain.len(),
        MidiAction::PedalKnob { slot, knob } => chain.get(slot).is_some_and(|p| knob.value(&p.description).is_some()),
        _ => true,
    }
}

fn unavailable_label(ui: &mut Ui) {
    ui.colored_label(Palette::of(ui.ctx()).warn, tr("Destination not in this chain", "Destino ausente nesta cadeia"));
}

fn action_label(action: MidiAction, chain: &[PedalInstance]) -> String {
    if let MidiAction::TogglePedal(i) = action
        && let Some(p) = chain.get(i)
    {
        return trf!("#{} {} · On/off", "#{} {} · Ligar/desligar", i + 1, p.description.name());
    }
    action.label()
}

/// Keep long device/target names inside the phone viewport and expose the selected
/// value to assistive technology (an ID-only egui combo has an empty accessible name).
fn combo(ui: &mut Ui, id: &str, name: &str, value: &str, width: f32, choices: impl FnOnce(&mut Ui)) -> egui::Response {
    let r = egui::ComboBox::from_id_salt(id)
        .width(width)
        .truncate()
        .selected_text(value)
        .show_ui(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            choices(ui);
        })
        .response;
    r.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, r.enabled(), name);
        info.current_text_value = Some(value.to_owned());
        info
    });
    r
}

/// Choose a group first: opening a pedal offers only its switch and its actual knobs.
fn destination_picker(ui: &mut Ui, action: &mut MidiAction, chain: &[PedalInstance]) {
    ui.scope(|ui| {
        ui.set_max_width(ui.available_width().min(490.0));
        ui.columns(2, |cols| {
            let ui = &mut cols[0];
            let group_name = tr("Destination group", "Grupo de destino");
            let label = ui.label(group_name);
            let group = action_slot(*action);
            let global = tr("Global", "Global");
            let group_text = |i: usize| {
                format!(
                    "#{} {}",
                    i.saturating_add(1),
                    chain.get(i).map(|p| p.description.name()).unwrap_or(tr("Missing pedal", "Pedal ausente"))
                )
            };
            let current = group.map(group_text).unwrap_or_else(|| global.into());
            // Compute the width before borrowing the column for the picker.
            let width = ui.available_width();
            combo(ui, "midi_group", group_name, &current, width, |ui| {
                if ui.selectable_label(group.is_none(), global).clicked() && group.is_some() {
                    *action = MidiAction::OutputVolume;
                }
                for i in 0..chain.len() {
                    if ui.selectable_label(group == Some(i), group_text(i)).clicked() && group != Some(i) {
                        *action = MidiAction::TogglePedal(i);
                    }
                }
            })
            .labelled_by(label.id);
            let target_text = |a: MidiAction| match a {
                MidiAction::TogglePedal(_) => tr("On/off", "Ligar/desligar").into(),
                MidiAction::PedalKnob { knob, .. } => knob.label().into(),
                a => a.label(),
            };
            let ui = &mut cols[1];
            let name = tr("Destination", "Destino");
            let label = ui.label(name);
            let width = ui.available_width();
            combo(ui, "midi_destination", name, &target_text(*action), width, |ui| {
                if let Some(slot) = action_slot(*action) {
                    let switch = MidiAction::TogglePedal(slot);
                    ui.selectable_value(action, switch, target_text(switch));
                    if let Some(p) = chain.get(slot) {
                        for &knob in PedalKnob::for_pedal(&p.description) {
                            ui.selectable_value(action, MidiAction::PedalKnob { slot, knob }, knob.label());
                        }
                    }
                } else {
                    for a in MidiAction::GLOBAL {
                        ui.selectable_value(action, a, a.label());
                    }
                }
            })
            .labelled_by(label.id);
        });
    });
}

fn default_trigger(action: MidiAction) -> MidiTrigger {
    if action == MidiAction::SetlistSlot {
        MidiTrigger::ProgramChange { channel: 0 }
    } else {
        MidiTrigger::ControlChange { channel: 0, controller: 1 }
    }
}

fn integer<T: egui::emath::Numeric>(ui: &mut Ui, label: &str, value: &mut T, range: std::ops::RangeInclusive<T>) -> bool {
    let id = ui.label(label).id;
    ui.add(egui::DragValue::new(value).range(range).speed(0.25)).labelled_by(id).changed()
}

fn channel_field(ui: &mut Ui, channel: &mut u8) {
    let mut shown = u16::from(*channel) + 1;
    if integer(ui, tr("Channel", "Canal"), &mut shown, 1..=16) {
        *channel = (shown - 1) as u8;
    }
}

fn slot_field(ui: &mut Ui, slot: &mut usize) {
    let mut shown = slot.saturating_add(1);
    if integer(ui, tr("Slot", "Item"), &mut shown, 1..=usize::MAX) {
        *slot = shown.saturating_sub(1);
    }
}

fn slot_caption(slot: usize, setlist: &[PresetRef]) -> String {
    match setlist.get(slot) {
        Some(PresetRef::Factory(name)) => name.clone(),
        // Don't open user preset files in the draw loop.
        Some(PresetRef::User(path)) => path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
        None if setlist.is_empty() => tr("Preset order (no setlist)", "Ordem de presets (sem setlist)").into(),
        None => tr("Not in the current setlist", "Fora da setlist atual").into(),
    }
}

fn trigger_ui(ui: &mut Ui, b: &mut MidiBinding) {
    let (ch, n, kind) = match b.trigger {
        MidiTrigger::ControlChange { channel, controller } => (channel, controller, "CC"),
        MidiTrigger::Note { channel, note } => (channel, note, tr("Note", "Nota")),
        MidiTrigger::ProgramChange { channel } => (channel, 0, "PC"),
    };
    let old = b.trigger;
    ui.horizontal_wrapped(|ui| {
        let name = tr("Source", "Origem");
        let id = ui.label(name).id;
        combo(ui, "midi_source", name, kind, 70.0, |ui| {
            for (t, name) in [
                (MidiTrigger::ControlChange { channel: ch, controller: n }, "CC"),
                (MidiTrigger::Note { channel: ch, note: n }, tr("Note", "Nota")),
                (MidiTrigger::ProgramChange { channel: ch }, "PC"),
            ] {
                if b.action.accepts(t) {
                    ui.selectable_value(&mut b.trigger, t, name);
                }
            }
        })
        .labelled_by(id);
        match &mut b.trigger {
            MidiTrigger::ControlChange { channel, controller } => {
                channel_field(ui, channel);
                integer(ui, "CC", controller, 0..=127);
            }
            MidiTrigger::Note { channel, note } => {
                channel_field(ui, channel);
                integer(ui, tr("Note", "Nota"), note, 0..=127);
            }
            MidiTrigger::ProgramChange { channel } => channel_field(ui, channel),
        }
    });
    if old != b.trigger && matches!(b.trigger, MidiTrigger::ProgramChange { .. }) {
        b.mode = SwitchMode::Rising;
    }
}

fn response_ui(ui: &mut Ui, b: &mut MidiBinding) {
    if let (Some((lo, hi)), Some(default)) = (b.action.range(), Expression::for_action(b.action)) {
        let before = b.expression.unwrap_or(default);
        let mut e = before;
        ui.small(trf!(
            "CC 0 uses Min; CC 127 uses Max. Native range: {lo} to {hi}. Swap the endpoints to reverse the sweep.",
            "CC 0 usa Mín; CC 127 usa Máx. Faixa nativa: {lo} a {hi}. Troque os limites para inverter o curso."
        ));
        ui.horizontal_wrapped(|ui| {
            for (label, v) in [(tr("Min", "Mín"), &mut e.min), (tr("Max", "Máx"), &mut e.max)] {
                let id = ui.label(label).id;
                ui.add(egui::DragValue::new(v).range(lo..=hi).speed((hi - lo) / 500.0).max_decimals(4)).labelled_by(id);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Curve", "Curva"));
            ui.selectable_value(&mut e.curve, Curve::Linear, tr("Linear", "Linear"));
            ui.selectable_value(&mut e.curve, Curve::Log, tr("Logarithmic", "Logarítmica"));
            integer(ui, tr("Smoothing (ms)", "Suavização (ms)"), &mut e.smoothing_ms, 0..=Expression::MAX_SMOOTHING_MS);
        });
        let legacy = b.expression.is_none() && b.action == MidiAction::OutputVolume;
        if legacy {
            ui.weak(tr(
                "Legacy volume taper is preserved until you change the expression settings.",
                "A curva de volume antiga é mantida até você alterar a expressão.",
            ));
        }
        if e != before || (legacy && ui.button(tr("Use these endpoints", "Usar estes limites")).clicked()) {
            b.expression = Some(e);
        }
    } else if matches!(b.trigger, MidiTrigger::ProgramChange { .. }) {
        ui.weak(tr("PC fires once per message; it has no release.", "O PC dispara uma vez por mensagem; não há soltura."));
    } else {
        ui.horizontal_wrapped(|ui| {
            let name = tr("Switch mode", "Modo do botão");
            let id = ui.label(name).id;
            combo(ui, "midi_mode", name, b.mode.label(), 185.0, |ui| {
                for mode in [SwitchMode::Rising, SwitchMode::AnyValue, SwitchMode::Momentary] {
                    if mode != SwitchMode::Momentary || b.action.can_hold() {
                        ui.selectable_value(&mut b.mode, mode, mode.label());
                    }
                }
            })
            .labelled_by(id);
        });
        ui.weak(match (b.mode, b.trigger) {
            (SwitchMode::AnyValue, MidiTrigger::Note { .. }) => {
                tr("Every note-on fires; releases are ignored.", "Cada note-on dispara a ação; soltar a nota não dispara.")
            }
            (SwitchMode::AnyValue, _) => tr(
                "Use this for a latching switch that sends 127, then 0 on the next press.",
                "Use para um botão alternante que envia 127 e, na próxima pisada, 0.",
            ),
            (SwitchMode::Momentary, _) => tr(
                "Active while held; releases when the note ends or CC falls below 64.",
                "Ativo enquanto pressionado; solta ao fim da nota ou quando o CC cai abaixo de 64.",
            ),
            (SwitchMode::Rising, _) => tr(
                "Fires on press (note-on or CC ≥ 64); release before pressing again.",
                "Dispara ao pressionar (note-on ou CC ≥ 64); solte antes de pressionar de novo.",
            ),
        });
    }
}

fn shadows_pc(profile: &MidiProfile, t: MidiTrigger) -> bool {
    matches!(t, MidiTrigger::ProgramChange { channel } if profile.programs.iter().any(|p| p.address.channel == channel))
}

fn exact_label(ui: &mut Ui) {
    ui.colored_label(
        Palette::of(ui.ctx()).warn,
        tr("Exact programs on this channel take priority.", "Programas exatos neste canal têm prioridade."),
    );
}

fn binding_warnings(ui: &mut Ui, profile: &MidiProfile, row: MidiBinding, index: Option<usize>) {
    for (_, b) in profile.bindings.iter().enumerate().filter(|(i, b)| Some(*i) != index && b.trigger == row.trigger) {
        ui.colored_label(Palette::of(ui.ctx()).warn, trf!("Also assigned to {}", "Também atribuído a {}", b.action.label()));
    }
    if shadows_pc(profile, row.trigger) {
        exact_label(ui);
    }
}

fn clock_ui(ui: &mut Ui, prefs: &mut MidiPrefs) -> bool {
    let profile = prefs.profile();
    let (mut follow, mut division) = (profile.follow_clock, profile.sync);
    ui.checkbox(
        &mut follow,
        tr("Follow MIDI clock and Start / Continue / Stop", "Seguir o clock MIDI e Iniciar / Continuar / Parar"),
    );
    ui.weak(tr(
        "24 clock pulses = one quarter note. Transport controls the metronome.",
        "24 pulsos de clock = uma semínima. O transporte controla o metrônomo.",
    ));
    let name = tr("Delay & tremolo division", "Divisão do delay e do tremolo");
    let id = ui.label(name).id;
    combo(ui, "midi_sync", name, division.label(), 185.0, |ui| {
        for d in SyncDivision::ALL {
            ui.selectable_value(&mut division, d, d.label());
        }
    })
    .labelled_by(id);
    ui.weak(tr(
        "The division also follows MIDI tap tempo and tempo CC, even with external clock disabled.",
        "A divisão também segue o tap tempo MIDI e o CC de andamento, mesmo com o clock externo desligado.",
    ));
    if (follow, division) == (profile.follow_clock, profile.sync) {
        return false;
    }
    let profile = prefs.profile_mut();
    profile.follow_clock = follow;
    profile.sync = division;
    true
}

#[derive(Default)]
struct Transfer {
    pending: Option<MidiProfile>,
    waiting_for_paste: bool,
    notice: Option<Result<String, String>>,
}

impl Transfer {
    fn preview(&mut self, result: Result<MidiProfile, String>) {
        self.pending = None;
        self.waiting_for_paste = false;
        self.notice = match result {
            Ok(p) => {
                self.pending = Some(p);
                None
            }
            Err(e) => Some(Err(e)),
        };
    }

    fn confirm(&mut self, prefs: &mut MidiPrefs) -> bool {
        let Some(incoming) = self.pending.take() else { return false };
        let changed = prefs.profile() != &incoming;
        if changed {
            *prefs.profile_mut() = incoming;
        }
        self.notice = Some(Ok(tr("Profile imported.", "Perfil importado.").into()));
        changed
    }

    fn ui(&mut self, ui: &mut Ui, prefs: &mut MidiPrefs) -> bool {
        ui.weak(tr(
            "Transfer just this controller's mappings and sync settings (JSON, max. 256 KiB).",
            "Transfira apenas os mapeamentos e a sincronização deste controlador (JSON, máx. 256 KiB).",
        ));
        if self.waiting_for_paste {
            // Borrow the platform's paste buffer: from_json checks bytes before parsing, and
            // we never copy arbitrary clipboard text into an unbounded text-edit widget.
            if let Some(result) = ui.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Paste(text) => Some(MidiProfile::from_json(text)),
                    _ => None,
                })
            }) {
                self.preview(result);
            }
        }
        if let Some(p) = &self.pending {
            let name = prefs.input_port.as_deref().unwrap_or(tr("Default", "Padrão"));
            ui.colored_label(
                Palette::of(ui.ctx()).warn,
                trf!(
                    "Replace profile “{name}”? Incoming: {} control(s), {} program(s), and clock settings.",
                    "Substituir o perfil “{name}”? O novo contém {} controle(s), {} programa(s) e ajustes de clock.",
                    p.bindings.len(),
                    p.programs.len()
                ),
            );
            let mut replace = false;
            ui.horizontal_wrapped(|ui| {
                replace = ui.button(tr("Replace profile", "Substituir perfil")).clicked();
                if ui.button(tr("Cancel import", "Cancelar importação")).clicked() {
                    self.pending = None;
                }
            });
            return replace && self.confirm(prefs);
        }
        ui.horizontal_wrapped(|ui| {
            #[cfg(not(target_os = "android"))]
            {
                if ui.button(tr("Import file…", "Importar arquivo…")).clicked()
                    && let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file()
                {
                    self.preview(read_profile_file(&path));
                }
                if ui.button(tr("Export file…", "Exportar arquivo…")).clicked()
                    && let Some(path) =
                        rfd::FileDialog::new().add_filter("JSON", &["json"]).set_file_name("midi-profile.json").save_file()
                {
                    self.notice = Some(
                        export_json(prefs.profile())
                            .and_then(|json| std::fs::write(path, json).map_err(|e| e.to_string()))
                            .map(|()| tr("Profile exported.", "Perfil exportado.").into()),
                    );
                }
            }
            if ui.button(tr("Copy JSON", "Copiar JSON")).clicked() {
                self.notice = Some(export_json(prefs.profile()).map(|json| {
                    ui.ctx().copy_text(json);
                    tr("Profile copied to the clipboard.", "Perfil copiado para a área de transferência.").into()
                }));
            }
            if ui.button(tr("Paste JSON", "Colar JSON")).clicked() {
                self.notice = None;
                self.waiting_for_paste = true;
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
        });
        if self.waiting_for_paste {
            ui.label(tr(
                "Waiting for clipboard text. Paste the JSON here (Ctrl/Cmd+V).",
                "Aguardando texto da área de transferência. Cole o JSON aqui (Ctrl/Cmd+V).",
            ));
            if ui.button(tr("Cancel paste", "Cancelar colagem")).clicked() {
                self.waiting_for_paste = false;
            }
        }
        if let Some(message) = &self.notice {
            match message {
                Ok(s) => {
                    ui.label(s);
                }
                Err(e) => {
                    ui.colored_label(Palette::of(ui.ctx()).danger, trf!("Profile error: {e}", "Erro no perfil: {e}"));
                }
            }
        }
        false
    }
}

fn too_large() -> String {
    tr("Profile exceeds 256 KiB", "O perfil excede 256 KiB").into()
}

fn export_json(profile: &MidiProfile) -> Result<String, String> {
    let json = profile.to_json()?;
    if json.len() > MidiProfile::MAX_JSON_BYTES { Err(too_large()) } else { Ok(json) }
}

#[cfg(not(target_os = "android"))]
fn read_profile_file(path: &std::path::Path) -> Result<MidiProfile, String> {
    let limit = MidiProfile::MAX_JSON_BYTES as u64;
    let metadata = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err(tr("Select a regular JSON file", "Selecione um arquivo JSON comum").into());
    }
    if metadata.len() > limit {
        return Err(too_large());
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    read_limited_profile(file)
}

#[cfg(not(target_os = "android"))]
fn read_limited_profile(reader: impl std::io::Read) -> Result<MidiProfile, String> {
    use std::io::Read;
    // Take is essential even after metadata: the file could grow while we're reading it.
    let mut bytes = Vec::new();
    reader.take(MidiProfile::MAX_JSON_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() > MidiProfile::MAX_JSON_BYTES {
        return Err(too_large());
    }
    MidiProfile::from_json(std::str::from_utf8(&bytes).map_err(|e| e.to_string())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::midi::ProgramAddress;

    #[test]
    fn midi_editor_redraw_does_not_save_or_fork_even_in_an_open_form() {
        let mut prefs = MidiPrefs { input_port: Some("Board".into()), ..Default::default() };
        let orphan = MidiAction::PedalKnob { slot: usize::MAX, knob: PedalKnob::AmpBass };
        prefs.base.bind(default_trigger(orphan), orphan);
        prefs.base.bind(default_trigger(MidiAction::OutputVolume), MidiAction::OutputVolume);
        prefs.base.bindings[1].expression = None; // Legacy taper isn't migrated by drawing.
        prefs.base.map_program(ProgramAddress::default(), 1);
        let original = prefs.clone();
        let mut editor = MidiEditor::default();
        let mut midi = MidiInputManager::new(); // No refresh, connection or OS dialogs in this test.
        let ctx = egui::Context::default();
        for width in [320.0, 1100.0] {
            for (pane, index) in [
                (Pane::Controls, None),
                (Pane::Controls, Some(0)),
                (Pane::Controls, Some(1)),
                (Pane::Programs, Some(0)),
                (Pane::Clock, None),
                (Pane::Json, None),
            ] {
                editor.clear_drafts();
                editor.pane = pane;
                if let Some(i) = index {
                    if pane == Pane::Programs {
                        editor.program = Some(Draft { index, row: prefs.profile().programs[i] });
                    } else {
                        editor.binding = Some(Draft { index, row: prefs.profile().bindings[i] });
                    }
                }
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 1000.0))),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        assert!(!editor.ui(ui, &mut prefs, &[], &[], &mut midi));
                    });
                });
                assert!(!editor.invalidate);
                assert_eq!(prefs, original);
                if pane == Pane::Controls && index == Some(1) {
                    assert!(editor.binding.unwrap().row.expression.is_none());
                }
            }
        }
        assert!(!available(orphan, &[]));
    }

    #[test]
    fn midi_editor_preview_is_not_a_write_and_replacement_is_port_local() {
        let mut prefs = MidiPrefs { input_port: Some("A".into()), ..Default::default() };
        prefs.base.bind(default_trigger(MidiAction::Tempo), MidiAction::Tempo);
        prefs.profiles.insert("B".into(), prefs.base.clone());
        let original = prefs.clone();
        let mut incoming = MidiProfile { follow_clock: true, ..Default::default() };
        incoming.map_program(ProgramAddress { program: 4, ..Default::default() }, 2);
        let json = export_json(&incoming).unwrap();
        let mut editor = MidiEditor::default();
        editor.transfer.preview(MidiProfile::from_json(&json));
        assert_eq!(prefs, original);
        editor.clear_drafts(); // Leaving the pane or changing ports cancels the pending replacement.
        assert!(!editor.transfer.confirm(&mut prefs));
        editor.transfer.preview(MidiProfile::from_json("{}"));
        assert!(matches!(editor.transfer.notice, Some(Err(_))));
        assert!(!editor.transfer.confirm(&mut prefs));
        assert_eq!(prefs, original);
        editor.transfer.preview(MidiProfile::from_json(&json));
        assert!(editor.transfer.confirm(&mut prefs));
        assert_eq!(prefs.profile(), &incoming);
        assert_eq!(prefs.base, original.base);
        assert_eq!(prefs.profiles["B"], original.profiles["B"]);
        editor.transfer.preview(MidiProfile::from_json(&json));
        assert!(!editor.transfer.confirm(&mut prefs), "identical import is a no-op");
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn midi_editor_json_reader_stops_before_parsing_unbounded_input() {
        use std::io::Read;
        let json = export_json(&MidiProfile::default()).unwrap();
        assert_eq!(read_limited_profile(json.as_bytes()).unwrap(), MidiProfile::default());
        let mut stream = std::io::repeat(b' ').take(u64::MAX);
        assert_eq!(read_limited_profile(&mut stream), Err(too_large()));
        assert_eq!(u64::MAX - stream.limit(), MidiProfile::MAX_JSON_BYTES as u64 + 1);
    }
}
