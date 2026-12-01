//! Practice attack timing, in real milliseconds after latency compensation.

use std::collections::VecDeque;
use std::fmt;
use std::marker::PhantomData;

use serde::{de, Deserialize, Deserializer, Serialize};

mod focus;
pub(crate) use focus::TimingFocus;

/// One shared detail budget across saved tabs, not 128 notes per take:
/// a normal full song keeps its opening and its ending. Only very long,
/// uninterrupted looping can exhaust it in one take. Summaries never sample.
pub(crate) const DETAIL_BUDGET: usize = 12_288;
const MAX_ATTEMPTS: usize = DETAIL_BUDGET;
const MAX_RUNS_PER_TAB: usize = 8;

/// One judgement, not one fret: repeated visits to the same note stay distinct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteAttempt {
    pub bar: usize,
    pub voice: u8,
    pub beat: u16,
    pub note: u8,
    /// Negative = early, positive = late. No attributable attack has no time.
    pub offset_ms: Option<i16>,
    /// For a measured timing miss, the goal in ms when the note was played.
    /// Absent in older takes, whose measured offsets were all credited hits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside_tolerance_ms: Option<u16>,
    pub rhythm_only: bool,
}

/// Integer moments of *all* matched attacks, independent of retained details.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimingSummary {
    pub(crate) judged: u64,
    /// Credited hits, not the number of observations in the timing mean.
    pub(crate) matched: u64,
    #[serde(default)]
    pub(crate) timing_misses: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_timing_miss_ms: Option<i16>,
    pub(crate) rhythm_hits: u64,
    pub(crate) rhythm_total: u64,
    pub(crate) last_hit_ms: Option<i16>,
    sum_ms: i64,
    sum_squared_ms: u64,
}

impl TimingSummary {
    pub fn record(&mut self, attempt: &NoteAttempt) {
        self.judged += 1;
        self.rhythm_total += u64::from(attempt.rhythm_only);
        if let Some(ms) = attempt.offset_ms {
            if attempt.outside_tolerance_ms.is_some() {
                self.timing_misses += 1;
                self.last_timing_miss_ms = Some(ms);
            } else {
                self.matched += 1;
                self.rhythm_hits += u64::from(attempt.rhythm_only);
                self.last_hit_ms = Some(ms);
            }
            self.record_offset(ms);
        }
    }

    fn record_offset(&mut self, ms: i16) {
        let x = i64::from(ms);
        self.sum_ms += x;
        self.sum_squared_ms += (x * x) as u64;
    }

    /// Enrich an already-counted miss. Accuracy and denominators stay put.
    pub(crate) fn explain_miss(&mut self, ms: i16) {
        self.timing_misses += 1;
        self.last_timing_miss_ms = Some(ms);
        self.record_offset(ms);
    }

    /// Signed mean and population standard deviation, both in milliseconds.
    pub(crate) fn mean_spread_ms(&self) -> Option<(f64, f64)> {
        let measured = self.matched.saturating_add(self.timing_misses);
        if measured == 0 { return None; }
        // Subtract before converting to float: near-identical large offsets
        // need not lose their small spread to cancellation.
        let n = measured as f64;
        let n_sum_sq = u128::from(measured) * u128::from(self.sum_squared_ms);
        let sum_sq = u128::from(self.sum_ms.unsigned_abs()).pow(2);
        Some((self.sum_ms as f64 / n, (n_sum_sq.saturating_sub(sum_sq) as f64).sqrt() / n))
    }
}

/// Mean absolute timing on the same measured score notes in two loop passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PassComparison {
    pub pass: u32,
    pub paired: u32,
    pub old_count: u32,
    pub new_count: u32,
    pub old_ms: u32,
    pub new_ms: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimingTake {
    pub(crate) summary: TimingSummary,
    /// Comparison for the last completed pass in this take, if eligible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) comparison: Option<PassComparison>,
    /// Oldest to newest, so overflow discards only the oldest detail in O(1).
    #[serde(deserialize_with = "read_recent::<_, _, MAX_ATTEMPTS>")]
    pub(crate) attempts: VecDeque<NoteAttempt>,
}

