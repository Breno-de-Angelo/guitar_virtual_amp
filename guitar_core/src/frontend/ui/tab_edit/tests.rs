use super::*;
use eframe::egui::pos2;
use crate::shared::tab::model::{MasterBar, TrackBar};

fn fixture() -> Arc<Score> {
    let beat = |i: i64, string, fret| TabBeat {
        start: i * 960,
        duration: 960,
        value: 4,
        notes: vec![TabNote {
            string,
            fret,
            velocity: 95,
            ..Default::default()
        }],
        ..Default::default()
    };
    let bar = TrackBar {
        voices: vec![vec![beat(0, 2, 5), beat(1, 3, 7), beat(2, 2, 8), beat(3, 4, 0)]],
    };
    Arc::new(Score {
        initial_tempo: 120.,
        bars: vec![
            MasterBar {
                numerator: 4,
                denominator: 4,
                ..Default::default()
            };
            3
        ],
        tracks: vec![ScoreTrack {
            name: "Guitar".into(),
            tuning: vec![64, 59, 55, 50, 45, 40],
            bars: vec![bar.clone(), TrackBar::default(), bar],
            ..Default::default()
        }],
        ..Default::default()
    })
}

fn editor(score: Arc<Score>) -> TabEditor {
    TabEditor::open(Path::new("synthetic.gp5"), score, 0, 0).unwrap()
}

fn key(k: Key, modifiers: Modifiers) -> Vec<egui::Event> {
    [true, false]
        .map(|pressed| egui::Event::Key {
            key: k,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        })
        .to_vec()
}

fn frame(ctx: &egui::Context, e: &mut TabEditor, events: Vec<egui::Event>) {
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(850., 680.))),
        events,
        ..Default::default()
    };
    let _ = ctx.run(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            e.ui(ui, None);
        });
    });
}

#[test]
fn keyboard_fret_is_one_undo_step_and_the_player_score_stays_original() {
    let source = fixture();
    let mut e = editor(source.clone());
    let ctx = egui::Context::default();
    frame(&ctx, &mut e, vec![]);
    assert_eq!(e.cell.string, 2);
    for digit in ["1", "2"] {
        frame(&ctx, &mut e, vec![egui::Event::Text(digit.into())]);
    }
    assert!(e.pending_fret && !e.history.can_undo());
    frame(&ctx, &mut e, key(Key::Enter, Modifiers::NONE));
    assert_eq!(e.note().unwrap().fret, 12);
    assert_eq!(source.tracks[0].bars[0].voices[0][0].notes[0].fret, 5);
    frame(&ctx, &mut e, key(Key::Z, Modifiers::COMMAND));
    assert_eq!(e.note().unwrap().fret, 5);
    assert!(!e.history.can_undo() && !e.dirty());
    frame(&ctx, &mut e, key(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT));
    assert_eq!(e.note().unwrap().fret, 12);
    frame(&ctx, &mut e, key(Key::Delete, Modifiers::NONE));
    assert!(e.note().is_none() && e.beat().is_rest());
    frame(&ctx, &mut e, vec![egui::Event::Text("0".into())]);
    frame(&ctx, &mut e, key(Key::ArrowRight, Modifiers::NONE));
    assert_eq!((e.cell.beat, e.cell.string), (1, 2));
    assert_eq!(
        e.draft.tracks[0].bars[0].voices[0][0].notes[0].fret, 0,
        "commit before leaving cell"
    );
    frame(&ctx, &mut e, key(Key::ArrowDown, Modifiers::NONE));
    assert_eq!((e.cell.string, e.note().unwrap().fret), (3, 7));
}

#[test]
fn invalid_fret_keeps_selection_history_and_visible_error_until_fixed() {
    let mut e = editor(fixture());
    let original = e.cell;
    e.fret = "oops".into();
    e.pending_fret = true;
    e.step(true);
    assert_eq!(e.cell, original);
    assert_eq!(e.note().unwrap().fret, 5);
    assert!(e.message.as_ref().is_some_and(|(s, err)| *err && s.contains("0 to 99")));
    assert!(e.guard_close(true), "even uncommitted input is protected");
    assert_eq!(e.confirm_discard, Some(true));
    e.confirm_discard = None;
    e.undo(false);
    assert!(!e.guard_close(false));
    assert!(!e.history.can_undo());
    e.fret = "11".into();
    e.pending_fret = true;
    e.start_save(None);
    assert!(e.saving.is_none() && e.guard_close(false));
    assert_eq!(e.note().unwrap().fret, 11);
    e.undo(false);
    assert_eq!(e.note().unwrap().fret, 5);
}

#[test]
fn navigation_and_paste_skip_empty_voices_without_swapping_headers() {
    let mut e = editor(fixture());
    assert!(next_cell(&e.draft, e.cell, false).is_none());
    e.fret = "9".into();
    e.pending_fret = true;
    e.copy();
    assert_eq!(e.note().unwrap().fret, 9);
    for _ in 0..4 {
        e.step(true);
    }
    assert_eq!((e.cell.bar, e.cell.beat, e.cell.string), (2, 0, 2));
    let ctx = egui::Context::default();
    frame(&ctx, &mut e, vec![egui::Event::Paste("not a score".into())]);
    assert_eq!(e.note().unwrap().fret, 9);
    e.undo(false);
    assert_eq!(e.cell.bar, 2);
    assert_eq!(e.note().unwrap().fret, 5);
    e.step(false);
    assert_eq!((e.cell.bar, e.cell.beat), (0, 3));
    assert!(TabEditor::open(Path::new("unsupported.gp"), fixture(), 0, 0).is_err());
}

#[test]
fn every_dense_bar_cell_hits_its_painted_position_on_phone_and_desktop() {
    let mut score = (*fixture()).clone();
    let t = &mut score.tracks[0];
    t.bars[0].voices[0] = (0..32)
        .map(|i| TabBeat {
            start: i * 120,
            duration: 120,
            value: 32,
            ..Default::default()
        })
        .collect();
    for width in [340., 1100.] {
        let layout = TabLayout::build(&score, &score.tracks[0], width, StaffView::Tab);
        for b in &layout.bars {
            for (beat, (_, x)) in b.beats.iter().enumerate() {
                assert!(*x < b.width && b.x + x < width, "drawn in its own bar");
                for string in 1..=6 {
                    let point = pos2(b.x + x, layout.string_y(b, string));
                    assert_eq!(
                        hit_cell(&layout, b.bar, point, 0, 6),
                        Some(Cell {
                            track: 0,
                            bar: b.bar,
                            beat,
                            string
                        })
                    );
                }
            }
            assert_eq!(
                hit_cell(&layout, b.bar, pos2(b.x + 22., layout.string_y(b, 1) - 18.), 0, 6),
                None
            );
        }
    }
}
