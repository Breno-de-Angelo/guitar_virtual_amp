//! "Settings" page: audio devices and buffer, input/output levels, theme
//! and UI scale, MIDI controller bindings (with MIDI learn), recordings,
//! keyboard shortcuts and where the app keeps its files.

use std::sync::LazyLock;

use eframe::egui::{self, RichText, Ui};

use crate::backend::midi::MidiInputManager;
use crate::backend::song_player::SongPlayer;
use crate::frontend::devices::{AudioStatus, DeviceManager};
use crate::frontend::lib::latency::{LatencyProbe, ProbeState};
use crate::frontend::style::{self, Palette};
use super::midi_settings::MidiEditor;
use crate::frontend::ui::recording_library::RecordingLibrary;
use crate::shared::pedals::PedalInstance;
use crate::shared::i18n::{LanguagePref, tr};
use crate::shared::settings::{AppSettings, SettingsWarning, ThemePref, settings_warning};
use crate::shared::tab::library::words;
use crate::trf;

/// `(keys, what they do in English, in Portuguese)`, shown here and in the
/// F1 overlay.
pub const SHORTCUTS: &[(&str, &str, &str)] = &[
    ("Ctrl+Z / Ctrl+Shift+Z (Ctrl+Y)", "Undo / redo pedal edits", "Desfazer / refazer edições dos pedais"),
    ("1 … 9", "Bypass / enable pedal 1-9", "Desligar / ligar o pedal 1-9"),
    ("PageUp / PageDown", "Previous / next preset (setlist)", "Preset anterior / próximo (setlist)"),
    ("Ctrl+S", "Save the current preset", "Salvar o preset atual"),
    ("M", "Mute / unmute the output", "Silenciar / reativar a saída"),
    ("T", "Tap tempo", "Marcar o tempo (tap)"),
    ("K", "Start / stop the metronome", "Iniciar / parar o metrônomo"),
    ("L", "Looper: record / play / overdub", "Looper: gravar / tocar / sobrepor"),
    ("Ctrl+R", "Start / stop recording", "Iniciar / parar a gravação"),
    ("Space", "Play / pause the tab (Tabs page)", "Tocar / pausar a tab (página Tabs)"),
    ("J", "Tap a hit in drum practice (Tabs page)", "Marcar uma batida na prática de bateria (página Tabs)"),
    ("Ctrl+1 … Ctrl+7", "Switch page", "Trocar de página"),
    ("F1", "Show these shortcuts", "Mostrar estes atalhos"),
];

/// Launches the file manager. The library waits for its exit on a worker.
#[cfg(not(target_os = "android"))]
pub(super) fn launch_folder(path: &std::path::Path) -> std::io::Result<std::process::Child> {
    std::fs::create_dir_all(path)?;
    let opener = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    std::process::Command::new(opener).arg(path).spawn()
}

/// Best-effort shortcut for the Settings file locations.
#[cfg(not(target_os = "android"))]
pub fn open_folder(path: &std::path::Path) {
    let _ = launch_folder(path);
}

/// The page's sections, in order, for the index at the top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Audio,
    Latency,
    Levels,
    Appearance,
    Midi,
    Recordings,
    Shortcuts,
    Files,
}

impl Section {
    const ALL: [Section; 8] = [
        Section::Audio,
        Section::Latency,
        Section::Levels,
        Section::Appearance,
        Section::Midi,
        Section::Recordings,
        Section::Shortcuts,
        Section::Files,
    ];

