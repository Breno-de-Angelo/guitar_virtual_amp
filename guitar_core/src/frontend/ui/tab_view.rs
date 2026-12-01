//! Tablature renderer: lays bars out in wrapped rows and paints them with
//! `egui::Painter`, with a playback cursor and click-to-seek. Standard
//! notation (`ui::notation`) can be drawn instead of the tab or above it,
//! sharing the same bars and beat positions.

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2,
};

use std::collections::HashMap;

use super::music_glyphs::{self, flag_count};
use super::notation::{self, Notation, TieState, STAFF_HEIGHT};
use crate::frontend::lib::practice::NoteKey;
use crate::shared::settings::StaffView;
use crate::shared::tab::chords;
use crate::shared::tab::edit::Cell;
use crate::shared::tab::model::{
    bend_label, Bend, Harmonic, MasterBar, Score, ScoreTrack, SlideIn, SlideOut, TabBeat, TabNote, TrackBar,
    TICKS_PER_QUARTER,
};

pub(super) const LINE_SPACING: f32 = 13.0;
/// Space above the top string for bar numbers, markers and P.M. labels.
const ROW_TOP: f32 = 38.0;
/// Space below the bottom string for rhythm stems, beams and tuplets.
const ROW_BOTTOM: f32 = 40.0;
const ROW_GAP: f32 = 10.0;
const BAR_PAD_LEFT: f32 = 12.0;
const BAR_PAD_RIGHT: f32 = 8.0;
const EMPTY_BAR_WIDTH: f32 = 70.0;
const MARGIN_X: f32 = 8.0;
/// Between the notation staff's bottom room and the tab (P.M. labels).
const STAFF_GAP: f32 = 14.0;
/// Below the last staff when the tab has no rhythm stems.
const BOTTOM_PAD: f32 = 8.0;
/// Height of the chord-name line, when the track has chords.
const CHORD_ROW: f32 = 20.0;

/// Rhythm under the tab (tab view only), Guitar Pro style: stems point
/// down from below the bottom string, quarters get a full stem, halves a
/// short one, wholes none, and eighths or shorter are beamed per beat.
/// Staff space of the rhythm glyphs (beams are half a space thick with a
/// quarter-space gap, like engraved music).
const RHYTHM_SPACE: f32 = 5.5;
/// Gap between the bottom string and the top of the stems.
const RHYTHM_TOP: f32 = 8.0;
const RHYTHM_STEM: f32 = 19.0;
const RHYTHM_HALF_STEM: f32 = 10.0;

/// Width given to a beat, growing sub-linearly with its duration so short
/// notes stay readable without whole notes taking half a row.
fn beat_width(duration_ticks: i64) -> f32 {
    let quarters = duration_ticks as f32 / TICKS_PER_QUARTER as f32;
    22.0 + 22.0 * quarters.sqrt().min(2.0)
}

#[derive(Clone, Debug, PartialEq)]
pub struct BarLayout {
    pub bar: usize,
    pub row: usize,
    /// Left edge, relative to the row's left edge.
    pub x: f32,
    pub width: f32,
    /// `(tick, x relative to bar start)` for each main-voice beat.
    pub beats: Vec<(i64, f32)>,
    pub length_ticks: i64,
    /// Right padding scales with the notes when a dense bar is squeezed to fit.
    right_pad: f32,
    /// Room at the start for the clef, key and time signature (notation).
    pub lead: f32,
}

