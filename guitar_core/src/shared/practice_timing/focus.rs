//! Pick one bar worth repeating from a saved take. Timing errors use their
//! magnitudes, so rushing then dragging doesn't average to a perfect bar.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::NoteAttempt;

/// Less evidence than this (e.g. a single strummed chord) isn't a phrase.
const MIN_ATTACKS: u32 = 3;
/// Don't offer remedial practice for offsets near the detector's resolution.
const MIN_DISTANCE_MS: u32 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TimingFocus {
    pub bar: usize,
    pub attacks: u32,
    pub mean_abs_ms: u16,
}

/// Calculated once when saving the run, never in the audio or paint loop.
/// Within a written beat, count a chord as one attack: take the mean of the
/// strings' individual absolute offsets. A repeated beat is a new attack.
/// Only input we can actually date is evidence (including timing misses).
impl TimingFocus {
    pub fn from_attempts<'a>(attempts: impl IntoIterator<Item = &'a NoteAttempt>) -> Option<Self> {
        let mut bars = BTreeMap::<usize, (f64, u32)>::new();
        let mut previous = None;
        let (mut sum, mut count) = (0u64, 0u32);
        let mut finish = |bar, sum, count| {
            if count > 0 {
                let entry = bars.entry(bar).or_default();
                entry.0 += sum as f64 / f64::from(count);
                entry.1 += 1;
            }
        };
        for a in attempts {
            let beat = (a.bar, a.voice, a.beat);
            if let Some((old_beat, previous_note)) = previous
                && (beat != old_beat || a.note <= previous_note)
            {
                let (bar, _, _) = old_beat;
                finish(bar, sum, count);
                (sum, count) = (0, 0);
            }
            previous = Some((beat, a.note));
            if let Some(ms) = a.offset_ms {
                sum += u64::from(ms.unsigned_abs());
                count += 1;
            }
        }
        if let Some(((bar, _, _), _)) = previous {
            finish(bar, sum, count);
        }

        bars.into_iter()
            .filter_map(|(bar, (total, attacks))| {
                let distance = total / f64::from(attacks);
                (attacks >= MIN_ATTACKS && distance >= f64::from(MIN_DISTANCE_MS)).then_some((distance, attacks, bar))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(b.2.cmp(&a.2)))
            .map(|(distance, attacks, bar)| Self {
                bar,
                attacks,
                mean_abs_ms: distance.round() as u16,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(bar: usize, beat: u16, string: u8, ms: Option<i16>) -> NoteAttempt {
        NoteAttempt {
            bar,
            beat,
            note: string,
            offset_ms: ms,
            ..Default::default()
        }
    }

    #[test]
    fn practice_timing_focus_finds_uneven_bars_with_perfect_note_scores() {
        let mut rows = Vec::new();
        for (bar, offsets) in [[-5, 5, -5, 5], [-70, 70, -70, 70], [22, 22, 22, 22]]
            .into_iter()
            .enumerate()
        {
            for (i, ms) in offsets.into_iter().enumerate() {
                rows.push(note(bar, i as u16, 0, Some(ms)));
            }
        }
        // The biggest single strum and missing attacks are not enough evidence.
        for string in 0..6 {
            rows.push(note(3, 0, string, Some(110)));
        }
        for beat in 1..5 {
            rows.push(note(3, beat, 0, None));
        }
        let focus = TimingFocus::from_attempts(&rows).unwrap();
        assert_eq!(
            focus,
            TimingFocus {
                bar: 1,
                attacks: 4,
                mean_abs_ms: 70
            }
        );
        assert_eq!(TimingFocus::from_attempts(&rows[..4]), None);
        println!(
            "timing focus: all 12 pitched single notes credited; bar 2 signed mean 0 ms, mean distance {} ms over {} attacks",
            focus.mean_abs_ms, focus.attacks
        );
    }

    #[test]
    fn practice_timing_focus_weights_beats_not_strings_and_counts_separate_passes() {
        let mut rows = vec![
            note(0, 0, 0, Some(-80)),
            note(0, 0, 1, Some(40)),
            note(0, 1, 0, Some(10)),
            note(0, 2, 0, Some(-20)),
        ];
        assert_eq!(
            TimingFocus::from_attempts(&rows),
            Some(TimingFocus {
                bar: 0,
                attacks: 3,
                mean_abs_ms: 30
            })
        );
        // Same physical fret revisited on three passes; timing-only misses are observations too.
        for _ in 0..3 {
            rows.push(NoteAttempt {
                outside_tolerance_ms: Some(40),
                rhythm_only: true,
                ..note(1, 0, 0, Some(-80))
            });
        }
        assert_eq!(
            TimingFocus::from_attempts(&rows),
            Some(TimingFocus {
                bar: 1,
                attacks: 3,
                mean_abs_ms: 80
            })
        );
    }
}
