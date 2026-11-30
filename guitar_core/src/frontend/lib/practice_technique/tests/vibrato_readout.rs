//! A separate panel for the continuous quantities shown to the player, not
//! just the pass/fail verdict. Rates include off-grid points on purpose.
use super::*;

fn readout(
    root: u8,
    motion: impl Fn(f64) -> f64,
    level: impl Fn(f64) -> f64,
    bright: bool,
) -> Option<(bool, VibratoReading)> {
    let mut s = score(vec![beat(
        0,
        vec![TabNote {
            vibrato: true,
            ..note(0)
        }],
    )]);
    s.tracks[0].tuning[0] = root;
    s.initial_tempo = 70.0;
    let pcm = tone(
        1.18,
        |t| 100.0 * (f64::from(root) - f64::from(ROOT)) + motion(t),
        level,
        bright,
    );
    let mut session = session(&s, true);
    play(&mut session, &pcm, 1.0);
    session
        .techniques
        .last()
        .and_then(|s| Some((s.hit, s.vibrato?)))
}

#[test]
fn practice_vibrato_names_the_correction_and_withholds_unreliable_numbers() {
    for (hz, depth, offset, cue) in [
        (5.75, 32.0, 0.0, VibratoCue::InRange),
        (3.0, 32.0, 0.0, VibratoCue::Faster),
        (9.0, 32.0, 0.0, VibratoCue::Slower),
        (6.0, 12.0, 0.0, VibratoCue::Wider),
        (6.0, 32.0, 100.0, VibratoCue::Center),
    ] {
        let (hit, v) = readout(
            56,
            |t| offset + depth * (TAU * hz * t + 0.21).sin(),
            |_| 0.14,
            true,
        )
        .unwrap();
        assert_eq!(hit, cue == VibratoCue::InRange);
        assert_eq!(v.cue, cue, "{hz} Hz, {depth} cents");
        let (rate, measured) = v.motion.expect("credible periodic motion");
        assert!(
            (rate - hz).abs() <= 0.26 && (measured - depth).abs() < 4.0,
            "{v:?}"
        );
    }
    // Silence, an unmodulated pitch, loudness modulation, and a single slow
    // pitch ramp do not justify diagnosing a rate or a depth.
    for (shape, level) in [(0, 0.0), (0, 0.13), (1, 0.13), (2, 0.13)] {
        let (hit, v) = readout(
            56,
            |t| if shape == 2 { 65.0 * t } else { 0.0 },
            |t| {
                level
                    * (if shape == 1 {
                        1.0 + 0.55 * (TAU * 6.0 * t).sin()
                    } else {
                        1.0
                    })
            },
            true,
        )
        .unwrap();
        assert!(
            !hit && v.cue == VibratoCue::Unclear && v.motion.is_none(),
            "{shape}, {level}: {v:?}"
        );
    }
}

#[test]
#[ignore]
fn measure_practice_vibrato_readout() {
    // 5 rates x 2 depths x 4 registers x 2 timbres. Ground truth, phases
    // and conditions fixed before running. No thresholds fitted here.
    let (mut n, mut read, mut cue_right, mut judged_right) = (0, 0, 0, 0);
    let (mut rate_sum, mut depth_sum, mut rate_max, mut depth_max) = (0.0, 0.0, 0.0_f64, 0.0_f64);
    for root in [45u8, 52, 59, 66] {
        for (bright, phase) in [(false, 0.41), (true, 1.17)] {
            for hz in [3.15, 4.65, 6.35, 7.40, 9.35] {
                for depth in [12.0, 34.0] {
                    let want = if hz < 4.0 {
                        VibratoCue::Faster
                    } else if hz > 8.0 {
                        VibratoCue::Slower
                    } else if depth < 19.0 {
                        VibratoCue::Wider
                    } else {
                        VibratoCue::InRange
                    };
                    n += 1;
                    if let Some((hit, v)) = readout(
                        root,
                        |t| depth * (TAU * hz * t + phase).sin(),
                        |_| 0.14,
                        bright,
                    ) {
                        cue_right += u32::from(v.cue == want);
                        judged_right += u32::from(hit == (want == VibratoCue::InRange));
                        if let Some((r, d)) = v.motion {
                            read += 1;
                            let er = (r - hz).abs();
                            let ed = (d - depth).abs();
                            rate_sum += er;
                            depth_sum += ed;
                            rate_max = rate_max.max(er);
                            depth_max = depth_max.max(ed);
                        }
                    }
                }
            }
        }
    }
    let mut controls = 0;
    let mut spurious = 0;
    for root in [45, 52, 59, 66] {
        for mode in 0..4 {
            controls += 1;
            let (_, v) = readout(
                root,
                |t| if mode == 3 { 62.0 * t } else { 0.0 },
                |t| match mode {
                    0 => 0.0,
                    2 => 0.14 * (1.0 + 0.55 * (TAU * 6.0 * t).sin()),
                    _ => 0.14,
                },
                true,
            )
            .expect("control graded");
            spurious += u32::from(v.motion.is_some());
        }
    }
    println!(
        "Vibrato readout: numeric coverage {read}/{n}; correct coaching cue {cue_right}/{n}; correct hit/miss {judged_right}/{n}. Among readings: Hz MAE {:.3}, max {:.3}; depth MAE {:.3} cents, max {:.3}. Unwarranted numeric readouts {spurious}/{controls} (silence, steady, tremolo, linear drift).",
        rate_sum / f64::from(read),
        rate_max,
        depth_sum / f64::from(read),
        depth_max
    );
    println!(
        "48 kHz, BPM 70, 600-sample batches, 50 ms tolerance; phase-integrated tones with known excursion, two timbres and four frets. Previously the UI reported no rates, depths or specific corrections."
    );
}