impl BarLayout {
    /// Horizontal position of `tick` inside the bar, interpolating between
    /// main-voice beats (relative to the bar start).
    pub fn tick_x(&self, tick: f64) -> f32 {
        let end_x = self.width - self.right_pad;
        if self.beats.is_empty() {
            let t = (tick / self.length_ticks.max(1) as f64).clamp(0.0, 1.0) as f32;
            let start = self.lead + BAR_PAD_LEFT;
            return start + (end_x - start) * t;
        }
        let idx = self.beats.partition_point(|(t, _)| (*t as f64) <= tick);
        if idx == 0 {
            return self.beats[0].1;
        }
        let (t0, x0) = self.beats[idx - 1];
        let (t1, x1) = self.beats.get(idx).copied().unwrap_or((self.length_ticks, end_x));
        let span = (t1 - t0).max(1) as f64;
        let frac = ((tick - t0 as f64) / span).clamp(0.0, 1.0) as f32;
        x0 + (x1 - x0) * frac
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabLayout {
    pub bars: Vec<BarLayout>,
    /// Index range into `bars` for each row.
    pub rows: Vec<std::ops::Range<usize>>,
    pub row_height: f32,
    pub width: f32,
    pub view: StaffView,
    /// Standard notation, when `view` shows it.
    pub notation: Option<Notation>,
    /// Top line of the notation staff, from the row's top.
    notation_top: f32,
    /// First string of the tab, from the row's top.
    tab_top: f32,
    /// Chord names per bar: `(main-voice beat, symbol)`, written where the
    /// chord changes and at the start of each row.
    chords: Vec<Vec<(usize, String)>>,
    /// Height of the chord-name line (0 when the track has no chords).
    chord_room: f32,
}

impl TabLayout {
    pub fn build(score: &Score, track: &ScoreTrack, width: f32, view: StaffView) -> Self {
        let strings = track.string_count();
        let strings_height = (strings.saturating_sub(1)) as f32 * LINE_SPACING;
        let usable = (width - 2.0 * MARGIN_X).max(200.0);
        let notation = view.notation().then(|| notation::prepare(score, track));
        let beat_chords = track_chords(score, track);
        let chord_room = if beat_chords.iter().flatten().any(Option::is_some) { CHORD_ROW } else { 0.0 };
        // Labels and bend arrows over the tab beyond the one line that
        // always fits.
        let label_room = if view.tab() || notation.is_none() {
            let tallest = track
                .bars
                .iter()
                .filter_map(|b| b.voices.first())
                .flatten()
                .map(beat_label_room)
                .fold(0.0, f32::max);
            (tallest - LABEL_LINE).max(0.0)
        } else {
            0.0
        };
        let top = ROW_TOP + chord_room;
        let (notation_top, tab_top, row_height) = match &notation {
            None => (0.0, top + label_room, top + label_room + strings_height + ROW_BOTTOM),
            Some(n) => {
                // Chord names go above the reach of up stems, not just the notes.
                let above = if chord_room > 0.0 { n.room_above().max(n.stem_room_above()) } else { n.room_above() };
                let notation_top = top + above;
                let notation_bottom = notation_top + STAFF_HEIGHT + n.room_below();
                if view.tab() {
                    let tab_top = notation_bottom + STAFF_GAP + label_room;
                    (notation_top, tab_top, tab_top + strings_height + BOTTOM_PAD)
                } else {
                    (notation_top, 0.0, notation_bottom + BOTTOM_PAD)
                }
            }
        };

        // Natural (unstretched) layout of each bar.
        let mut bars: Vec<BarLayout> = score
            .bars
            .iter()
            .enumerate()
            .map(|(i, master)| {
                let main_voice = track.bars.get(i).and_then(|b| b.voices.first());
                let mut x = BAR_PAD_LEFT;
                let mut beats = Vec::new();
                for (b, beat) in main_voice.into_iter().flatten().enumerate() {
                    if let Some(n) = &notation {
                        x += n.beat_left_room(i, b);
                    }
                    beats.push((beat.start, x + 6.0));
                    x += beat_width(beat.duration);
                }
                let width = if beats.is_empty() { EMPTY_BAR_WIDTH } else { x + BAR_PAD_RIGHT };
                BarLayout {
                    bar: i,
                    row: 0,
                    x: 0.0,
                    // Keep the natural width until beat positions and bar edges are scaled together.
                    width,
                    beats,
                    right_pad: BAR_PAD_RIGHT,
                    length_ticks: master.length_ticks(),
                    lead: 0.0,
                }
            })
            .collect();
        // Clef, key and time signature room; a bar starting a row repeats
        // the clef and key.
        let lead = |bar: usize, row_start: bool| notation.as_ref().map_or(0.0, |n| n.lead(bar, row_start));

        // Greedy line breaking, then stretch every full row to the width.
        let mut rows = Vec::new();
        let mut start = 0;
        let mut row_width = 0.0;
        for (i, bar) in bars.iter().enumerate() {
            if i > start && row_width + bar.width + lead(i, false) > usable {
                rows.push(start..i);
                start = i;
                row_width = 0.0;
            }
            row_width += bar.width + lead(i, i == start);
        }
        if start < bars.len() {
            rows.push(start..bars.len());
        }
        let row_count = rows.len();
        for (row_index, range) in rows.iter().enumerate() {
            let leads: Vec<f32> = range.clone().map(|i| lead(i, i == range.start)).collect();
            let lead_total: f32 = leads.iter().sum();
            let natural: f32 = bars[range.clone()].iter().map(|b| b.width).sum();
            let is_last = row_index + 1 == row_count;
            // Only the notes stretch; leads keep their width.
            let stretch = if is_last && natural + lead_total < usable * 0.75 {
                1.0
            } else {
                ((usable - lead_total) / natural).max(0.0)
            };
            let mut x = 0.0;
            for (bar, lead) in bars[range.clone()].iter_mut().zip(leads) {
                bar.row = row_index;
                bar.x = x;
                bar.lead = lead;
                bar.width = bar.width * stretch + lead;
                bar.right_pad = BAR_PAD_RIGHT * stretch;
                for beat in &mut bar.beats {
                    beat.1 = beat.1 * stretch + lead;
                }
                x += bar.width;
            }
        }
        // Chord names where the chord changes, and again at each row start.
        let mut chords = vec![Vec::new(); bars.len()];
        for range in &rows {
            let mut last: Option<&String> = None;
            for bar in range.clone() {
                for (beat, symbol) in beat_chords.get(bar).into_iter().flatten().enumerate() {
                    if let Some(symbol) = symbol
                        && last != Some(symbol)
                    {
                        chords[bar].push((beat, symbol.clone()));
                        last = Some(symbol);
                    }
                }
            }
        }
        TabLayout { bars, rows, row_height, width, view, notation, notation_top, tab_top, chords, chord_room }
    }

    fn row_top(&self, row: usize) -> f32 {
        row as f32 * (self.row_height + ROW_GAP)
    }

    pub(super) fn string_y(&self, bar: &BarLayout, string: u8) -> f32 {
        self.row_top(bar.row) + self.tab_top + f32::from(string.saturating_sub(1)) * LINE_SPACING
    }

    /// Center of a main-voice tab cell relative to the scroll content rect.
    pub(super) fn cell_center(&self, bar: usize, beat: usize, string: u8) -> Option<Pos2> {
        if string == 0 || !self.view.tab() { return None; }
        let b = self.bars.get(bar)?;
        Some(pos2(MARGIN_X + b.x + b.beats.get(beat)?.1, ROW_GAP + self.string_y(b, string)))
    }

    pub fn total_height(&self) -> f32 {
        self.row_top(self.rows.len()) + ROW_GAP
    }

    /// Top and bottom of the row's staves, from the row's top.
    fn staves_span(&self, strings_height: f32) -> (f32, f32) {
        let top = if self.notation.is_some() { self.notation_top } else { self.tab_top };
        let bottom = if self.view.tab() || self.notation.is_none() {
            self.tab_top + strings_height
        } else {
            self.notation_top + STAFF_HEIGHT
        };
        (top, bottom)
    }
}

/// The chord symbol of every main-voice beat, per bar (`None` for single
/// notes, rests and note sets with no chord name).
fn track_chords(score: &Score, track: &ScoreTrack) -> Vec<Vec<Option<String>>> {
    score
        .bars
        .iter()
        .enumerate()
        .map(|(i, master)| {
            let main = track.bars.get(i).and_then(|b| b.voices.first());
            main.into_iter()
                .flatten()
                .map(|beat| chords::beat_chord(track, beat).map(|c| c.symbol(master.key_fifths)))
                .collect()
        })
        .collect()
}

/// Where the playback cursor is: a bar and a (fractional) tick inside it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CursorPos {
    pub bar: usize,
    pub tick: f64,
}

pub struct TabViewResponse {
    /// Bar the user clicked, if any.
    pub clicked_bar: Option<usize>,
    /// Main-voice beat/string, only when the editor requested hit testing.
    pub clicked_cell: Option<Cell>,
}

pub(super) struct Palette {
    pub(super) line: Color32,
    pub(super) text: Color32,
    pub(super) dim: Color32,
    accent: Color32,
    cursor: Color32,
    bar_highlight: Color32,
    note_bg: Color32,
    pub(super) hit: Color32,
    pub(super) miss: Color32,
}

impl Palette {
    fn from_ui(ui: &Ui) -> Self {
        let v = ui.visuals();
        let dark = v.dark_mode;
        Palette {
            line: if dark { Color32::from_gray(110) } else { Color32::from_gray(150) },
            text: v.strong_text_color(),
            dim: v.weak_text_color(),
            accent: if dark { Color32::from_rgb(255, 170, 60) } else { Color32::from_rgb(200, 100, 0) },
            cursor: Color32::from_rgb(230, 60, 60),
            bar_highlight: if dark {
                Color32::from_rgba_unmultiplied(255, 200, 80, 22)
            } else {
                Color32::from_rgba_unmultiplied(255, 170, 0, 40)
            },
            note_bg: v.extreme_bg_color,
            hit: if dark { Color32::from_rgb(90, 210, 110) } else { Color32::from_rgb(20, 140, 50) },
            miss: if dark { Color32::from_rgb(255, 95, 95) } else { Color32::from_rgb(200, 30, 30) },
        }
    }
}

fn note_label(note: &TabNote, percussion: bool) -> String {
    if note.dead {
        return "x".to_string();
    }
    let fret = note.fret.to_string();
    if percussion {
        fret
    } else if note.harmonic == Some(Harmonic::Natural) {
        format!("<{fret}>")
    } else if note.ghost || note.tie {
        format!("({fret})")
    } else {
        fret
    }
}

/// Letter after the fret: "h" for a hammer-on, "p" for a pull-off (to a
/// lower `next_fret`), "~" for vibrato. Bends and slides are drawn.
fn note_suffix(note: &TabNote, next_fret: Option<i16>) -> &'static str {
    if note.hammer {
        if next_fret.is_some_and(|f| f < note.fret) { "p" } else { "h" }
    } else if note.vibrato {
        "~"
    } else {
        ""
    }
}