    /// Both titles and the terms someone might look for inside the section.
    fn entry(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Audio => (
                "🔊 Audio", "🔊 Áudio",
                "input output devices interface microphone buffer size frames DSP retry restart \
                 dispositivos entrada saída microfone tamanho do buffer tentar de novo reiniciar",
            ),
            Self::Latency => (
                "⏱ Latency and analysis", "⏱ Latência e análise",
                "measure round trip practice mode extra dry signal tuner analyzer medir ida e volta modo prática sinal seco afinador analisador",
            ),
            Self::Levels => ("🔉 Levels", "🔉 Níveis", "input gain master output volume dB ganho de entrada volume geral saída"),
            Self::Appearance => (
                "🎨 Appearance", "🎨 Aparência",
                "theme dark light system language English Portuguese UI scale zoom tema escuro claro sistema idioma inglês português escala da interface",
            ),
            Self::Midi => (
                "🎹 MIDI controller", "🎹 Controlador MIDI",
                "input port learn bindings mapping footswitch CC pedal porta de entrada aprender vincular desvincular mapeamento",
            ),
            Self::Recordings => ("⏺ Recordings", "⏺ Gravações", "record takes WAV open folder gravar abrir pasta de gravação"),
            Self::Shortcuts => ("⌨ Keyboard shortcuts", "⌨ Atalhos de teclado", "keys hotkeys Ctrl F1 teclas comandos"),
            Self::Files => ("📁 Files", "📁 Arquivos", "folders paths presets settings app data downloads models tabs pastas de presets caminhos ajustes dados modelos"),
        }
    }

    fn title(self) -> &'static str {
        let (en, pt, _) = self.entry();
        tr(en, pt)
    }

    fn matching(query: &str) -> impl Iterator<Item = Self> {
        // The vocabulary is static; don't fold it again on every keystroke or repaint.
        static INDEX: LazyLock<[Vec<String>; Section::ALL.len()]> = LazyLock::new(|| {
            Section::ALL.map(|section| {
                let (en, pt, aliases) = section.entry();
                words(&format!("{en} {pt} {aliases}"))
            })
        });
        let terms = words(query);
        Self::ALL.into_iter().zip(INDEX.iter()).filter_map(move |(section, indexed)| {
            terms.iter().all(|term| indexed.iter().any(|word| word.starts_with(term))).then_some(section)
        })
    }
}

/// Filter jump destinations, never the cards: audio errors and Retry stay in the page.
fn section_navigation(ui: &mut Ui, query: &mut String) -> Option<Section> {
    let mut jump = None;
    ui.horizontal(|ui| {
        let popup_width = ui.available_width().min(260.0);
        let find = ui.button(tr("Find section…", "Buscar seção…"));
        egui::Popup::menu(&find)
            .width(popup_width)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                let label = ui.label(tr("Search by section or setting", "Buscar por seção ou ajuste"));
                let field = ui.add(egui::TextEdit::singleline(query)
                    .hint_text(tr("e.g. volume, theme", "Ex.: volume, tema"))
                    .min_size(egui::vec2(0.0, ui.spacing().interact_size.y))
                    .vertical_align(egui::Align::Center))
                    .labelled_by(label.id);
                // Don't summon the on-screen keyboard just to browse the list.
                if find.clicked() && !ui.input(|i| i.has_touch_screen()) {
                    field.request_focus();
                }
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if !query.is_empty() && ui.button(tr("Clear search", "Limpar busca")).clicked() {
                    query.clear();
                    field.request_focus();
                }
                let mut results = Section::matching(query).peekable();
                if results.peek().is_none() {
                    ui.label(tr("No matching sections.", "Nenhuma seção encontrada."));
                    if enter {
                        field.request_focus();
                    }
                } else {
                    // Room for every section: a hidden last entry gives no hint that the list scrolls.
                    egui::ScrollArea::vertical().max_height(ui.ctx().screen_rect().height() * 0.6).show(ui, |ui| {
                        for (i, section) in results.enumerate() {
                            if ui.button(section.title()).clicked() || (enter && i == 0) {
                                jump = Some(section);
                                ui.close();
                            }
                        }
                    });
                }
            });

        // Keep one-click jumps while they fit, accounting for the rail and translated labels.
        for section in Section::ALL {
            let title = section.title();
            let text = egui::WidgetText::from(title)
                .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button);
            if text.size().x + 2.0 * ui.spacing().button_padding.x > ui.available_width() {
                break;
            }
            if ui.button(title).clicked() {
                jump = Some(section);
            }
        }
    });
    jump
}