impl TimingTake {
    /// Ordinal from before `record`; details may already have been evicted,
    /// but the summary can still reflect the observed attack.
    pub(crate) fn explain_miss(&mut self, ordinal: u64, ms: i16, goal: u16) {
        if ordinal >= self.summary.judged { return; }
        self.summary.explain_miss(ms);
        let oldest = self.summary.judged.saturating_sub(self.attempts.len() as u64);
        if let Some(i) = ordinal.checked_sub(oldest)
            && let Some(a) = self.attempts.get_mut(i as usize) {
            a.offset_ms = Some(ms);
            a.outside_tolerance_ms = Some(goal);
        }
    }

    pub fn record(&mut self, attempt: NoteAttempt) {
        self.summary.record(&attempt);
        push_recent(&mut self.attempts, attempt, MAX_ATTEMPTS);
    }
}

/// The track index distinguishes even two identically named guitar tracks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TimingRun {
    pub(crate) number: u32,
    pub(crate) track: usize,
    pub(crate) track_name: String,
    /// Based on the available detail at save time; remains useful after
    /// individual attempts age out of the shared review budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) focus: Option<TimingFocus>,
    pub(crate) take: TimingTake,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TimingHistory {
    #[serde(deserialize_with = "read_recent::<_, _, MAX_RUNS_PER_TAB>")]
    runs: VecDeque<TimingRun>,
}

impl TimingHistory {
    pub(crate) fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    pub(crate) fn push(&mut self, run: TimingRun) {
        push_recent(&mut self.runs, run, MAX_RUNS_PER_TAB);
    }

    /// Keep the newest attempts in the shared storage budget, leaving run
    /// and rhythm/timing summaries complete even when details age out.
    pub(crate) fn trim_details(&mut self, remaining: &mut usize) -> bool {
        let mut trimmed = false;
        for run in self.runs.iter_mut().rev() {
            let rows = &mut run.take.attempts;
            let drop = rows.len().saturating_sub(*remaining);
            rows.drain(..drop);
            *remaining -= rows.len();
            trimmed |= drop != 0;
        }
        trimmed
    }

    pub(crate) fn for_track(&self, track: usize, name: &str) -> impl Iterator<Item = &TimingRun> {
        self.runs.iter().rev().filter(move |r| r.track == track && r.track_name == name)
    }
}

fn push_recent<T>(items: &mut VecDeque<T>, item: T, limit: usize) {
    if items.len() == limit {
        items.pop_front();
    }
    items.push_back(item);
}