/// The next note on `string` after beat `beat` of `voice`, looking into
/// the same voice of the next bar too: `(fret, x)` with `x` only when it
/// is in this bar (its beat's position relative to the bar).
fn next_on_string(
    voice: &[TabBeat],
    beat: usize,
    string: u8,
    next_bar: Option<&[TabBeat]>,
    layout: &BarLayout,
) -> Option<(i16, Option<f32>)> {
    let find = |beats: &[TabBeat]| -> Option<(i64, i16)> {
        beats.iter().find_map(|b| b.notes.iter().find(|n| n.string == string).map(|n| (b.start, n.fret)))
    };
    if let Some((start, fret)) = find(&voice[(beat + 1).min(voice.len())..]) {
        return Some((fret, Some(layout.tick_x(start as f64))));
    }
    next_bar.and_then(find).map(|(_, fret)| (fret, None))
}

/// A small filled arrowhead with its tip at `tip`, pointing up or down.
fn arrowhead(painter: &egui::Painter, tip: Pos2, up: bool, color: Color32) {
    let back = if up { 5.0 } else { -5.0 };
    painter.add(egui::Shape::convex_polygon(
        vec![tip, pos2(tip.x + 2.8, tip.y + back), pos2(tip.x - 2.8, tip.y + back)],
        color,
        Stroke::NONE,
    ));
}

/// A bend's arrows, Guitar Pro style: from the right of the fret number
/// `note`, curving up to `tip_y` with the height written over it, and back
/// down for a release; a pre-bend goes straight up first. The moves spread
/// over `width` (to the next beat).
fn paint_bend(painter: &egui::Painter, bend: &Bend, note: Rect, tip_y: f32, width: f32, color: Color32) {
    let stroke = Stroke::new(1.0_f32, color);
    let font = FontId::proportional(9.0);
    let peak = bend.peak().max(1) as f32;
    let base_y = note.top() - 1.0;
    // A held height between 0 and the peak sits in proportion.
    let level = |q: u8| base_y + (tip_y - base_y) * (q as f32 / peak);
    let x0 = note.right() + 1.0;
    let span = (width - note.width() / 2.0 - 4.0).max(12.0);
    let x_at = |pos: u8| x0 + span * (pos.min(Bend::END) as f32 / Bend::END as f32).max(0.25);
    let label = |q: u8, at: Pos2| {
        painter.text(pos2(at.x, at.y - 1.0), Align2::CENTER_BOTTOM, bend_label(q), font.clone(), color);
    };
    let pre = bend.prebend();
    if pre > 0 {
        let x = note.center().x;
        let tip = pos2(x, level(pre));
        painter.line_segment([pos2(x, base_y), tip], stroke);
        arrowhead(painter, tip, true, color);
        label(pre, tip);
    }
    let mut from = pos2(if pre > 0 { note.center().x } else { x0 }, level(pre));
    for m in bend.moves() {
        let up = m.to > m.from;
        let to = pos2(x_at(m.end).max(from.x + 6.0), level(m.to));
        // Leaves level, arrives vertical.
        let curve = egui::epaint::QuadraticBezierShape::from_points_stroke(
            [from, pos2(to.x, from.y), to],
            false,
            Color32::TRANSPARENT,
            stroke,
        );
        painter.add(curve);
        arrowhead(painter, to, up, color);
        if up || m.to > 0 {
            label(m.to, if up { to } else { pos2(to.x, to.y - 6.0) });
        }
        from = to;
    }
}

/// Slide lines: out of the note towards the next one (rising when the next
/// fret is higher) or off into nothing, and into it from below or above.
/// A legato slide also gets a slur over both notes.
fn paint_slides(painter: &egui::Painter, note: &TabNote, rect: Rect, next: Option<(i16, Option<f32>)>, bar_end: f32, color: Color32) {
    let stroke = Stroke::new(1.2_f32, color);
    let y = rect.center().y;
    if let Some(slide) = note.slide {
        let (x0, rises, x1) = match slide {
            SlideOut::Shift | SlideOut::Legato => {
                let rises = next.is_none_or(|(fret, _)| fret >= note.fret);
                // Up to the next note's number, or out to the bar's end.
                let x1 = match next {
                    Some((_, Some(x))) => x - 6.0,
                    Some((_, None)) => bar_end - 2.0,
                    None => rect.right() + 12.0,
                };
                (rect.right() + 1.0, rises, x1.max(rect.right() + 6.0))
            }
            SlideOut::Down => (rect.right() + 1.0, false, rect.right() + 11.0),
            SlideOut::Up => (rect.right() + 1.0, true, rect.right() + 11.0),
        };
        let (ya, yb) = if rises { (y + 3.0, y - 3.0) } else { (y - 3.0, y + 3.0) };
        painter.line_segment([pos2(x0, ya), pos2(x1, yb)], stroke);
        if slide == SlideOut::Legato {
            let a = pos2(rect.center().x, rect.top() - 1.0);
            let b = pos2(x1 + 6.0, rect.top() - 1.0);
            let curve = egui::epaint::QuadraticBezierShape::from_points_stroke(
                [a, pos2((a.x + b.x) / 2.0, a.y - 7.0), b],
                false,
                Color32::TRANSPARENT,
                Stroke::new(1.0_f32, color),
            );
            painter.add(curve);
        }
    }
    if let Some(into) = note.slide_in {
        let (x0, x1) = (rect.left() - 11.0, rect.left() - 1.0);
        let (ya, yb) = match into {
            SlideIn::FromBelow => (y + 4.0, y - 3.0),
            SlideIn::FromAbove => (y - 4.0, y + 3.0),
        };
        painter.line_segment([pos2(x0, ya), pos2(x1, yb)], stroke);
    }
}

/// A pick within two flux hops (at 48 kHz) is visually centered: don't
/// ask players to correct a couple of milliseconds of measurement jitter.
pub(super) const CENTERED_MS: u16 = 10;

/// A small chevron beside the fret, or a tick near the beat. The fret and
/// its outline still show the earned hit; timing doesn't change pitch credit.
fn timing_marker(painter: &egui::Painter, rect: Rect, ms: i16, color: Color32) {
    let center = pos2(rect.left() - 5.5, rect.center().y - 2.0);
    let stroke = Stroke::new(1.5_f32, color);
    if ms.unsigned_abs() <= CENTERED_MS {
        painter.line_segment([center - vec2(0.0, 3.0), center + vec2(0.0, 3.0)], stroke);
    } else {
        let dx = 2.3 * f32::from(ms.signum());
        let tip = center + vec2(dx, 0.0);
        painter.line_segment([center + vec2(-dx, -3.0), tip], stroke);
        painter.line_segment([tip, center + vec2(-dx, 3.0)], stroke);
    }
}

/// Practice-mode results: `true` = played correctly. Notes without an entry
/// haven't been judged and keep their normal color.
pub type NoteMarks = HashMap<NoteKey, bool>;

