//! Timing in the practice card and its saved, per-track run review.

use std::path::Path;

use eframe::egui::{self, RichText, Ui};

use crate::shared::i18n::{language, tr, Language};
use crate::shared::practice_timing::{NoteAttempt, PassComparison, TimingFocus, TimingHistory, TimingRun, TimingSummary, TimingTake};
use crate::shared::settings::{save_settings_checked, AppSettings};
use crate::trf;

const MAX_TIMED_TABS: usize = 12;
const ATTEMPTS_PER_PAGE: usize = 6;

/// Keep only the most recent timed tabs, retaining all legacy scores. Run on
/// the first settings-bearing frame as well as on writes: imported settings
/// may exceed our limit. The working set never exceeds limit + 1 records.
pub(super) fn trim_history(settings: &mut AppSettings, just_saved: Option<&str>) -> bool {
    let mut keep = Vec::with_capacity(MAX_TIMED_TABS + 1);
    let mut trimmed = false;
    for (key, record) in &mut settings.practice_log {
        if record.timing.is_empty() {
            continue;
        }
        let rank = (just_saved == Some(key.as_str()), record.last_run_unix);
        let at = keep.partition_point(|(other, _)| *other >= rank);
        keep.insert(at, (rank, record));
        if keep.len() > MAX_TIMED_TABS && let Some((_, oldest)) = keep.pop() {
            oldest.timing = TimingHistory::default();
            trimmed = true;
        }
    }
    let mut remaining = crate::shared::practice_timing::DETAIL_BUDGET;
    for (_, record) in keep {
        trimmed |= record.timing.trim_details(&mut remaining);
    }
    trimmed
}

pub(super) fn store_run(settings: &mut AppSettings, path: &Path, track: usize, name: &str, take: TimingTake) -> std::io::Result<()> {
    let s = &take.summary;
    if s.judged == 0 { return Ok(()); }
    let key = super::tab_key(path);
    let record = settings.practice_log.entry(key.clone()).or_default();
    record.runs = record.runs.saturating_add(1);
    record.last_run_unix = super::unix_now();
    // A brief phrase deserves a timing review, but isn't a new accuracy record.
    if s.judged >= 8 {
        let best = record.best_accuracy.entry(name.to_owned()).or_default();
        *best = best.max(s.matched as f32 / s.judged as f32);
    }
    let focus = TimingFocus::from_attempts(&take.attempts);
    record.timing.push(TimingRun { number: record.runs, track, track_name: name.to_owned(), focus, take });
    trim_history(settings, Some(&key));
    save_settings_checked(settings)
}

fn offset_text(ms: f64, lang: Language) -> String {
    // One decimal for means; an individual attack remains an exact integer.
    let ms = (ms * 10.0).round() / 10.0;
    let (en, pt) = if ms < 0.0 { ("early", "adiantado") } else if ms > 0.0 { ("late", "atrasado") } else { ("on time", "no tempo") };
    let value = if ms == 0.0 { "0".to_owned() } else { format!("{ms:+}") };
    match lang {
        Language::English => format!("{value} ms ({en})"),
        Language::Portuguese => format!("{} ms ({pt})", value.replace('.', ",")),
    }
}

