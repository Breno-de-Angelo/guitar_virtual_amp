//! Evaluate what the coach says about a miss, not only whether the fret is red.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Take {
    Start,
    PreLow,
    PreHigh,
    Under,
    Over,
    Held,
    FellShort,
    PastBase,
    Partial,
    Droop,
    Good,
    Quiet,
}
impl Take {
    const ALL: [Self; 12] = [
        Self::Start,
        Self::PreLow,
        Self::PreHigh,
        Self::Under,
        Self::Over,
        Self::Held,
        Self::FellShort,
        Self::PastBase,
        Self::Partial,
        Self::Droop,
        Self::Good,
        Self::Quiet,
    ];
    fn tab(self) -> Bend {
        match self {
            Self::PreLow | Self::PreHigh => Bend {
                points: vec![(0, 4), (6, 4), (10, 0), (12, 0)],
            },
            Self::Partial => Bend {
                points: vec![(0, 0), (3, 4), (6, 4), (10, 2), (12, 2)],
            },
            Self::Held | Self::FellShort | Self::PastBase | Self::Good => Bend::up(4, true),
            _ => Bend::up(4, false),
        }
    }
    fn expected(self) -> Option<(BendStage, i32, i32)> {
        Some(match self {
            Self::Start => (BendStage::Attack, 95, 0),
            Self::PreLow => (BendStage::PreBend, 110, 200),
            Self::PreHigh => (BendStage::PreBend, 270, 200),
            Self::Under => (BendStage::Rise, 145, 200),
            Self::Over => (BendStage::Rise, 260, 200),
            Self::Held => (BendStage::Release, 200, 0),
            Self::FellShort => (BendStage::Release, 65, 0),
            Self::PastBase => (BendStage::Release, -65, 0),
            Self::Partial => (BendStage::Release, 45, 100),
            Self::Droop => (BendStage::Hold, 120, 200),
            Self::Good | Self::Quiet => return None,
        })
    }
    fn pitch(self, t: f64) -> f64 {
        let rise = ((t - 0.048) / 0.15).clamp(0.0, 1.0);
        let release = ((t - 0.46) / 0.18).clamp(0.0, 1.0);
        match self {
            Self::Start => 95.0 + 105.0 * rise,
            Self::PreLow => 110.0 * (1.0 - release),
            Self::PreHigh => 270.0 * (1.0 - release),
            Self::Under => 145.0 * rise,
            Self::Over => 260.0 * rise,
            Self::Held => 200.0 * rise,
            Self::FellShort => 200.0 * rise - 135.0 * release,
            Self::PastBase => 200.0 * rise - 265.0 * release,
            Self::Partial => 200.0 * rise - 155.0 * release,
            Self::Droop => 200.0 * rise - 80.0 * ((t - 0.65) / 0.10).clamp(0.0, 1.0),
            Self::Good => 200.0 * (rise - release),
            Self::Quiet => 0.0,
        }
    }
}
fn read(take: Take, root: u8, bright: bool) -> LastTechnique {
    let mut s = score(vec![beat(
        0,
        vec![TabNote {
            bend: Some(take.tab()),
            ..note(0)
        }],
    )]);
    s.initial_tempo = 68.0;
    s.tracks[0].tuning[0] = root;
    let pcm = tone(
        1.16,
        |t| 100.0 * (f64::from(root) - f64::from(ROOT)) + take.pitch(t),
        |_| if take == Take::Quiet { 0.0 } else { 0.14 },
        bright,
    );
    let mut session = session(&s, true);
    play(&mut session, &pcm, 1.0);
    session.techniques.last().expect("beat was covered")
}

#[test]
fn practice_missed_release_reports_its_landing_not_the_correct_peak() {
    let last = read(Take::Held, 56, true);
    assert!(!last.hit);
    let miss = last.bend_miss.unwrap();
    assert!(
        matches!(
            miss,
            BendMiss::Pitch {
                stage: BendStage::Release,
                played: 196..=204,
                target: 0
            }
        ),
        "{miss:?}"
    );
    assert_eq!(
        read(Take::Quiet, 56, true).bend_miss,
        Some(BendMiss::NoClearPitch)
    );
    let good = read(Take::Good, 56, true);
    assert!(good.hit && good.bend_miss.is_none());
    let partial = read(Take::Partial, 56, true).bend_miss;
    assert!(
        matches!(
            partial,
            Some(BendMiss::Pitch {
                stage: BendStage::Release,
                played: 41..=49,
                target: 100
            })
        ),
        "{partial:?}"
    );
}

#[test]
#[ignore]
fn measure_practice_bend_stages() {
    // Panel frozen before running; the source pitches, directions and notch
    // targets are specified independently of the measurements above.
    let (
        mut n,
        mut hit_ok,
        mut stage_ok,
        mut dir_ok,
        mut numeric,
        mut count,
        mut old_peak_matches,
        mut no_pitch,
        mut good,
    ) = (0, 0, 0, 0, 0, 0, 0, 0, 0);
    let (mut total_error, mut max_error) = (0, 0);
    for root in [45, 53, 61, 68] {
        for bright in [false, true] {
            for take in Take::ALL {
                let last = read(take, root, bright);
                n += 1;
                hit_ok += u32::from(last.hit == (take == Take::Good));
                if let Some((stage, expected, goal)) = take.expected() {
                    count += 1;
                    // Older UI showed the peak from this same window against its
                    // highest target even when that part was within the tolerance.
                    old_peak_matches += u32::from(
                        last.bend
                            .is_some_and(|b| (b.peak_cents - b.target_cents).abs() <= 25),
                    );
                    if let Some(BendMiss::Pitch {
                        stage: measured,
                        played,
                        target,
                    }) = last.bend_miss
                    {
                        numeric += 1;
                        stage_ok += u32::from(stage == measured && target == goal);
                        dir_ok +=
                            u32::from((played - target).signum() == (expected - goal).signum());
                        let err = (played - expected).abs();
                        total_error += err;
                        max_error = max_error.max(err);
                    }
                } else if take == Take::Quiet {
                    no_pitch += u32::from(last.bend_miss == Some(BendMiss::NoClearPitch))
                } else {
                    good += u32::from(last.hit && last.bend_miss.is_none())
                }
            }
        }
    }
    println!(
        "Bend-stage grid: correct verdicts {hit_ok}/{n}; numeric coverage {numeric}/{count}, stage + target {stage_ok}/{count}, correction direction {dir_ok}/{count}; absolute played-pitch error mean {:.3} cents, max {max_error} cents. Old peak-only display within ±25 cents of target on {old_peak_matches}/{count} voiced misses. No spurious numeric advice on {no_pitch}/8 silences; {good}/8 correct bend/release controls kept hits.",
        f64::from(total_error) / f64::from(numeric)
    );
}