/// One level slider row: label (fixed width, so the sliders line up),
/// slider with its value, and a reset-to-0-dB button. On narrow windows
/// the label goes on its own line. Returns whether the value changed.
fn level_row(
    ui: &mut Ui,
    label: &str,
    hover: Option<&str>,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    label_width: f32,
    narrow: bool,
) -> bool {
    let mut changed = false;
    if narrow {
        ui.label(label);
    }
    ui.horizontal(|ui| {
        if !narrow {
            ui.allocate_ui_with_layout(
                egui::vec2(label_width, ui.spacing().interact_size.y),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_width(label_width);
                    ui.label(label);
                },
            );
        }
        if narrow {
            // Leave room for the value box and the reset button.
            ui.spacing_mut().slider_width = (ui.available_width() - 150.0).max(80.0);
        } else {
            ui.spacing_mut().slider_width = 220.0;
        }
        let response = ui.add(egui::Slider::new(value, range).suffix(" dB").fixed_decimals(1));
        let response = match hover {
            Some(text) => response.on_hover_text(text),
            None => response,
        };
        changed |= response.changed();
        let reset = ui
            .add_enabled(*value != 0.0, egui::Button::new("⟲ 0 dB"))
            .on_hover_text(tr("Reset to 0 dB", "Voltar a 0 dB"))
            .on_disabled_hover_text(tr("Already at 0 dB", "Já está em 0 dB"));
        if reset.clicked() {
            *value = 0.0;
            changed = true;
        }
    });
    changed
}

pub struct SettingsPage {
    pub midi: MidiEditor,
    // The app polls library jobs even while another page is open.
    pub(crate) recordings: RecordingLibrary,
    /// Only filters the section picker for this session, not a saved setting.
    section_query: String,
    /// A section another page asked to show (e.g. Recordings after a loop export).
    pending_jump: Option<Section>,
}

/// What the page changed.
#[derive(Default)]
pub struct SettingsOutput {
    /// Input gain / output volume moved: push them to the audio thread.
    pub levels_changed: bool,
    /// The dry/processed analysis choice changed.
    pub analysis_changed: bool,
    pub start_latency_probe: bool,
    pub open_onboarding: bool,
    pub cancel_latency_probe: bool,
    /// Practice mode's extra latency should become this (ms).
    pub use_extra_latency_ms: Option<f32>,
    /// Settings changed: save them (debounced by the caller).
    pub save: bool,
}

impl SettingsPage {
    pub fn new(player: SongPlayer) -> Self {
        Self {
            midi: MidiEditor::default(),
            recordings: RecordingLibrary::new(player),
            section_query: String::new(),
            pending_jump: None,
        }
    }

    pub(crate) fn show_recordings(&mut self) {
        self.pending_jump = Some(Section::Recordings);
    }