fn summary_row(ui: &mut Ui, title: &str, s: &TimingSummary) {
    // Wrap whole metrics on phones instead of splitting e.g. "Last" from "hit".
    fn metric(ui: &mut Ui, text: String) -> egui::Response {
        super::keep_together(ui, super::text_width(ui, &text));
        ui.label(text)
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(title).strong());
        if let Some((mean, spread)) = s.mean_spread_ms() {
            let mean = offset_text(mean, language());
            metric(ui, trf!("Mean: {mean}", "Média: {mean}"));
            let spread = format!("{spread:.1}");
            let spread = if language() == Language::Portuguese { spread.replace('.', ",") } else { spread };
            metric(ui, trf!("Spread: {spread} ms", "Dispersão: {spread} ms")).on_hover_text(tr(
                "Standard deviation of matched attacks. Smaller means more consistent timing.",
                "Desvio padrão dos ataques detectados. Quanto menor, mais regular foi o tempo.",
            ));
            if let Some(ms) = s.last_hit_ms {
                let last = offset_text(f64::from(ms), language());
                metric(ui, trf!("Last hit: {last}", "Último acerto: {last}"));
            }
            if let Some(ms) = s.last_timing_miss_ms {
                let last = offset_text(f64::from(ms), language());
                metric(ui, trf!("Last timing miss: {last}", "Último erro de tempo: {last}"));
            }
        } else {
            ui.label(tr("No matched attacks", "Nenhum ataque detectado"));
        }
        if s.timing_misses > 0 {
            metric(ui, trf!("Outside tolerance: {}", "Fora da tolerância: {}", s.timing_misses))
                .on_hover_text(tr("A matching attack was heard nearby, but it was too early or late to score. It still contributes to the timing statistics.",
                                  "Um ataque correspondente foi detectado perto do tempo, mas fora da tolerância. Não vale ponto, mas entra nas estatísticas de tempo."));
        }
        if s.rhythm_total > 0 {
            metric(ui, trf!("Rhythm only: {}/{}", "Só ritmo: {}/{}", s.rhythm_hits, s.rhythm_total)).on_hover_text(tr(
                "Muted, dead and ghost strikes are checked for a new attack, not a pitch.",
                "Nas notas abafadas, mortas e fantasmas, vale um novo ataque, sem conferir a altura.",
            ));
        }
    });
}

/// Don't imply improvement below the timing marker's resolution.
fn comparison_text(old: u32, new: u32) -> String {
    let delta = old.abs_diff(new);
    if delta <= u32::from(crate::frontend::ui::tab_view::CENTERED_MS) {
        tr("similar timing", "tempo semelhante").to_owned()
    } else if new < old { trf!("{delta} ms closer", "{delta} ms mais perto") }
    else { trf!("{delta} ms farther", "{delta} ms mais longe") }
}

fn comparison_row(ui: &mut Ui, c: PassComparison) {
    let (old, new, paired) = (c.old_ms, c.new_ms, c.paired);
    let result = comparison_text(c.old_ms, c.new_ms);
    let pass = c.pass;
    ui.label(RichText::new(trf!("Pass {pass} vs previous: {result}", "Passada {pass} x anterior: {result}")).strong());
    ui.label(trf!("Mean distance: {old} to {new} ms on {paired} notes measured in both passes.",
                  "Desvio médio: de {old} para {new} ms em {paired} notas medidas nas duas passadas."));
    if c.old_count != paired || c.new_count != paired {
        ui.weak(trf!("Measured notes: {} before, {} now. Unpaired notes are excluded.",
                     "Notas medidas: {} antes, {} agora. Notas sem par não entram na comparação.", c.old_count, c.new_count));
    }
}

pub(super) fn live(ui: &mut Ui, current: &TimingSummary, last_pass: Option<&TimingSummary>, settling: bool, comparison: Option<PassComparison>) {
    if current.judged > 0 || settling {
        let title = if settling { tr("Finishing pass…", "Concluindo a passada…") } else { tr("Live timing", "Tempo dos ataques") };
        summary_row(ui, title, current);
    } else if last_pass.is_none() {
        ui.label(tr("Play along to measure how early or late each attack is.", "Toque junto para medir quanto cada ataque adianta ou atrasa."));
    }
    if let Some(pass) = last_pass {
        summary_row(ui, tr("Last loop pass", "Última passada do loop"), pass);
        if let Some(c) = comparison { comparison_row(ui, c); }
    }
    let center = crate::frontend::ui::tab_view::CENTERED_MS;
    let inspect = if ui.ctx().screen_rect().width() < crate::frontend::style::NARROW_WIDTH {
        tr("Exact times in run history.", "Desvios exatos no histórico.")
    } else { tr("Hover for the exact time.", "Passe o cursor para ver o desvio.") };
    ui.label(trf!(
        "Fret marks: < early · | within {center} ms · > late. {inspect}",
        "Nas casas: < adiantado · | até {center} ms · > atrasado. {inspect}"
    ));
}