/// Extra layers drawn over the tab.
#[derive(Clone, Copy, Default)]
pub struct TabOverlay<'a> {
    /// Practice results per note.
    pub marks: Option<&'a NoteMarks>,
    /// Latest signed attack offsets for the same track/pass as `marks`.
    pub timing_marks: Option<&'a HashMap<NoteKey, i16>>,
    /// Frets whose mark represents the articulation rather than pitch alone.
    pub techniques: Option<&'a std::collections::HashSet<NoteKey>>,
    /// Practice accuracy per bar (0..1), drawn as a red-to-green tint.
    pub bar_heat: Option<&'a HashMap<usize, f32>>,
    /// First and last bar (0-based, inclusive) of the practice loop.
    pub loop_bars: Option<(usize, usize)>,
    /// The editor's selected beat/string (including an empty string).
    pub edit_cell: Option<Cell>,
}

/// Red (0) to green (1) tint for a bar's accuracy.
fn heat_color(accuracy: f32, dark: bool) -> Color32 {
    let a = accuracy.clamp(0.0, 1.0);
    let (r, g) = ((230.0 * (1.0 - a) + 40.0 * a) as u8, (60.0 * (1.0 - a) + 190.0 * a) as u8);
    Color32::from_rgba_unmultiplied(r, g, 60, if dark { 34 } else { 46 })
}

/// Draws the whole tab for `track` inside a vertical scroll area.
/// `follow_row` scrolls the row containing the cursor into view.
/// `scroll_id` keeps each tab's scroll position apart.
#[allow(clippy::too_many_arguments)]
pub fn tab_view(
    ui: &mut Ui,
    scroll_id: &str,
    score: &Score,
    track: &ScoreTrack,
    layout: &TabLayout,
    cursor: Option<CursorPos>,
    follow_row: bool,
    overlay: TabOverlay,
) -> TabViewResponse {
    let marks = overlay.marks;
    let palette = Palette::from_ui(ui);
    let mut clicked_bar = None;
    let mut clicked_cell = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .id_salt(("tab_scroll", scroll_id))
        .show_viewport(ui, |ui, viewport| {
            let (rect, response) = ui.allocate_exact_size(
                vec2(layout.width.max(ui.available_width()), layout.total_height()),
                Sense::click(),
            );
            let origin = rect.min + vec2(MARGIN_X, ROW_GAP);
            let painter = ui.painter_at(rect);
            let mut hovered_mark = None;
            let hover = response.hover_pos();
            let strings = track.string_count();
            let staff_height = (strings.saturating_sub(1)) as f32 * LINE_SPACING;
            let (span_top, span_bottom) = layout.staves_span(staff_height);
            let show_tab = layout.view.tab() || layout.notation.is_none();

            let cursor_bar = cursor.and_then(|c| layout.bars.get(c.bar).map(|b| (c, b)));
            if follow_row && let Some((_, bar)) = cursor_bar {
                let top = origin.y + layout.row_top(bar.row);
                let row_rect = Rect::from_min_size(
                    pos2(rect.min.x, top),
                    vec2(rect.width(), layout.row_height),
                );
                ui.scroll_to_rect(row_rect, Some(Align::Center));
            }

            for (row_index, range) in layout.rows.iter().enumerate() {
                let row_top = layout.row_top(row_index);
                // `viewport` is in content coordinates (relative to `rect`).
                let visible_top = viewport.min.y - layout.row_height;
                if row_top + ROW_GAP < visible_top || row_top > viewport.max.y {
                    continue;
                }
                let row_y = origin.y + row_top;
                // Bar numbers, markers and endings sit above this line.
                let header_y = row_y + ROW_TOP;
                let (system_top, system_bottom) = (row_y + span_top, row_y + span_bottom);
                let row_bars = &layout.bars[range.clone()];
                let x_start = origin.x + row_bars.first().map(|b| b.x).unwrap_or(0.0);
                let x_end = origin.x + row_bars.last().map(|b| b.x + b.width).unwrap_or(0.0);

                for bar_layout in row_bars {
                    let bar_x = origin.x + bar_layout.x;
                    let bar_rect = Rect::from_min_max(
                        pos2(bar_x, system_top - 8.0),
                        pos2(bar_x + bar_layout.width, system_bottom + 8.0),
                    );
                    if let Some(accuracy) = overlay.bar_heat.and_then(|h| h.get(&bar_layout.bar)) {
                        painter.rect_filled(bar_rect, 2.0, heat_color(*accuracy, ui.visuals().dark_mode));
                    }
                    if let Some((first, last)) = overlay.loop_bars
                        && (first..=last).contains(&bar_layout.bar)
                    {
                        let band = Rect::from_min_max(
                            pos2(bar_x, header_y - 34.0),
                            pos2(bar_x + bar_layout.width, header_y - 30.0),
                        );
                        painter.rect_filled(band, 1.0, palette.accent);
                        if bar_layout.bar == first {
                            painter.text(
                                pos2(bar_x + 2.0, header_y - 36.0),
                                Align2::LEFT_BOTTOM,
                                "loop",
                                FontId::proportional(9.0),
                                palette.accent,
                            );
                        }
                    }
                    if let Some((_, cb)) = cursor_bar
                        && cb.bar == bar_layout.bar
                    {
                        painter.rect_filled(bar_rect, 2.0, palette.bar_highlight);
                    }
                }

                if let Some(notation) = &layout.notation {
                    let top = row_y + layout.notation_top;
                    for line in 0..5 {
                        let y = top + line as f32 * notation::SPACE;
                        painter.line_segment([pos2(x_start, y), pos2(x_end, y)], Stroke::new(1.0_f32, palette.line));
                    }
                    let mut ties = TieState::new();
                    for bar_layout in row_bars {
                        let paint = notation::BarPaint {
                            painter: &painter,
                            palette: &palette,
                            notation,
                            layout: bar_layout,
                            master: &score.bars[bar_layout.bar],
                            track_bar: track.bars.get(bar_layout.bar),
                            x: origin.x + bar_layout.x,
                            top,
                            row_start: bar_layout.bar == range.start,
                            marks,
                        };
                        notation::paint_bar(&paint, &mut ties);
                    }
                    painter.line_segment(
                        [pos2(x_end, top), pos2(x_end, top + STAFF_HEIGHT)],
                        Stroke::new(1.0_f32, palette.line),
                    );
                }

                let tab_top = row_y + layout.tab_top;
                if show_tab {
                    for s in 0..strings {
                        let y = tab_top + s as f32 * LINE_SPACING;
                        painter.line_segment([pos2(x_start, y), pos2(x_end, y)], Stroke::new(1.0_f32, palette.line));
                    }
                    for bar_layout in row_bars {
                        let staff = TabStaff {
                            painter: &painter,
                            palette: &palette,
                            master: &score.bars[bar_layout.bar],
                            track,
                            layout: bar_layout,
                            origin: pos2(origin.x + bar_layout.x, tab_top),
                            staff_height,
                            marks,
                            timing_marks: overlay.timing_marks,
                            techniques: overlay.techniques,
                            // The notation shows the rhythm when both are on.
                            rhythm: layout.notation.is_none(),
                            tab_clef: layout.notation.is_some() && bar_layout.bar == range.start,
                        };
                        hovered_mark = paint_tab_bar(&staff, hover).or(hovered_mark);
                    }
                    // Closing line of the row.
                    painter.line_segment(
                        [pos2(x_end, tab_top), pos2(x_end, tab_top + staff_height)],
                        Stroke::new(1.0_f32, palette.line),
                    );
                }

                // P.M. / L.R. go just above the tab, or above the notation.
                let labels_y = if show_tab { tab_top - 3.0 } else { header_y - 3.0 };
                // Chord names sit on their own line under the bar numbers;
                // in the tab view that line is also where P.M. labels go,
                // so the names move up above the row's tallest label stack.
                let mut chord_y = header_y + layout.chord_room - 2.0;
                let mut row_beats = Vec::new();
                for bar_layout in row_bars {
                    let bar_x = origin.x + bar_layout.x;
                    let main = track.bars.get(bar_layout.bar).and_then(|b| b.voices.first());
                    let beats = main.map(Vec::as_slice).unwrap_or(&[]);
                    for (i, beat) in beats.iter().enumerate() {
                        let end_x = beats
                            .get(i + 1)
                            .map_or(bar_layout.width, |next| bar_layout.tick_x(next.start as f64));
                        row_beats.push(RowBeat {
                            beat,
                            x: bar_x + bar_layout.tick_x(beat.start as f64),
                            end_x: bar_x + end_x,
                        });
                    }
                }
                if labels_y > header_y && layout.notation.is_none() {
                    let stack = row_beats.iter().map(|b| beat_label_room(b.beat)).fold(0.0, f32::max);
                    // Clear of the top fret numbers too.
                    chord_y = chord_y.min(labels_y - stack - 6.0);
                }
                // A name that would run into the one before moves right.
                let mut chord_end = f32::MIN;
                for bar_layout in row_bars {
                    let bar_x = origin.x + bar_layout.x;
                    let main = track.bars.get(bar_layout.bar).and_then(|b| b.voices.first());
                    for (beat, symbol) in &layout.chords[bar_layout.bar] {
                        let Some(beat) = main.and_then(|m| m.get(*beat)) else { continue };
                        let galley = painter.layout_no_wrap(symbol.clone(), FontId::proportional(12.5), palette.text);
                        let bx = bar_x + bar_layout.tick_x(beat.start as f64);
                        let left = (bx - galley.size().x / 2.0).max(chord_end + 6.0);
                        chord_end = left + galley.size().x;
                        painter.galley(pos2(left, chord_y - galley.size().y), galley, palette.text);
                    }
                }
                for bar_layout in row_bars {
                    let bar_x = origin.x + bar_layout.x;
                    paint_bar_header(&painter, &palette, &score.bars[bar_layout.bar], bar_layout, bar_x, header_y);
                }
                paint_row_labels(&painter, &palette, &row_beats, labels_y, header_y - 26.0);
            }

            if let Some((c, bar)) = cursor_bar {
                let x = origin.x + bar.x + bar.tick_x(c.tick);
                let row_y = origin.y + layout.row_top(bar.row);
                painter.line_segment(
                    [pos2(x, row_y + span_top - 10.0), pos2(x, row_y + span_bottom + 10.0)],
                    Stroke::new(2.0_f32, palette.cursor),
                );
            }

            if response.clicked()
                && let Some(pos) = response.interact_pointer_pos()
            {
                let local = pos - origin.to_vec2();
                clicked_bar = hit_test(layout, local);
                if let (Some(cell), Some(bar)) = (overlay.edit_cell, clicked_bar) {
                    clicked_cell = super::tab_edit::hit_cell(layout, bar, local, cell.track, strings);
                }
            }
            if let Some(cell) = overlay.edit_cell {
                response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true,
                    crate::shared::i18n::tr("Editable tablature", "Tablatura editável")));
                super::tab_edit::paint_selection(ui, &painter, layout, rect.min, cell, follow_row);
            }
            if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if let Some(key) = hovered_mark {
                use crate::shared::i18n::tr;
                let hint = match overlay.timing_marks.and_then(|m| m.get(&key)).copied() {
                    Some(ms) if ms < 0 => crate::trf!("Picked {} ms early", "Ataque {} ms adiantado", ms.unsigned_abs()),
                    Some(0) => tr("Picked on the beat", "Ataque no tempo").to_owned(),
                    Some(ms) => crate::trf!("Picked {ms} ms late", "Ataque {ms} ms atrasado"),
                    None => tr("No matching attack", "Nenhum ataque correspondente").to_owned(),
                };
                let hint = if marks.and_then(|m| m.get(&key)) == Some(&false)
                    && overlay.timing_marks.is_some_and(|m| m.contains_key(&key)) {
                    crate::trf!("{hint} · outside tolerance, no point", "{hint} · fora da tolerância, sem ponto")
                } else { hint };
                response.on_hover_text_at_pointer(hint);
            }
        });
    TabViewResponse { clicked_bar, clicked_cell }
}