    /// A finished take belongs on the newest page, even if a scan was in flight.
    pub fn invalidate_recordings(&mut self) {
        self.recordings.invalidate();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        devices: &mut DeviceManager,
        chain: &[PedalInstance],
        settings: &mut AppSettings,
        midi: &mut MidiInputManager,
        probe: &LatencyProbe,
        muted: bool,
        recording: bool,
    ) -> SettingsOutput {
        let palette = Palette::of(ui.ctx());
        let mut out = SettingsOutput::default();
        let mut save = false;
        let narrow = ui.ctx().screen_rect().width() < style::NARROW_WIDTH;
        // A settings file that couldn't be read or written: say so, never only in a log.
        match settings_warning() {
            Some(SettingsWarning::NoConfigDir) => {
                ui.colored_label(palette.warn, tr(
                    "No settings folder is available. Changes won't be saved. Check that the app can access your configuration folder, then restart.",
                    "A pasta de ajustes está indisponível. As alterações não serão salvas. Verifique se o app tem acesso à pasta de configuração e reinicie o app.",
                ));
            }
            Some(SettingsWarning::Load(detail)) => {
                ui.colored_label(palette.warn, trf!(
                    "Could not load all settings. Saving is paused to protect the original file. Repair it or move it aside, then restart.\n{detail}",
                    "Não foi possível carregar todos os ajustes. O salvamento está suspenso para proteger o arquivo original. Corrija ou mova o arquivo e reinicie o app.\n{detail}",
                ));
            }
            Some(SettingsWarning::Save(detail)) => {
                ui.colored_label(palette.warn, trf!(
                    "Settings weren't saved. Check the folder permissions and free space, then retry. If a new settings file appeared, restart to load it.\n{detail}",
                    "Os ajustes não foram salvos. Verifique as permissões da pasta e o espaço livre e tente de novo. Se apareceu um novo arquivo de ajustes, reinicie o app para carregá-lo.\n{detail}",
                ));
                save = ui.button(tr("Retry save", "Tentar salvar de novo")).clicked();
            }
            None => {}
        }
        if ui.button(tr("Sound check…", "Passagem de som…"))
            .on_hover_text(tr("Guided setup: devices, buffer, latency and a starter tone", "Configuração guiada: dispositivos, buffer, latência e um timbre inicial"))
            .clicked()
        {
            out.open_onboarding = true;
        }
        let mut jump_to = section_navigation(ui, &mut self.section_query).or(self.pending_jump.take());
        if jump_to.is_some_and(|s| s != Section::Recordings) { self.recordings.stop_preview(); }
        ui.add_space(style::space::XS);
        egui::ScrollArea::vertical().id_salt("settings_scroll").auto_shrink([false, false]).show(ui, |ui| {
            let mut section = |ui: &mut Ui, which: Section, body: &mut dyn FnMut(&mut Ui)| {
                if jump_to == Some(which) {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                    jump_to = None;
                }
                style::card_frame(&palette).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    style::section_title(ui, which.title());
                    ui.add_space(style::space::XS);
                    body(ui);
                });
                ui.add_space(style::space::M);
            };

            section(ui, Section::Audio, &mut |ui| {
                if recording {
                    ui.label(tr("Stop recording to change or restart audio devices.", "Pare a gravação para alterar ou reiniciar os dispositivos de áudio."));
                }
                ui.add_enabled_ui(!recording, |ui| devices.ui(ui, chain, settings));
            });

            section(ui, Section::Latency, &mut |ui| {
                ui.label(
                    RichText::new(
                        tr(
                            "Practice mode compensates the time sound takes to go out and come back in. \
                             Measure it: point the microphone at the speakers (or connect the output to the input \
                             with a cable), keep the guitar quiet, and press Measure.",
                            "O modo prática compensa o tempo que o som leva para sair e voltar. \
                             Meça: aponte o microfone para as caixas (ou ligue a saída na entrada \
                             com um cabo), deixe a guitarra em silêncio e clique em Medir.",
                        ),
                    )
                    .small()
                    .color(palette.text_dim),
                );
                ui.horizontal_wrapped(|ui| {
                    if probe.running() {
                        ui.spinner();
                        if let ProbeState::Running { done, of } = probe.state() {
                            ui.label(trf!("Listening for pulse {}/{of}…", "Ouvindo o pulso {}/{of}…", (*done + 1).min(*of)));
                        }
                        if ui.button(tr("Cancel", "Cancelar")).clicked() {
                            out.cancel_latency_probe = true;
                        }
                    } else {
                        let ready = devices.audio_running() && !muted;
                        if ui.add_enabled(ready, egui::Button::new(tr("⏱ Measure latency", "⏱ Medir latência"))).clicked() {
                            out.start_latency_probe = true;
                        }
                        if !ready {
                            ui.label(RichText::new(tr("(needs audio running and unmuted)", "(precisa do áudio ativo e sem mudo)")).color(palette.text_dim));
                        }
                    }
                });
                match probe.state() {
                    ProbeState::Done { latency_secs, heard } => {
                        let measured_ms = (*latency_secs * 1000.0) as f32;
                        let reported_ms = devices.configured_latency_secs * 1000.0;
                        let extra = measured_ms - reported_ms;
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(trf!("Round trip: {measured_ms:.1} ms", "Ida e volta: {measured_ms:.1} ms")).strong().color(palette.ok));
                            ui.label(
                                RichText::new(trf!(
                                    "(the driver reports {reported_ms:.1} ms, so {extra:+.1} ms extra; {heard} pulses heard)",
                                    "(o driver informa {reported_ms:.1} ms, então {extra:+.1} ms a mais; {heard} pulsos ouvidos)"
                                ))
                                .color(palette.text_dim),
                            );
                            if ui.button(tr("Use for practice mode", "Usar no modo prática")).clicked() {
                                out.use_extra_latency_ms = Some(extra);
                            }
                        });
                    }
                    ProbeState::Failed(why) => {
                        ui.colored_label(palette.warn, why);
                    }
                    _ => {}
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(trf!(
                        "Practice extra latency: {:+.0} ms",
                        "Latência extra da prática: {:+.0} ms",
                        settings.practice.extra_latency_ms
                    ));
                });
                ui.separator();
                if ui
                    .checkbox(
                        &mut settings.ui.analysis_dry,
                        tr(
                            "Tuner, analyzer and pitch-only practice listen before the pedals",
                            "Afinador, analisador e prática sem técnicas ouvem antes dos pedais",
                        ),
                    )
                    .on_hover_text(tr(
                        "Effects can obscure pitch. Technique practice always listens before the pedals; the sound you hear is unchanged.",
                        "Efeitos podem mascarar a altura. A prática de técnicas sempre ouve antes dos pedais, sem mudar o som que você ouve.",
                    ))
                    .changed()
                {
                    out.analysis_changed = true;
                    save = true;
                }
                ui.separator();
                save |= super::practice_inputs::options(ui, &mut settings.practice.input, None);
            });

            section(ui, Section::Levels, &mut |ui| {
                let prefs = &mut settings.ui;
                let gain_label = tr("Input gain", "Ganho de entrada");
                let volume_label = tr("Master volume", "Volume geral");
                let label_width = [gain_label, volume_label]
                    .iter()
                    .map(|text| {
                        egui::WidgetText::from(*text)
                            .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body)
                            .size()
                            .x
                    })
                    .fold(0.0, f32::max);
                out.levels_changed |= level_row(
                    ui,
                    gain_label,
                    Some(tr(
                        "Boost a weak pickup or tame a hot one before the pedals",
                        "Reforce um captador fraco ou segure um forte antes dos pedais",
                    )),
                    &mut prefs.input_gain_db,
                    -24.0..=24.0,
                    label_width,
                    narrow,
                );
                out.levels_changed |= level_row(ui, volume_label, None, &mut prefs.output_volume_db, -60.0..=12.0, label_width, narrow);
                save |= out.levels_changed;
            });

            section(ui, Section::Appearance, &mut |ui| {
                let prefs = &mut settings.ui;
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr("Language:", "Idioma:"));
                    // Each language's name in itself, so it can be found
                    // whichever one is showing.
                    for (language, label) in [
                        (LanguagePref::System, tr("System", "Sistema")),
                        (LanguagePref::English, "English"),
                        (LanguagePref::Portuguese, "Português"),
                    ] {
                        save |= ui.selectable_value(&mut prefs.language, language, label).changed();
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr("Theme:", "Tema:"));
                    for (theme, label) in [
                        (ThemePref::Dark, tr("Dark", "Escuro")),
                        (ThemePref::Light, tr("Light", "Claro")),
                        (ThemePref::System, tr("System", "Sistema")),
                    ] {
                        save |= ui.selectable_value(&mut prefs.theme, theme, label).changed();
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr("UI scale:", "Escala da interface:"));
                    for zoom in [0.8, 1.0, 1.25, 1.5, 2.0] {
                        save |= ui
                            .selectable_value(&mut prefs.zoom, zoom, format!("{:.0}%", zoom * 100.0))
                            .changed();
                    }
                    ui.label(RichText::new(tr("(Ctrl + / Ctrl - also zoom)", "(Ctrl + / Ctrl - também mudam o zoom)")).small().color(palette.text_dim));
                });
            });

            section(ui, Section::Midi, &mut |ui| {
                save |= self.midi.ui(ui, &mut settings.ui.midi, &settings.ui.setlist, chain, midi);
            });

            section(ui, Section::Recordings, &mut |ui| {
                let no_preview = if probe.running() || out.start_latency_probe {
                    Some(tr("Playback is paused during latency measurement.", "A reprodução fica desativada durante a medição de latência."))
                } else if !matches!(devices.status(), AudioStatus::Running | AudioStatus::NoInput) {
                    Some(tr("Playback needs an output device. You can still organize and re-amp takes.", "Para ouvir, é preciso uma saída de áudio. Você ainda pode organizar e reamplificar as gravações."))
                } else {
                    None
                };
                self.recordings.ui(ui, chain, recording, no_preview);
            });

            section(ui, Section::Shortcuts, &mut |ui| shortcuts_grid(ui));

            section(ui, Section::Files, &mut |ui| {
                let rows: Vec<(&str, Option<std::path::PathBuf>)> = vec![
                    ("Presets", crate::shared::preset::user_preset_dir()),
                    (tr("Settings", "Ajustes"), crate::shared::settings::settings_path()),
                    (tr("App data (downloads, models, tabs)", "Dados do app (downloads, modelos, tabs)"), crate::shared::paths::app_data_dir()),
                ];
                // The path and its Open button (the button first on phones,
                // where the path is truncated to what's left of the row).
                let path_cells = |ui: &mut Ui, path: Option<std::path::PathBuf>, button_first: bool| match path {
                    Some(p) => {
                        let text = |ui: &mut Ui| {
                            ui.add(egui::Label::new(RichText::new(p.display().to_string()).monospace().small()).truncate());
                        };
                        if !button_first {
                            text(ui);
                        }
                        #[cfg(not(target_os = "android"))]
                        {
                            let folder = if p.extension().is_some() { p.parent().map(std::path::Path::to_path_buf) } else { Some(p.clone()) };
                            if let Some(folder) = folder
                                && ui.small_button(tr("Open", "Abrir")).clicked()
                            {
                                open_folder(&folder);
                            }
                        }
                        if button_first {
                            text(ui);
                        }
                    }
                    None => {
                        ui.label(RichText::new(tr("not available on this platform", "indisponível nesta plataforma")).color(palette.text_dim));
                    }
                };
                if narrow {
                    for (label, path) in rows {
                        ui.label(label);
                        ui.horizontal(|ui| path_cells(ui, path, true));
                        ui.add_space(style::space::XS);
                    }
                } else {
                    egui::Grid::new("files_grid").num_columns(3).spacing([12.0, 6.0]).show(ui, |ui| {
                        for (label, path) in rows {
                            ui.label(label);
                            path_cells(ui, path, false);
                            ui.end_row();
                        }
                    });
                }
                ui.label(
                    RichText::new(format!("Guitar Virtual Amp {} · GPL-3.0", env!("CARGO_PKG_VERSION")))
                        .small()
                        .color(palette.text_dim),
                );
            });
        });
        out.save |= save;
        out
    }

}