fn attempt_text(a: &NoteAttempt) -> String {
    let bar = a.bar.saturating_add(1);
    let (voice, beat, note) = (u16::from(a.voice) + 1, u32::from(a.beat) + 1, u16::from(a.note) + 1);
    let mode = if a.rhythm_only { tr("rhythm only", "só ritmo") } else { tr("pitch", "altura") };
    let result = match a.offset_ms {
        Some(ms) => {
            let when = offset_text(f64::from(ms), language());
            if let Some(goal) = a.outside_tolerance_ms {
                trf!("{when} · outside ±{goal} ms", "{when} · fora de ±{goal} ms")
            } else { when }
        }
        None => tr("miss", "erro").to_owned(),
    };
    trf!("Bar {bar} · voice {voice} · beat {beat} · note {note} ({mode}): {result}",
         "Compasso {bar} · voz {voice} · tempo {beat} · nota {note} ({mode}): {result}")
}

fn focus_row(ui: &mut Ui, f: TimingFocus, run_number: u32) -> Option<usize> {
    let (bar, ms, n) = (f.bar + 1, f.mean_abs_ms, f.attacks);
    // A vertical grouping keeps the action with its reason even on phones.
    ui.label(RichText::new(trf!("Timing focus · run {run_number}", "Foco no tempo · sessão {run_number}")).strong());
    ui.horizontal_wrapped(|ui| {
        ui.label(trf!("Bar {bar}: {ms} ms off the beat on average ({n} attacks).",
                      "Compasso {bar}: desvio médio de {ms} ms em {n} ataques."))
            .on_hover_text(tr("Mean distance from the beat, regardless of direction. At least three measured attacks; silence is not a timing measurement.",
                              "Distância média ao tempo, tanto adiantado como atrasado. Pelo menos três ataques medidos; silêncio não mede tempo."));
        ui.button(trf!("Loop bar {bar}", "Repetir compasso {bar}")).clicked().then_some(f.bar)
    }).inner
}

pub(super) fn history(ui: &mut Ui, path: &Path, track: usize, name: &str, history: &TimingHistory, bar_count: usize, stopped: bool) -> Option<usize> {
    let mut runs = history.for_track(track, name).peekable();
    let latest = *runs.peek()?;
    let mut retry = None;
    // Only the latest take can prompt a retry without opening history: if
    // it was steady, don't keep nagging about an older, less steady run.
    if stopped && let Some(f) = latest.focus.filter(|f| f.bar < bar_count) {
        retry = focus_row(ui, f, latest.number);
    }
    egui::CollapsingHeader::new(tr("Recent runs for this track", "Sessões recentes desta faixa"))
        .id_salt(("timing_history", path, track))
        .show(ui, |ui| {
            for run in runs {
                let s = &run.take.summary;
                egui::CollapsingHeader::new(trf!("Run {} · {}/{} hits", "Sessão {} · {}/{} acertos", run.number, s.matched, s.judged))
                    .id_salt(run.number)
                    .show(ui, |ui| {
                        summary_row(ui, tr("Run timing", "Tempo da sessão"), s);
                        if let Some(c) = run.take.comparison { comparison_row(ui, c); }
                        if (!stopped || run.number != latest.number) && let Some(f) = run.focus.filter(|f| f.bar < bar_count) {
                            retry = focus_row(ui, f, run.number).or(retry);
                        }
                        attempt_pages(ui, &run.take);
                    });
            }
        });
    retry
}

fn review_rows(take: &TimingTake, timing_misses_only: bool) -> impl Iterator<Item = &NoteAttempt> {
    take.attempts.iter().rev().filter(move |a| !timing_misses_only || a.outside_tolerance_ms.is_some())
}

