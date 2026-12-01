//! Black-box EQ gain measurements on the mono i16 chain, without audio fixtures.

use guitar_core::{
    backend::pedals::pedal::PedalChain,
    shared::{
        config::GLOBAL_CONFIG,
        pedals::{
            EqBandParams, EqParams, ParametricEqParams, PedalDescription as D, PedalInstance,
        },
    },
};
use std::f64::consts::TAU;

const SR: usize = 48_000;
const SETTLE: usize = SR / 2; // Over 15 decay time constants for the 40 Hz, Q=8 cut.
const DB_TOL: f64 = 0.25; // About 3% in RMS, comfortably above i16 rounding at these levels.

fn band(frequency_hz: f32, gain_db: f32, q: f32) -> EqBandParams {
    EqBandParams {
        frequency_hz,
        gain_db,
        q,
    }
}

fn sine(hz: u16) -> Vec<i16> {
    assert_eq!(GLOBAL_CONFIG.sample_rate, SR as f32);
    let step = TAU * f64::from(hz) / SR as f64;
    // One second after warmup: integer-Hz probes complete whole cycles regardless of phase.
    (0..SETTLE + SR)
        .map(|i| (2_000.0 * (i as f64 * step).sin()).round() as i16)
        .collect()
}

fn rms(samples: &[i16]) -> f64 {
    let energy: f64 = samples.iter().map(|&s| f64::from(s).powi(2)).sum();
    (energy / samples.len() as f64).sqrt()
}

fn measured_db(pedal: &D, dry: &[i16]) -> f64 {
    let mut chain = PedalChain::from_description(vec![PedalInstance::new(pedal.clone())]);
    let mut wet = dry.to_vec();
    for block in wet.chunks_mut(GLOBAL_CONFIG.period_size) {
        chain.process_block(block);
    }
    assert!(
        wet.iter().all(|&s| s != i16::MIN && s != i16::MAX),
        "{pedal:?} hit an i16 rail"
    );
    20.0 * (rms(&wet[SETTLE..]) / rms(&dry[SETTLE..])).log10()
}

#[test]
fn narrow_cut_and_presence_boost_against_fixed_mid_and_flat() {
    let parametric = |cut, boost| {
        D::ParametricEq(ParametricEqParams {
            bands: [band(320.0, cut, 4.0), band(2_400.0, boost, 1.0)],
        })
    };
    let flat = parametric(0.0, 0.0);
    let shaped = parametric(-9.0, 5.0);
    let fixed = D::Eq(EqParams {
        mid_gain_db: -9.0,
        ..EqParams::default()
    });

    // Hz, fixed dB, shaped dB (rounded). With unity shelves the fixed column is
    // just the 1 kHz/Q=0.7 RBJ bell, e.g. -2.00 dB at 320 Hz and -6.22 dB at 640 Hz.
    for (hz, want_fixed, want_shaped) in [
        (160, -1.0, 0.0),
        (320, -2.0, -9.0),
        (640, -6.0, 0.0),
        (1_000, -9.0, 1.0),
        (2_400, -3.0, 5.0),
    ] {
        let dry = sine(hz);
        let [neutral, mid, peq] = [&flat, &fixed, &shaped].map(|pedal| measured_db(pedal, &dry));
        println!("{hz:5} Hz: flat {neutral:+.3} dB, fixed {mid:+.3} dB, parametric {peq:+.3} dB");
        assert!(neutral.abs() <= DB_TOL, "{hz} Hz: flat {neutral:.3} dB");
        assert!(
            (mid - want_fixed).abs() <= 1.0,
            "{hz} Hz: fixed {mid:.3} dB, expected {want_fixed} ±1 dB"
        );
        assert!(
            (peq - want_shaped).abs() <= 1.0,
            "{hz} Hz: shaped {peq:.3} dB, expected {want_shaped} ±1 dB"
        );
    }
}

fn check_curve(hz: u16, bands: [EqBandParams; 2]) -> f64 {
    let params = ParametricEqParams { bands };
    let shown = f64::from(params.response_db(f32::from(hz)));
    let pedal = D::ParametricEq(params);
    let audio = measured_db(&pedal, &sine(hz));
    let error = audio - shown;
    println!("{hz:5} Hz: display {shown:+.3} dB, audio {audio:+.3} dB, error {error:+.3} dB");
    assert!(
        error.abs() <= DB_TOL,
        "{pedal:?} @ {hz} Hz: display {shown}, audio {audio} dB"
    );
    audio
}

#[test]
fn displayed_response_tracks_audio_at_limits_and_through_band_overlap() {
    println!("Control limits: 40 Hz -12 dB Q=8, 10000 Hz +12 dB Q=0.35");
    let edges = |hz| check_curve(hz, [band(40.0, -12.0, 8.0), band(10_000.0, 12.0, 0.35)]);
    let [low, .., high] = [40, 42, 47, 113, 503, 2_309, 7_919, 10_000].map(edges);
    assert!((low + 12.0).abs() <= DB_TOL, "low center {low:.3} dB");
    assert!((high - 12.0).abs() <= DB_TOL, "high center {high:.3} dB");

    println!("Overlapping bells: both at 5713 Hz, +9 dB Q=0.75 and +7 dB Q=3");
    let overlap = |hz| check_curve(hz, [band(5_713.0, 9.0, 0.75), band(5_713.0, 7.0, 3.0)]);
    for hz in [41, 787, 3_049, 4_967, 6_299, 8_011, 9_991] {
        overlap(hz);
    }
    // At their shared center the sum must exceed either knob's +12 dB limit.
    let peak = overlap(5_713);
    assert!((peak - 16.0).abs() <= DB_TOL, "summed center {peak:.3} dB");
}
