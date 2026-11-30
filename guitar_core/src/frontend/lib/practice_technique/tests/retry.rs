//! Retry selection is state, not a second judge. Feed explicit grades into
//! the real occurrence plan here; the snapshot exercise grades the audio.
use super::super::feedback::Observation;
use super::*;

fn marked(s: &mut TechniquePractice, at: f64, key: NoteKey, hit: bool) {
    let beat = ExpectedBeat {
        secs: at,
        notes: vec![(key, 57)],
    };
    let grade = Grade {
        notes: vec![hit],
        technique: Some(Observation {
            hit,
            ..Default::default()
        }),
    };
    s.record(&beat, &grade);
}

#[test]
fn practice_retry_uses_occurrences_survives_other_hits_and_resolves_in_order() {
    let b = || TabNote {
        bend: Some(Bend::up(4, false)),
        ..note(0)
    };
    let mut tab = score(vec![beat(960, vec![b()]), beat(1920, vec![b()])]);
    tab.bars[0].repeat_open = true;
    tab.bars[0].repeat_jumps = 1;
    let mut session = session(&tab, true);
    let t = &mut session.techniques;
    assert!(t.retry_target().is_none());
    marked(t, 0.5, key(0), false); // same written fret on two different passes
    marked(t, 2.5, key(0), false);
    marked(t, 3.0, key(1), true); // unrelated success must not erase this miss
    let target = t.retry_target().unwrap();
    assert_eq!(
        (target.bar, target.name, target.start(None)),
        (0, "Bend", Some(2.0))
    );
    assert_eq!(
        target.start(Some((2.3, 4.0))),
        Some(2.3),
        "lead-in stays inside the loop"
    );
    assert_eq!(
        target.start(Some((0.0, 2.0))),
        None,
        "first pass is not interchangeable with the second"
    );
    for _ in 0..8 {
        marked(t, 2.5, key(0), false);
    }
    assert_eq!(
        t.misses.len(),
        2,
        "retrying the same note doesn't grow a miss log"
    );
    marked(t, 2.5, key(0), true);
    assert_eq!(
        t.retry_target().unwrap().start(None),
        Some(0.0),
        "return to the earlier unresolved error"
    );
    marked(t, 0.5, key(0), true);
    assert!(t.retry_target().is_none());
    assert_eq!(
        t.counts(),
        (3, 13),
        "the new correct attempts don't rewrite prior scores"
    );
    marked(t, 1.0, key(1), false);
    session.reset();
    assert!(session.techniques.retry_target().is_none());
}

#[test]
fn practice_retry_ghost_needs_its_reference_and_link_needs_its_target() {
    let tab = score(vec![
        beat(960, vec![note(0)]),
        beat(
            1920,
            vec![TabNote {
                ghost: true,
                ..note(2)
            }],
        ),
    ]);
    let mut ghost = session(&tab, true);
    marked(&mut ghost.techniques, 1.0, key(1), false);
    let g = ghost.techniques.retry_target().unwrap();
    assert_eq!(
        g.start(None),
        Some(0.0),
        "start half a beat-second before the reference, not the ghost"
    );
    assert_eq!(
        g.start(Some((1.0, 2.0))),
        None,
        "never skip a required dynamic reference"
    );

    let mut linked = score(vec![beat(
        2880,
        vec![TabNote {
            hammer: true,
            ..note(0)
        }],
    )]);
    linked.bars.push(linked.bars[0].clone());
    linked.tracks[0].bars.push(TrackBar {
        voices: vec![vec![beat(0, vec![note(2)])]],
    });
    let mut link = session(&linked, true);
    marked(&mut link.techniques, 1.5, key(0), false);
    let l = link.techniques.retry_target().unwrap();
    assert_eq!(l.start(None), Some(1.0));
    assert_eq!(
        l.start(Some((0.0, 2.0))),
        None,
        "arrival is in the next bar"
    );
    assert_eq!(l.start(Some((1.2, 4.0))), Some(1.2));
}
