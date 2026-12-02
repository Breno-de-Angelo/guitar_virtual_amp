//! Which instruments a song has, from the level of each separated stem
//! over the song. A separator always writes all six stems (guitar, bass,
//! drums, vocals, piano, other); an instrument that isn't there comes out
//! as faint bleed, and one that plays only in the intro or a bridge is
//! quiet on average but loud while it plays. So a stem counts as present
//! when it is close enough to the mix's level ([`Rule::rel_db`]) for long
//! enough ([`Rule::min_fraction`] of the song, at least
//! [`Rule::min_secs`]), measured in [`FRAME_SECS`] frames.
//!
//! The thresholds were picked on the 222 MoisesDB windows (60 s each,
//! BS-RoFormer SW stems), against the isolated tracks of each category: an
//! instrument is there when its isolated tracks are within 15 dB of the
//! mix in 10% of the frames. Right in 222/222 windows for guitar, 221 for
//! bass, drums and vocals, 214 for piano (the old rule, 1% of the mix's
//! mean power: 215) and 207 for other (old rule: 200). The windows were
//! chosen for their guitar, so nearly all have guitar, bass, drums and
//! vocals: for those four this measures missed instruments, hardly false
//! ones (scripts in `~/.cache/gva_test/presence/`, `fit.py`, `final.py`).

/// Analysis frame.
pub const FRAME_SECS: f64 = 0.5;
/// Frames where the mix is this far below its loudest frame are silence
/// (count-ins, fades) and count for nothing.
const SILENT_DB: f64 = 50.0;

/// The level rule for one stem.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rule {
    /// A frame is active when the stem is at most this many dB below the
    /// mix in it.
    pub rel_db: f64,
    /// Share of the song's sounding frames that must be active.
    pub min_fraction: f64,
    /// ...and at least this long, in seconds.
    pub min_secs: f64,
}

impl Rule {
    /// The rule for a separator stem name (`guitar`, `bass`, `drums`,
    /// `vocals`, `piano`, `other`). "other" holds whatever the separator
    /// couldn't place, so it has to be louder to count.
    pub fn for_stem(stem: &str) -> Rule {
        match stem {
            // Piano and "other" (strings, synths, organ, whatever the
            // separator couldn't place) pick up bleed from everything:
            // they must play for a real share of the song.
            "piano" | "other" => Rule { rel_db: 18.0, min_fraction: 0.15, min_secs: 2.0 },
            _ => Rule { rel_db: 15.0, min_fraction: 0.02, min_secs: 2.0 },
        }
    }
}

/// How much of the song a stem plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Activity {
    /// Active frames, in seconds.
    pub active_secs: f64,
    /// Active share of the mix's sounding frames.
    pub fraction: f64,
    /// Mean power of the stem relative to the mix's, in dB.
    pub mean_db: f64,
}

impl Activity {
    pub fn present(&self, rule: &Rule) -> bool {
        self.active_secs >= rule.min_secs && self.fraction >= rule.min_fraction
    }
}

fn frame_power(x: &[f32], frame: usize) -> Vec<f64> {
    x.chunks(frame.max(1))
        .map(|c| c.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / c.len() as f64)
        .collect()
}

/// Level of `stem` against `mix` frame by frame (both at `rate`; the
/// shorter one sets the length), with `rule`'s threshold.
pub fn activity(stem: &[f32], mix: &[f32], rate: u32, rule: &Rule) -> Activity {
    let n = stem.len().min(mix.len());
    let frame = (FRAME_SECS * rate as f64) as usize;
    let s = frame_power(&stem[..n], frame);
    let m = frame_power(&mix[..n], frame);
    let loudest = m.iter().copied().fold(0.0, f64::max);
    let floor = loudest * 10f64.powf(-SILENT_DB / 10.0);
    let gate = 10f64.powf(-rule.rel_db / 10.0);
    let mut sounding = 0usize;
    let mut active = 0usize;
    for (s, m) in s.iter().zip(&m) {
        if *m <= floor || *m <= 0.0 {
            continue;
        }
        sounding += 1;
        if *s >= gate * m {
            active += 1;
        }
    }
    let total = |x: &[f64]| x.iter().sum::<f64>();
    Activity {
        active_secs: active as f64 * FRAME_SECS,
        fraction: active as f64 / sounding.max(1) as f64,
        mean_db: 10.0 * (total(&s) / total(&m).max(1e-20)).max(1e-20).log10(),
    }
}

/// Is `stem` (a separator stem called `name`) an instrument of the song?
pub fn is_present(name: &str, stem: &[f32], mix: &[f32], rate: u32) -> bool {
    let rule = Rule::for_stem(name);
    let a = activity(stem, mix, rate, &rule);
    let present = a.present(&rule);
    log::info!(
        "{name}: active {:.1} s ({:.0}% of the song), mean {:.1} dB -> {}",
        a.active_secs,
        100.0 * a.fraction,
        a.mean_db,
        if present { "present" } else { "absent" }
    );
    present
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 1000;

    fn tone(secs: f64, amp: f32) -> Vec<f32> {
        (0..(secs * RATE as f64) as usize).map(|i| amp * (i as f32 * 0.3).sin()).collect()
    }

    #[test]
    fn a_part_in_the_intro_counts_though_quiet_on_average() {
        // 60 s song; the stem plays the first 10 s at the mix's level.
        let mix = tone(60.0, 0.5);
        let mut stem = tone(10.0, 0.4);
        stem.extend(tone(50.0, 0.0));
        let rule = Rule::for_stem("piano");
        let a = activity(&stem, &mix, RATE, &rule);
        assert!((a.active_secs - 10.0).abs() < 0.6, "{a:?}");
        assert!(a.mean_db < -8.0, "quiet on average: {a:?}");
        assert!(a.present(&rule));
    }

    #[test]
    fn bleed_all_through_the_song_is_absent() {
        let mix = tone(60.0, 0.5);
        let stem = tone(60.0, 0.5 * 10f32.powf(-25.0 / 20.0));
        assert!(!activity(&stem, &mix, RATE, &Rule::for_stem("vocals")).present(&Rule::for_stem("vocals")));
    }

    #[test]
    fn piano_and_other_need_a_longer_part() {
        // 6 s of a 60 s song at the mix's level: a vocal part, but too
        // short for "other".
        let mix = tone(60.0, 0.5);
        let mut stem = tone(6.0, 0.4);
        stem.extend(tone(54.0, 0.0));
        let other = Rule::for_stem("other");
        let vocals = Rule::for_stem("vocals");
        assert!(!activity(&stem, &mix, RATE, &other).present(&other));
        assert!(activity(&stem, &mix, RATE, &vocals).present(&vocals));
    }

    #[test]
    fn silence_in_the_mix_is_not_counted() {
        // 30 s of silence then 30 s where the stem plays throughout.
        let mut mix = tone(30.0, 0.0);
        mix.extend(tone(30.0, 0.5));
        let mut stem = tone(30.0, 0.0);
        stem.extend(tone(30.0, 0.3));
        let rule = Rule::for_stem("bass");
        let a = activity(&stem, &mix, RATE, &rule);
        assert!(a.fraction > 0.95, "{a:?}");
    }
}