fn hit_test(layout: &TabLayout, local: Pos2) -> Option<usize> {
    let row_stride = layout.row_height + ROW_GAP;
    if local.y < 0.0 {
        return None;
    }
    let row = (local.y / row_stride) as usize;
    let range = layout.rows.get(row)?;
    layout.bars[range.clone()]
        .iter()
        .find(|b| local.x >= b.x && local.x < b.x + b.width)
        .map(|b| b.bar)
}

/// Bar number, marker, alternate endings and repeat count, above `header_y`.
fn paint_bar_header(
    painter: &egui::Painter,
    palette: &Palette,
    master: &MasterBar,
    layout: &BarLayout,
    x: f32,
    header_y: f32,
) {
    let small = FontId::proportional(10.0);
    let line = Stroke::new(1.0_f32, palette.line);
    painter.text(pos2(x + 2.0, header_y - 14.0), Align2::LEFT_BOTTOM, (layout.bar + 1).to_string(), small.clone(), palette.dim);
    let mut header_x = x + 18.0;
    if let Some(marker) = &master.marker {
        let r = painter.text(pos2(header_x, header_y - 14.0), Align2::LEFT_BOTTOM, marker, FontId::proportional(12.0), palette.accent);
        header_x = r.right() + 8.0;
    }
    if master.alternatives != 0 {
        let endings: Vec<String> = (0..8)
            .filter(|i| master.alternatives & (1 << i) != 0)
            .map(|i| format!("{}.", i + 1))
            .collect();
        painter.text(pos2(header_x, header_y - 14.0), Align2::LEFT_BOTTOM, endings.join(" "), small.clone(), palette.text);
        painter.line_segment([pos2(x + 2.0, header_y - 26.0), pos2(x + layout.width - 4.0, header_y - 26.0)], line);
    }
    if master.repeat_jumps > 0 {
        let rx = x + layout.width - 3.0;
        painter.text(pos2(rx, header_y - 14.0), Align2::RIGHT_BOTTOM, format!("x{}", master.repeat_jumps + 1), small, palette.text);
    }
}

/// One bar of the tab staff, ready to paint.
struct TabStaff<'a> {
    painter: &'a egui::Painter,
    palette: &'a Palette,
    master: &'a MasterBar,
    track: &'a ScoreTrack,
    layout: &'a BarLayout,
    /// Bar start, first string.
    origin: Pos2,
    staff_height: f32,
    marks: Option<&'a NoteMarks>,
    timing_marks: Option<&'a HashMap<NoteKey, i16>>,
    techniques: Option<&'a std::collections::HashSet<NoteKey>>,
    /// Rhythm stems under the staff.
    rhythm: bool,
    /// "TAB" in the lead room (at a row start under notation).
    tab_clef: bool,
}

