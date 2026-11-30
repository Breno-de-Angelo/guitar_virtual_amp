//! Compare the same score notes in consecutive performances of one loop.
//! Never treat a missing observation as an on-time attack.

use std::collections::HashMap;

use super::{PracticeSession, PracticeSettings};
use crate::shared::practice_timing::{DETAIL_BUDGET, PassComparison};

type Location = (usize, usize); // expanded beat index, note in that beat; repeat endings stay distinct

#[derive(Default)]
pub(super) struct PassCompare {
    context: Option<(f64, f64, f64, PracticeSettings)>, // loop, synth speed and calibration/goal
    current: HashMap<Location, u16>,
    previous: HashMap<Location, u16>,
    previous_pass: Option<u32>,
    discard: bool,
    /// Don't let delayed results before a live speed/goal change become a
    /// baseline for the pass after it. Uses the player's actual wrap count.
    ignore_through: Option<u32>,
    pub latest: Option<PassComparison>,
}

impl PassCompare {
    /// A trainer step or calibration change midway through a loop cannot
    /// produce a fair pair. Skip that partial pass, then re-establish a baseline.
    pub fn configure(&mut self, context: Option<(f64, f64, f64, PracticeSettings)>, wrapped: u32) {
        if self.context != context {
            let mixed = self.context.is_some() && context.is_some();
            *self = Self {
                context,
                ignore_through: mixed.then(|| wrapped.saturating_add(1)),
                ..Default::default()
            };
        }
    }

    pub fn observe(&mut self, beat: usize, note: usize, offset: i16) {
        if self.context.is_none() || self.discard {
            return;
        }
        if self.current.len() == DETAIL_BUDGET && !self.current.contains_key(&(beat, note)) {
            self.discard = true;
            return;
        }
        self.current.insert((beat, note), offset.unsigned_abs());
    }

    pub(crate) fn forget_observations(&mut self) {
        self.current.clear();
        self.previous.clear();
        self.previous_pass = None;
        self.ignore_through = None;
        self.discard = false;
        self.context = None;
    }

    pub fn finish(&mut self, pass: u32) -> Option<PassComparison> {
        self.latest = None;
        self.context?;
        if self.discard || self.ignore_through.is_some_and(|n| pass <= n) {
            self.previous.clear();
            self.current.clear();
            self.previous_pass = None;
            self.discard = false;
            return None;
        }
        if self.previous_pass.and_then(|p| p.checked_add(1)) == Some(pass) {
            let (mut old_sum, mut new_sum, mut paired) = (0u32, 0u32, 0u32);
            for (key, &ms) in &self.current {
                if let Some(&old) = self.previous.get(key) {
                    old_sum += u32::from(old);
                    new_sum += u32::from(ms);
                    paired += 1;
                }
            }
            let old_count = self.previous.len() as u32;
            let new_count = self.current.len() as u32;
            // A small overlap or a lucky single note isn't evidence for a trend.
            if paired >= 3 && paired * 2 >= old_count.max(new_count) {
                self.latest = Some(PassComparison {
                    pass,
                    paired,
                    old_count,
                    new_count,
                    old_ms: (old_sum + paired / 2) / paired,
                    new_ms: (new_sum + paired / 2) / paired,
                });
            }
        }
        std::mem::swap(&mut self.previous, &mut self.current);
        self.current.clear();
        self.previous_pass = Some(pass);
        self.latest
    }
}

impl PracticeSession {
    pub(crate) fn pass_comparison(&self) -> Option<PassComparison> {
        self.comparison.latest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(speed: f64) -> Option<(f64, f64, f64, PracticeSettings)> {
        Some((2.0, 4.0, speed, Default::default()))
    }
    fn observe(c: &mut PassCompare, notes: &[(usize, i16)]) {
        for &(beat, ms) in notes {
            c.observe(beat, 0, ms);
        }
    }

    #[test]
    fn practice_timing_pass_comparison_pairs_locations_without_crediting_omissions() {
        let mut c = PassCompare::default();
        c.configure(context(1.0), 0);
        observe(&mut c, &[(1, -60), (2, 60), (3, -60), (4, 120)]);
        assert!(c.finish(1).is_none());
        observe(&mut c, &[(1, 10), (2, -10), (3, 10), (5, 1)]);
        assert_eq!(
            c.finish(2),
            Some(PassComparison {
                pass: 2,
                paired: 3,
                old_count: 4,
                new_count: 4,
                old_ms: 60,
                new_ms: 10
            })
        );
        // The next pass drops all but one note; don't turn that into a win.
        observe(&mut c, &[(1, 0)]);
        assert!(c.finish(3).is_none());
    }

    #[test]
    fn practice_timing_pass_comparison_rejects_sparse_overlaps_and_range_changes() {
        let mut c = PassCompare::default();
        c.configure(context(1.0), 0);
        for beat in 0..9 {
            c.observe(beat, 0, 70);
        }
        c.finish(1);
        for beat in 0..3 {
            c.observe(beat, 0, 8);
        }
        assert!(c.finish(2).is_none(), "3/9 isn't enough overlap to describe the pass");
        for beat in 0..3 {
            c.observe(beat, 0, 8);
        }
        assert!(c.finish(3).is_some());
        c.configure(Some((4.0, 6.0, 1.0, Default::default())), 3);
        assert!(c.latest.is_none());
        for beat in 0..3 {
            c.observe(beat, 0, 0);
        }
        assert!(c.finish(4).is_none());
    }

    #[test]
    fn practice_timing_pass_comparison_starts_fresh_after_trainer_or_goal_changes() {
        let mut c = PassCompare::default();
        c.configure(context(1.0), 0);
        let notes = [(1, 20), (2, 20), (3, 20)];
        observe(&mut c, &notes);
        c.finish(1);
        observe(&mut c, &notes);
        c.configure(context(1.1), 1);
        assert!(c.finish(2).is_none()); // transition pass
        observe(&mut c, &notes);
        assert!(c.finish(3).is_none()); // new baseline
        observe(&mut c, &notes);
        assert_eq!(c.finish(4).unwrap().old_ms, 20);
        let mut goal = PracticeSettings::default();
        goal.tolerance_secs = 0.030;
        c.configure(Some((2.0, 4.0, 1.1, goal)), 4);
        observe(&mut c, &notes);
        assert!(c.finish(5).is_none());
        c.configure(None, 0);
        observe(&mut c, &notes);
        assert!(c.finish(6).is_none());
    }
}