fn attempt_pages(ui: &mut Ui, take: &TimingTake) {
    let kept = take.attempts.len();
    if kept == 0 {
        ui.weak(tr("Newer takes replaced this run's note details. Its totals are still complete.",
                   "As sessões mais recentes substituíram os detalhes destas notas. O resumo continua completo."));
        return;
    }
    let total = take.summary.judged;
    let filter_id = ui.make_persistent_id("timing_misses_only");
    let id = ui.make_persistent_id("attempt_page");
    let mut only_misses = take.summary.timing_misses > 0 && ui.data(|d| d.get_temp::<bool>(filter_id)).unwrap_or(false);
    let mut page = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(0);
    if take.summary.timing_misses > 0 && ui.checkbox(&mut only_misses, tr("Timing misses only", "Só erros de tempo")).changed() {
        page = 0;
        ui.data_mut(|d| { d.insert_temp(filter_id, only_misses); d.insert_temp(id, page); });
    }
    // Keep the default view allocation-free. Only filter retained rows in
    // an explicitly opened review; a run's all-time count can be larger.
    let rows = || review_rows(take, only_misses);
    let visible = if only_misses {
        let timed = take.summary.timing_misses;
        let count = if kept as u64 == total { timed as usize } else { rows().count() };
        ui.label(trf!("Showing {count} of {timed} timing misses, newest first:", "Mostrando {count} de {timed} erros de tempo, dos mais recentes aos mais antigos:"));
        if count == 0 { ui.weak(tr("Those details have aged out of history.", "Esses detalhes já saíram do histórico.")); }
        count
    } else {
        ui.label(trf!("Last {kept} of {total} attempts, newest first:", "Últimas {kept} de {total} tentativas, da mais recente para a mais antiga:"));
        kept
    };
    let pages = visible.div_ceil(ATTEMPTS_PER_PAGE);
    page = page.min(pages.saturating_sub(1));
    if pages > 1 {
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(page > 0, egui::Button::new(tr("Newer", "Mais recentes"))).clicked() {
                page -= 1;
            }
            ui.label(format!("{} / {pages}", page + 1));
            if ui.add_enabled(page + 1 < pages, egui::Button::new(tr("Older", "Mais antigas"))).clicked() {
                page += 1;
            }
        });
        ui.data_mut(|d| d.insert_temp(id, page));
    }
    for attempt in rows().skip(page * ATTEMPTS_PER_PAGE).take(ATTEMPTS_PER_PAGE) {
        ui.label(attempt_text(attempt));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn practice_timing_pass_comparison_describes_distance_not_signed_bias() {
        assert_eq!(comparison_text(70, 10), "60 ms closer");
        assert_eq!(comparison_text(10, 70), "60 ms farther");
        assert_eq!(comparison_text(19, 9), "similar timing");
        assert_eq!(comparison_text(9, 9), "similar timing");
    }

    #[test]
    fn practice_timing_formats_signed_milliseconds_in_both_languages() {
        assert_eq!(offset_text(-20.0, Language::English), "-20 ms (early)");
        assert_eq!(offset_text(0.0, Language::Portuguese), "0 ms (no tempo)");
        assert_eq!(offset_text(7.25, Language::Portuguese), "+7,3 ms (atrasado)");
        assert_eq!(offset_text(-0.001, Language::English), "0 ms (on time)");
        let mut a = NoteAttempt { bar: 2, voice: 1, beat: 4, note: 2, offset_ms: None, rhythm_only: true, ..Default::default() };
        assert_eq!(attempt_text(&a), "Bar 3 · voice 2 · beat 5 · note 3 (rhythm only): miss");
        a.offset_ms = Some(0);
        assert!(attempt_text(&a).ends_with("0 ms (on time)"));
        a.offset_ms = Some(-75);
        a.outside_tolerance_ms = Some(40);
        assert!(attempt_text(&a).ends_with("-75 ms (early) · outside ±40 ms"));
    }

    #[test]
    fn practice_timing_keeps_full_songs_within_one_shared_detail_budget() {
        use crate::shared::practice_timing::DETAIL_BUDGET;
        let mut settings = AppSettings::default();
        let mut song = TimingTake::default();
        for beat in 0..5000 {
            song.record(NoteAttempt { beat, offset_ms: Some(12), ..Default::default() });
        }
        for tab in ["older", "this", "this"] {
            store_run(&mut settings, Path::new(tab), 0, "Lead", song.clone()).unwrap();
        }
        // Two recent full 5,000-note runs, including their opening bars.
        let newest: Vec<_> = settings.practice_log["this"].timing.for_track(0, "Lead").collect();
        assert_eq!(newest.len(), 2);
        assert!(newest.iter().all(|run| run.take == song));
        let old = &settings.practice_log["older"].timing.for_track(0, "Lead").next().unwrap().take;
        assert_eq!(old.attempts.len(), DETAIL_BUDGET - 10_000);
        assert_eq!(old.attempts.back().unwrap().beat, 4999);
        assert_eq!(old.summary, song.summary);
    }

    #[test]
    fn practice_timing_focus_survives_reload_and_expired_note_details() {
        use crate::shared::practice_timing::{DETAIL_BUDGET, TimingFocus};
        let mut settings = AppSettings::default();
        let mut take = TimingTake::default();
        for (beat, ms) in [(0, -60), (1, 60), (2, -60), (3, 60)] {
            take.record(NoteAttempt { beat, bar: 3, offset_ms: Some(ms), ..Default::default() });
        }
        store_run(&mut settings, Path::new("study"), 0, "DI", take).unwrap();
        let mut other = TimingTake::default();
        for beat in 0..DETAIL_BUDGET {
            other.record(NoteAttempt { beat: beat as u16, offset_ms: Some(0), ..Default::default() });
        }
        store_run(&mut settings, Path::new("new"), 0, "DI", other).unwrap();
        let saved = serde_json::to_string(&settings).unwrap();
        let restored: AppSettings = serde_json::from_str(&saved).unwrap();
        let run = restored.practice_log["study"].timing.for_track(0, "DI").next().unwrap();
        assert!(run.take.attempts.is_empty());
        assert_eq!(run.focus, Some(TimingFocus { bar: 3, attacks: 4, mean_abs_ms: 60 }));
        // Same record as written by the previous version, without the optional summary.
        let mut old: serde_json::Value = serde_json::from_str(&saved).unwrap();
        old["practice_log"]["study"]["timing"][0].as_object_mut().unwrap().remove("focus");
        let old: AppSettings = serde_json::from_value(old).unwrap();
        let old_run = old.practice_log["study"].timing.for_track(0, "DI").next().unwrap();
        assert!(old_run.focus.is_none());
        assert_eq!(old_run.take.summary, run.take.summary);
    }

    #[test]
    fn practice_timing_eviction_preserves_legacy_bests_and_short_runs() {
        let mut settings = AppSettings::default();
        let mut full = TimingTake::default();
        for _ in 0..8 {
            full.record(NoteAttempt { offset_ms: Some(-10), ..Default::default() });
        }
        store_run(&mut settings, Path::new("first"), 0, "Lead", full).unwrap();
        settings.practice_log.get_mut("first").unwrap().last_run_unix = 1;
        let mut short = TimingTake::default();
        short.record(NoteAttempt { rhythm_only: true, ..Default::default() });
        for n in 0..MAX_TIMED_TABS {
            store_run(&mut settings, Path::new(&n.to_string()), 0, "Lead", short.clone()).unwrap();
        }
        let old = &settings.practice_log["first"];
        assert_eq!((old.runs, old.best_accuracy["Lead"], old.timing.is_empty()), (1, 1.0, true));
        let latest = &settings.practice_log[&(MAX_TIMED_TABS - 1).to_string()];
        assert!(latest.best_accuracy.is_empty());
        assert_eq!(latest.timing.for_track(0, "Lead").next().unwrap().take, short);
        assert_eq!(settings.practice_log.values().filter(|r| !r.timing.is_empty()).count(), MAX_TIMED_TABS);
    }
}