fn paint_tab_bar(staff: &TabStaff, hover: Option<Pos2>) -> Option<NoteKey> {
    let TabStaff { painter, palette, master, track, layout, .. } = *staff;
    let x = staff.origin.x;
    let top = staff.origin.y;
    let bottom = top + staff.staff_height;
    let small = FontId::proportional(10.0);
    let fret_font = FontId::monospace(11.0);
    let line = Stroke::new(1.0_f32, palette.line);

    painter.line_segment([pos2(x, top), pos2(x, bottom)], line);
    if staff.tab_clef && layout.lead > 0.0 {
        let font = FontId::proportional((staff.staff_height / 3.6).clamp(9.0, 15.0));
        let cx = x + 1.8 * notation::SPACE;
        let mid = (top + bottom) / 2.0;
        let step = staff.staff_height / 3.4;
        for (i, letter) in ["T", "A", "B"].into_iter().enumerate() {
            let y = mid + (i as f32 - 1.0) * step;
            painter.text(pos2(cx, y), Align2::CENTER_CENTER, letter, font.clone(), palette.text);
        }
    }
    if master.repeat_open {
        painter.line_segment([pos2(x + 3.0, top), pos2(x + 3.0, bottom)], Stroke::new(3.0_f32, palette.text));
        let mid = (top + bottom) / 2.0;
        painter.circle_filled(pos2(x + 8.0, mid - 6.0), 1.8, palette.text);
        painter.circle_filled(pos2(x + 8.0, mid + 6.0), 1.8, palette.text);
    }
    if master.repeat_jumps > 0 {
        let rx = x + layout.width - 3.0;
        painter.line_segment([pos2(rx, top), pos2(rx, bottom)], Stroke::new(3.0_f32, palette.text));
        let mid = (top + bottom) / 2.0;
        painter.circle_filled(pos2(rx - 5.0, mid - 6.0), 1.8, palette.text);
        painter.circle_filled(pos2(rx - 5.0, mid + 6.0), 1.8, palette.text);
    }

    let track_bar: &TrackBar = track.bars.get(layout.bar)?;
    let mut hovered_mark = None;
    let bar_end = x + layout.width - BAR_PAD_RIGHT;
    for (voice_index, voice) in track_bar.voices.iter().enumerate() {
        let voice_color = if voice_index == 0 { palette.text } else { palette.dim };
        let next_bar = track
            .bars
            .get(layout.bar + 1)
            .and_then(|b| b.voices.get(voice_index))
            .map(Vec::as_slice);
        for (beat_index, beat) in voice.iter().enumerate() {
            let bx = x + layout.tick_x(beat.start as f64);
            let next_x = voice.get(beat_index + 1).map_or(bar_end, |b| x + layout.tick_x(b.start as f64));
            // Bend arrows end over the beat's labels.
            let tip_y = top - 3.0 - LABEL_LINE * beat_labels(beat).len() as f32 - 12.0;
            for (note_index, note) in beat.notes.iter().enumerate() {
                let key = NoteKey {
                    bar: layout.bar,
                    voice: voice_index as u8,
                    beat: beat_index as u16,
                    note: note_index as u8,
                };
                let mark = staff.marks.and_then(|m| m.get(&key)).copied();
                let color = match mark {
                    Some(true) => palette.hit,
                    Some(false) => palette.miss,
                    None => voice_color,
                };
                let string = (note.string as usize).clamp(1, track.string_count());
                let y = top + (string - 1) as f32 * LINE_SPACING;
                let label = note_label(note, track.percussion);
                let galley = painter.layout_no_wrap(label, fret_font.clone(), color);
                let rect = Rect::from_center_size(pos2(bx, y), galley.size() + vec2(2.0, -2.0));
                painter.rect_filled(rect, 1.0, palette.note_bg);
                if mark.is_some() {
                    if hover.is_some_and(|pos| rect.expand2(vec2(5.0, 1.0)).contains(pos)) { hovered_mark = Some(key); }
                    painter.rect_stroke(rect.expand(1.0), 2.0, Stroke::new(1.0_f32, color), egui::StrokeKind::Outside);
                }
                if mark.is_some() && let Some(ms) = staff.timing_marks.and_then(|m| m.get(&key)) {
                    timing_marker(painter, rect, *ms, palette.text);
                }
                if let Some(hit) = mark && staff.techniques.is_some_and(|set| set.contains(&key)) {
                    // Above the box's corner: the timing chevron sits left of the fret.
                    super::practice_technique::badge(painter, pos2(rect.left() - 2.0, rect.top() - 3.0), hit, color, palette.note_bg);
                }
                painter.galley(rect.min + vec2(1.0, -1.0), galley, color);
                if track.percussion {
                    continue;
                }
                let next = next_on_string(voice, beat_index, note.string, next_bar, layout)
                    .map(|(fret, nx)| (fret, nx.map(|nx| x + nx)));
                let suffix = note_suffix(note, next.map(|n| n.0));
                let mut suffix_width = 0.0;
                if !suffix.is_empty() {
                    let r = painter.text(pos2(rect.right() + 1.0, y), Align2::LEFT_CENTER, suffix, small.clone(), palette.dim);
                    suffix_width = r.width() + 1.0;
                }
                paint_slides(painter, note, rect, next, bar_end, color);
                if let Some(bend) = &note.bend {
                    // The arrow leaves after the "~" of a bend with vibrato.
                    let from = rect.with_max_x(rect.right() + suffix_width);
                    paint_bend(painter, bend, from, tip_y, next_x - bx - suffix_width, color);
                }
            }
        }
    }
    if staff.rhythm
        && let Some(main) = track_bar.voices.first()
    {
        let xs: Vec<f32> = main.iter().map(|b| x + layout.tick_x(b.start as f64)).collect();
        paint_tab_rhythm(painter, palette, master, main, &xs, bottom);
    }
    hovered_mark
}

/// Height of one line of the labels stacked over a beat.
const LABEL_LINE: f32 = 10.0;
/// Room for a bend arrow and its height over the labels.
const BEND_ROOM: f32 = 22.0;

/// Labels stacked over a beat, from the bottom: palm mute and let ring
/// (which run on as dashes over the next beats that have them too), the
/// harmonic kind and tapping.
fn beat_labels(beat: &TabBeat) -> Vec<&'static str> {
    let mut labels = Vec::new();
    if beat.palm_mute {
        labels.push("P.M.");
    }
    if beat.let_ring {
        labels.push("L.R.");
    }
    if let Some(label) = beat.notes.iter().find_map(|n| n.harmonic.and_then(|h| h.label())) {
        labels.push(label);
    }
    if beat.notes.iter().any(|n| n.tap) {
        labels.push("T");
    }
    labels
}

/// Room the beat's labels (and bend arrows) take above the tab.
fn beat_label_room(beat: &TabBeat) -> f32 {
    let bends = beat.notes.iter().any(|n| n.bend.is_some());
    LABEL_LINE * beat_labels(beat).len() as f32 + if bends { BEND_ROOM } else { 0.0 }
}