/// Key names are written on the keyboard in English except the space bar.
fn key_label(keys: &str) -> &str {
    if keys == "Space" { tr("Space", "Espaço") } else { keys }
}
pub fn shortcuts_grid(ui: &mut Ui) {
    let palette = Palette::of(ui.ctx());
    // Two columns don't fit on a phone: keys above what they do.
    if ui.available_width() < 480.0 {
        for &(keys, en, pt) in SHORTCUTS {
            ui.label(RichText::new(key_label(keys)).monospace().color(palette.accent));
            ui.label(if crate::shared::i18n::is_portuguese() { pt } else { en });
            ui.add_space(style::space::XS);
        }
        return;
    }
    egui::Grid::new(ui.id().with("shortcuts")).num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
        for &(keys, en, pt) in SHORTCUTS {
            ui.label(RichText::new(key_label(keys)).monospace().color(palette.accent));
            ui.label(if crate::shared::i18n::is_portuguese() { pt } else { en });
            ui.end_row();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_titles_lead_to_the_same_section() {
        for section in Section::ALL {
            let (en, pt, _) = section.entry();
            for title in [en, pt] {
                assert!(Section::matching(title).eq([section]), "{title}");
            }
        }
    }

    #[test]
    fn setting_terms_match_across_languages_and_accents() {
        for (query, expected) in [
            ("tamanho do buffer", Section::Audio), ("ROUND trip", Section::Latency),
            ("ganho de entrada", Section::Levels), ("portugues", Section::Appearance),
            ("learn", Section::Midi), ("gravacao", Section::Recordings),
            ("teclas", Section::Shortcuts), ("downloads", Section::Files),
        ] {
            assert!(Section::matching(query).eq([expected]), "{query}");
        }
    }

    #[test]
    fn jumps_keep_page_order_and_clearing_restores_all() {
        assert!(Section::matching("  ENTR  ").eq([Section::Audio, Section::Levels, Section::Midi]));
        assert!(Section::matching("wav idioma").next().is_none());
        assert!(Section::matching("").eq(Section::ALL));
    }
}