/// Apply the same bound when reading settings; don't allocate a whole list
/// first if a settings file came from a version with a higher limit.
fn read_recent<'de, D, T, const N: usize>(d: D) -> Result<VecDeque<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Recent<T, const N: usize>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>, const N: usize> de::Visitor<'de> for Recent<T, N> {
        type Value = VecDeque<T>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list ordered oldest to newest")
        }
        fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut items = VecDeque::new();
            while let Some(item) = seq.next_element()? {
                push_recent(&mut items, item, N);
            }
            Ok(items)
        }
    }
    d.deserialize_seq(Recent::<T, N>(PhantomData))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::settings::AppSettings;

    fn attempt(beat: u16, offset_ms: Option<i16>, rhythm_only: bool) -> NoteAttempt {
        NoteAttempt { bar: 2, voice: 1, beat, note: 3, offset_ms, rhythm_only, ..Default::default() }
    }

    #[test]
    fn practice_timing_counts_only_measured_attacks_and_uses_population_spread() {
        let mut s = TimingSummary::default();
        s.record(&attempt(0, None, true));
        assert_eq!(s.mean_spread_ms(), None);
        s.record(&attempt(1, Some(-20), false));
        assert_eq!(s.mean_spread_ms(), Some((-20.0, 0.0)));
        s.record(&attempt(2, Some(-40), true));
        s.record(&attempt(3, None, false));
        assert_eq!(s.mean_spread_ms(), Some((-30.0, 10.0)));
        assert_eq!((s.judged, s.matched, s.rhythm_hits, s.rhythm_total, s.last_hit_ms), (4, 2, 1, 2, Some(-40)));
    }

    #[test]
    fn timing_misses_keep_their_measured_bias_but_not_hit_or_rhythm_credit() {
        let mut take = TimingTake::default();
        take.record(attempt(0, Some(-20), true));
        take.record(NoteAttempt { outside_tolerance_ms: Some(50), ..attempt(1, Some(80), true) });
        take.record(attempt(2, None, false));
        let s = &take.summary;
        assert_eq!((s.judged, s.matched, s.timing_misses, s.rhythm_hits, s.rhythm_total), (3, 1, 1, 1, 2));
        assert_eq!(s.mean_spread_ms(), Some((30.0, 50.0)));
        assert_eq!((s.last_hit_ms, s.last_timing_miss_ms), (Some(-20), Some(80)));
        let mut deferred = TimingTake::default();
        deferred.record(attempt(0, Some(-20), true));
        deferred.record(attempt(1, None, true));
        deferred.record(attempt(2, None, false));
        deferred.explain_miss(1, 80, 50);
        assert_eq!(deferred, take, "a later observation annotates its own attempt without double counting");
        assert_eq!(serde_json::from_str::<TimingTake>(&serde_json::to_string(&take).unwrap()).unwrap(), take);
        let legacy: TimingTake = serde_json::from_str(r#"{"summary":{"judged":1,"matched":1,"rhythm_hits":0,"rhythm_total":0,"last_hit_ms":20,"sum_ms":20,"sum_squared_ms":400},"attempts":[{"bar":0,"voice":0,"beat":3,"note":0,"offset_ms":20,"rhythm_only":false}]}"#).unwrap();
        assert_eq!(legacy.summary.mean_spread_ms(), Some((20.0, 0.0)));
        let comparison = PassComparison { pass: 2, paired: 3, old_count: 4, new_count: 3, old_ms: 70, new_ms: 10 };
        take.comparison = Some(comparison);
        assert_eq!(serde_json::from_str::<TimingTake>(&serde_json::to_string(&take).unwrap()).unwrap().comparison, Some(comparison));
        assert_eq!(legacy.comparison, None);
        assert_eq!(legacy.attempts[0].outside_tolerance_ms, None);
    }

    #[test]
    fn practice_timing_truncates_details_not_statistics() {
        let mut take = TimingTake::default();
        // Both signed extremes exercise widening before squaring.
        for i in 0..2 * MAX_ATTEMPTS {
            let ms = if i < MAX_ATTEMPTS { i16::MIN } else { i16::MAX };
            take.record(attempt(i as u16, Some(ms), true));
        }
        assert_eq!(take.attempts.len(), MAX_ATTEMPTS);
        assert_eq!(take.attempts[0].beat, MAX_ATTEMPTS as u16);
        assert_eq!(take.summary.mean_spread_ms(), Some((-0.5, 32767.5)));
        assert_eq!(take.summary.rhythm_hits, 2 * MAX_ATTEMPTS as u64);
        let mut json = serde_json::to_value(&take).unwrap();
        let rows = json["attempts"].as_array_mut().unwrap();
        rows.insert(0, serde_json::to_value(attempt(0, None, false)).unwrap());
        assert_eq!(serde_json::from_value::<TimingTake>(json).unwrap(), take);
    }

    #[test]
    fn practice_timing_keeps_recent_runs_and_loads_pre_timing_settings() {
        let old = r#"{"input_device":"Mic","practice_log":{"song":{"runs":12,"last_run_unix":42,"best_accuracy":{"Lead":0.75}}}}"#;
        let mut settings: AppSettings = serde_json::from_str(old).unwrap();
        let record = settings.practice_log.get_mut("song").unwrap();
        assert!(record.timing.is_empty());
        assert_eq!((record.runs, record.last_run_unix, record.best_accuracy["Lead"]), (12, 42, 0.75));
        let mut take = TimingTake::default();
        take.record(attempt(2, Some(0), true));
        take.record(attempt(2, None, true));
        for number in 0..=MAX_RUNS_PER_TAB as u32 {
            record.timing.push(TimingRun { number, track: 1, track_name: "Lead".into(), focus: None, take: take.clone() });
        }
        assert_eq!(record.timing.runs.len(), MAX_RUNS_PER_TAB);
        assert_eq!(record.timing.runs[0].number, 1);
        assert_eq!(record.timing.for_track(0, "Lead").count(), 0);
        let json = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<AppSettings>(&json).unwrap(), settings);
    }
}