/// A main-voice beat of a row, for drawing the labels over it.
struct RowBeat<'a> {
    beat: &'a TabBeat,
    x: f32,
    /// Where the beat's room ends (the next beat, or the end of the bar).
    end_x: f32,
}

/// The labels over every beat of a row (stacked up from `labels_y`), and
/// each beat's text (at `text_y`). A P.M. or L.R. that goes on over the
/// next beats is written once and continued with dashes up to a closing
/// tick.
fn paint_row_labels(painter: &egui::Painter, palette: &Palette, beats: &[RowBeat], labels_y: f32, text_y: f32) {
    let small = FontId::proportional(9.0);
    let stroke = Stroke::new(1.0_f32, palette.dim);
    let has = |i: usize, label: &str| beats.get(i).is_some_and(|b| beat_labels(b.beat).contains(&label));
    for (i, row_beat) in beats.iter().enumerate() {
        let x = row_beat.x;
        for (line, label) in beat_labels(row_beat.beat).into_iter().enumerate() {
            let y = labels_y - LABEL_LINE * line as f32;
            let spans = matches!(label, "P.M." | "L.R.");
            let continued = spans && i > 0 && has(i - 1, label);
            let goes_on = spans && has(i + 1, label);
            let mid = y - LABEL_LINE * 0.4;
            if continued {
                // Dashes from this beat on (the previous beat drew up to it).
                dashes(painter, x - 2.0, if goes_on { beats[i + 1].x } else { row_beat.end_x - 4.0 }, mid, stroke);
            } else {
                let r = painter.text(pos2(x, y), Align2::CENTER_BOTTOM, label, small.clone(), palette.dim);
                if goes_on {
                    dashes(painter, r.right() + 2.0, beats[i + 1].x, mid, stroke);
                }
            }
            if spans && continued && !goes_on {
                let end = row_beat.end_x - 4.0;
                painter.line_segment([pos2(end, mid), pos2(end, mid + 4.0)], stroke);
            }
        }
        if !row_beat.beat.text.is_empty() {
            painter.text(pos2(x, text_y), Align2::CENTER_BOTTOM, &row_beat.beat.text, small.clone(), palette.accent);
        }
    }
}

/// A dashed horizontal line from `x0` to `x1`.
fn dashes(painter: &egui::Painter, x0: f32, x1: f32, y: f32, stroke: Stroke) {
    let mut x = x0;
    while x < x1 {
        painter.line_segment([pos2(x, y), pos2((x + 3.0).min(x1), y)], stroke);
        x += 6.0;
    }
}

/// Rhythm notation below the tab staff for the main voice: stems, beams,
/// flags, rests, dots and tuplets. `xs` is each beat's x.
fn paint_tab_rhythm(
    painter: &egui::Painter,
    palette: &Palette,
    master: &MasterBar,
    beats: &[TabBeat],
    xs: &[f32],
    bottom: f32,
) {
    let s = RHYTHM_SPACE;
    let color = palette.text;
    let stem = Stroke::new(1.1_f32, color);
    let top = bottom + RHYTHM_TOP;
    let full = top + RHYTHM_STEM;
    // One beam level: half a space thick plus a quarter-space gap.
    let (thickness, step) = (0.5 * s, 0.75 * s);
    let groups = notation::beam_groups(beats, notation::beam_unit(master));
    // Where each stem ends, and where its dot goes.
    let mut ends: Vec<Option<f32>> = vec![None; beats.len()];
    let mut dot_y: Vec<f32> = vec![top + 4.0; beats.len()];
    let mut beamed = vec![false; beats.len()];

    for range in &groups {
        let levels: Vec<usize> = beats[range.clone()].iter().map(|b| flag_count(b.value)).collect();
        let deepest = levels.iter().copied().max().unwrap_or(1);
        // Stems grow so 32nds and shorter keep their beams off the staff.
        let end = full + deepest.saturating_sub(2) as f32 * step;
        for i in range.clone() {
            painter.line_segment([pos2(xs[i], top), pos2(xs[i], end)], stem);
            ends[i] = Some(end);
            dot_y[i] = end - deepest as f32 * step - 1.5;
            beamed[i] = true;
        }
        let beam = |x0: f32, x1: f32, level: usize| {
            let y = end - level as f32 * step;
            painter.rect_filled(Rect::from_min_max(pos2(x0, y - thickness), pos2(x1, y)), 0.0, color);
        };
        let item_x: Vec<f32> = range.clone().map(|i| xs[i]).collect();
        beam(item_x[0] - 0.55, item_x[item_x.len() - 1] + 0.55, 0);
        for level in 1..deepest {
            for k in 0..levels.len() {
                if levels[k] <= level {
                    continue;
                }
                let next = (k + 1 < levels.len() && levels[k + 1] > level).then(|| item_x[k + 1]);
                let prev_has = k > 0 && levels[k - 1] > level;
                if let Some(next) = next {
                    beam(item_x[k] - 0.55, next + 0.55, level);
                } else if !prev_has {
                    // A lone shorter note gets a stub pointing into the group.
                    let stub = 1.4 * s;
                    let (x0, x1) = if k + 1 == levels.len() {
                        (item_x[k] - stub, item_x[k] + 0.55)
                    } else {
                        (item_x[k] - 0.55, item_x[k] + stub)
                    };
                    beam(x0, x1, level);
                }
            }
        }
    }

    for (i, beat) in beats.iter().enumerate() {
        if beamed[i] {
            continue;
        }
        let x = xs[i];
        if beat.is_rest() {
            let center = pos2(x, top + RHYTHM_STEM / 2.0);
            music_glyphs::paint_rest_ledger(painter, beat.value, center, s, palette.line);
            music_glyphs::paint_rest(painter, beat.value, center, s, color);
            dot_y[i] = center.y - 0.5 * s;
            continue;
        }
        let flags = flag_count(beat.value);
        let end = match beat.value {
            0 | 1 => continue,
            2 => top + RHYTHM_HALF_STEM,
            _ => full + flags.saturating_sub(2) as f32 * step,
        };
        painter.line_segment([pos2(x, top), pos2(x, end)], stem);
        if flags > 0 {
            music_glyphs::paint_flags(painter, pos2(x + 0.55, end), flags, false, s, color);
        }
        ends[i] = Some(end);
        dot_y[i] = end - 2.0;
    }

    for (i, beat) in beats.iter().enumerate() {
        if beat.dotted {
            let dx = if beat.is_rest() { 1.1 * s } else if flag_count(beat.value) > 0 && !beamed[i] { 1.3 * s } else { 3.5 };
            painter.circle_filled(pos2(xs[i] + dx, dot_y[i]), 1.3, color);
        }
    }

    // Tuplet numbers under their notes, with a bracket unless one beam
    // already holds the whole group.
    let font = FontId::proportional(9.5);
    let mut i = 0;
    while i < beats.len() {
        let Some(n) = beats[i].tuplet.filter(|n| *n > 1) else {
            i += 1;
            continue;
        };
        let last = (i..beats.len())
            .take(n as usize)
            .take_while(|&k| beats[k].tuplet == Some(n))
            .last()
            .unwrap_or(i);
        let y = ends[i..=last].iter().flatten().copied().fold(full, f32::max) + 1.5;
        let (x0, x1) = (xs[i], xs[last]);
        let cx = (x0 + x1) / 2.0;
        let text = painter.text(pos2(cx, y), Align2::CENTER_TOP, n.to_string(), font.clone(), color);
        let one_beam = groups.iter().any(|r| r.start == i && r.end == last + 1);
        if !one_beam && last > i {
            let by = text.center().y;
            let thin = Stroke::new(0.9_f32, color);
            painter.line_segment([pos2(x0, by - 3.0), pos2(x0, by)], thin);
            painter.line_segment([pos2(x0, by), pos2(text.left() - 2.0, by)], thin);
            painter.line_segment([pos2(text.right() + 2.0, by), pos2(x1, by)], thin);
            painter.line_segment([pos2(x1, by), pos2(x1, by - 3.0)], thin);
        }
        i = last + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score_with(bar_beats: Vec<Vec<TabBeat>>) -> (Score, ScoreTrack) {
        let bars = bar_beats
            .iter()
            .map(|_| MasterBar { numerator: 4, denominator: 4, ..Default::default() })
            .collect();
        let track = ScoreTrack {
            tuning: vec![64, 59, 55, 50, 45, 40],
            bars: bar_beats.into_iter().map(|b| TrackBar { voices: vec![b] }).collect(),
            ..Default::default()
        };
        (Score { bars, tracks: vec![track.clone()], ..Default::default() }, track)
    }

    fn quarters() -> Vec<TabBeat> {
        (0..4)
            .map(|i| TabBeat { start: i * 960, duration: 960, value: 4, ..Default::default() })
            .collect()
    }

    #[test]
    fn bars_wrap_into_rows_that_fill_the_width() {
        let (score, track) = score_with((0..20).map(|_| quarters()).collect());
        let layout = TabLayout::build(&score, &track, 800.0, StaffView::Tab);
        assert!(layout.rows.len() > 1);
        let usable = 800.0 - 2.0 * MARGIN_X;
        for range in &layout.rows[..layout.rows.len() - 1] {
            let w: f32 = layout.bars[range.clone()].iter().map(|b| b.width).sum();
            assert!((w - usable).abs() < 0.5, "row width {w}");
        }
        // Rows are contiguous and cover every bar exactly once.
        let covered: usize = layout.rows.iter().map(|r| r.len()).sum();
        assert_eq!(covered, 20);
    }

    #[test]
    fn tick_x_is_monotonic_inside_a_bar() {
        let (score, track) = score_with(vec![quarters()]);
        let layout = TabLayout::build(&score, &track, 1000.0, StaffView::Tab);
        let bar = &layout.bars[0];
        let mut last = f32::MIN;
        for tick in (0..3840).step_by(120) {
            let x = bar.tick_x(tick as f64);
            assert!(x >= last);
            last = x;
        }
        assert!(last < bar.width);
    }

    #[test]
    fn dense_bars_fit_a_phone_and_the_cursor_never_runs_backwards() {
        for count in [16, 64, 128] {
            let ticks = 3840 / count;
            let beats = (0..count).map(|i| TabBeat {
                start: i * ticks, duration: ticks, value: 16, ..Default::default()
            }).collect();
            let (score, track) = score_with(vec![beats]);
            for view in [StaffView::Tab, StaffView::Notation, StaffView::Both] {
                let layout = TabLayout::build(&score, &track, 320.0, view);
                let bar = &layout.bars[0];
                assert!((bar.width - (320.0 - 2.0 * MARGIN_X)).abs() < 0.001);
                let mut last = bar.lead;
                for tick in 0..=3840 {
                    let x = bar.tick_x(tick as f64);
                    assert!(x >= last && x <= bar.width, "tick {tick} in {view:?}: {last} -> {x}");
                    last = x;
                }
            }
        }
    }

    #[test]
    fn hit_test_finds_clicked_bar() {
        let (score, track) = score_with((0..20).map(|_| quarters()).collect());
        let layout = TabLayout::build(&score, &track, 800.0, StaffView::Tab);
        let second_row = &layout.bars[layout.rows[1].start];
        let y = layout.row_top(1) + 40.0;
        let hit = hit_test(&layout, pos2(second_row.x + 5.0, y));
        assert_eq!(hit, Some(second_row.bar));
    }

    #[test]
    fn notation_rows_lead_with_the_clef_and_still_fill_the_width() {
        let (score, track) = score_with((0..20).map(|_| quarters()).collect());
        let tab = TabLayout::build(&score, &track, 800.0, StaffView::Tab);
        let usable = 800.0 - 2.0 * MARGIN_X;
        for view in [StaffView::Notation, StaffView::Both] {
            let layout = TabLayout::build(&score, &track, 800.0, view);
            assert!(layout.notation.is_some());
            for (row, range) in layout.rows.iter().enumerate() {
                let first = &layout.bars[range.start];
                assert!(first.lead > 0.0, "row {row} starts with a clef");
                assert!(first.beats[0].1 > first.lead, "notes come after the clef");
                assert!(layout.bars[range.clone()].iter().skip(1).all(|b| b.lead == 0.0));
                if row + 1 < layout.rows.len() {
                    let w: f32 = layout.bars[range.clone()].iter().map(|b| b.width).sum();
                    assert!((w - usable).abs() < 0.5, "row width {w}");
                }
            }
            // The first bar also shows the time signature.
            assert!(layout.bars[0].lead > layout.bars[layout.rows[1].start].lead);
        }
        let notation = TabLayout::build(&score, &track, 800.0, StaffView::Notation);
        let both = TabLayout::build(&score, &track, 800.0, StaffView::Both);
        assert!(both.row_height > notation.row_height);
        assert!(both.row_height > tab.row_height);
        assert!(both.tab_top > both.notation_top + STAFF_HEIGHT, "tab below the notation");
        let strings = 5.0 * LINE_SPACING;
        assert_eq!(tab.staves_span(strings), (ROW_TOP, ROW_TOP + strings));
        assert_eq!(notation.staves_span(strings), (notation.notation_top, notation.notation_top + STAFF_HEIGHT));
        assert_eq!(both.staves_span(strings), (both.notation_top, both.tab_top + strings));
    }

    #[test]
    fn heat_goes_from_red_to_green() {
        let bad = heat_color(0.0, true);
        let good = heat_color(1.0, true);
        assert!(bad.r() > bad.g());
        assert!(good.g() > good.r());
    }

    #[test]
    fn labels_reflect_note_kind() {
        let n = TabNote { fret: 7, ..Default::default() };
        assert_eq!(note_label(&n, false), "7");
        assert_eq!(note_label(&TabNote { dead: true, ..n.clone() }, false), "x");
        assert_eq!(note_label(&TabNote { tie: true, ..n.clone() }, false), "(7)");
        assert_eq!(note_label(&TabNote { harmonic: Some(Harmonic::Natural), ..n.clone() }, false), "<7>");
        assert_eq!(note_label(&TabNote { harmonic: Some(Harmonic::Pinch), ..n.clone() }, false), "7");
    }
}
