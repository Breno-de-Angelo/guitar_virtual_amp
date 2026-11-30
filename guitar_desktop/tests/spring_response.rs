//! Black-box measurements on mono, wet-only PedalChain output. No audio fixtures.

use guitar_core::{
    backend::pedals::pedal::PedalChain,
    shared::{
        config::GLOBAL_CONFIG,
        pedals::{PedalDescription as D, PedalInstance, ReverbParams, SpringReverbParams},
    },
};
use std::f64::consts::TAU;

const SR: f64 = GLOBAL_CONFIG.sample_rate as f64;
const BANDS: [f64; 2] = [375.0, 4_000.0];
const BURST_MS: usize = 8;

fn frames(ms: usize) -> usize {
    (ms as f64 * SR / 1_000.0).round() as usize
}

fn spring(decay_s: f32, drip: f32) -> D {
    D::SpringReverb(SpringReverbParams {
        decay_s,
        drip,
        tone: 0.8,
        mix: 1.0,
    })
}

fn room() -> D {
    D::Reverb(ReverbParams {
        room_size: 0.5,
        damping: 0.3,
        mix: 1.0,
    })
}

fn render(pedal: &D, hz: f64, capture_ms: usize) -> Vec<i16> {
    let mut pcm = vec![0_i16; frames(capture_ms)];
    let n = frames(BURST_MS);
    for (i, x) in pcm[..n].iter_mut().enumerate() {
        // Center both the Hann taper and carrier: the two dry energy centroids
        // coincide, even though the carriers complete different numbers of cycles.
        let t = i as f64 - (n - 1) as f64 / 2.0;
        let hann = 0.5 * (1.0 + (TAU * t / (n - 1) as f64).cos());
        *x = (12_000.0 * hann * (TAU * hz * t / SR).cos()).round() as i16;
    }
    let mut chain = PedalChain::from_description(vec![PedalInstance::new(pedal.clone())]);
    for block in pcm.chunks_mut(GLOBAL_CONFIG.period_size) {
        chain.process_block(block);
    }
    pcm
}

fn power(s: i16) -> f64 {
    f64::from(s).powi(2)
}

fn energy(samples: &[i16]) -> f64 {
    samples.iter().map(|&s| power(s)).sum()
}

#[test]
fn drip_increases_the_treble_lead_in_the_first_returns() {
    // Admit both 23/32 ms returns, but not a second lap of the short line:
    // treble dying out on later repeats must not masquerade as arriving early.
    const END_MS: usize = 45;
    println!(
        "Arrival: {SR} Hz mono, fresh wet-only chains, {BURST_MS} ms Hann bursts, 12000 PCM scale. \
         Energy centroids in [{BURST_MS}, {END_MS}) ms from note-on; lead = bass minus treble."
    );
    let lead = |pedal: D| {
        let [bass, treble] = BANDS.map(|hz| {
            let wet = render(&pedal, hz, END_MS);
            let start = frames(BURST_MS);
            let gate = &wet[start..];
            let e = energy(gate);
            assert!(e > 0.0, "{pedal:?}: silent first returns at {hz} Hz");
            let moment: f64 = gate
                .iter()
                .enumerate()
                .map(|(i, &s)| i as f64 * power(s))
                .sum();
            (start as f64 + moment / e) * 1_000.0 / SR
        });
        let lead_ms = bass - treble;
        println!(
            "{pedal:?}: {} Hz {bass:.3} ms, {} Hz {treble:.3} ms, lead {lead_ms:+.3} ms",
            BANDS[0], BANDS[1]
        );
        lead_ms
    };
    // Even a room's non-dispersive taps can interfere differently at each pitch.
    // Report it with the same gate; use the same tank at Drip=0 as the control.
    lead(room());
    let off = lead(spring(1.5, 0.0));
    let full = lead(spring(1.5, 1.0));
    assert!(full > 0.1, "expected a treble lead, got {full:+.3} ms");
    assert!(full - off > 0.1, "Drip=0 {off:+.3}, Drip=1 {full:+.3} ms");
}

const CAPTURE_MS: usize = 5_000;

fn decay_span_s(pedal: &D, hz: f64) -> f64 {
    let wet = render(pedal, hz, CAPTURE_MS);
    let tail = &wet[frames(BURST_MS)..]; // Count only output after note-off.
    let total = energy(tail);
    assert!(total > 0.0, "{pedal:?}: no tail at {hz} Hz");
    assert!(
        energy(&tail[tail.len() - frames(250)..]) < total * 1e-4,
        "{pedal:?}: {hz} Hz tail not settled at the end of the capture"
    );

    // Walk the Schroeder integral backwards: the last frame still above the
    // target is within one sample of the down-crossing. No peak/echo picking.
    let crossing_s = |drop_db: f64| {
        let target = total * 10_f64.powf(-drop_db / 10.0);
        let mut remaining = 0.0;
        let i = tail
            .iter()
            .rposition(|&s| {
                remaining += power(s);
                remaining >= target
            })
            .unwrap(); // 0 < target < total
        i as f64 / SR
    };
    let span = crossing_s(25.0) - crossing_s(5.0);
    let rt60 = 3.0 * span;
    println!("{pedal:?} @ {hz} Hz: 20 dB span {span:.3} s, estimated RT60 {rt60:.3} s");
    span
}

#[test]
fn decay_knob_lengthens_the_measured_wet_tail() {
    println!(
        "Decay: {SR} Hz mono, fresh wet-only chains, {BURST_MS} ms Hann bursts then silence to \
         {CAPTURE_MS} ms. Remaining energy relative to note-off: -5 to -25 dB; RT60 ≈ 3 × span."
    );
    let measure = |pedal: D| BANDS.map(|hz| decay_span_s(&pedal, hz));
    measure(room());
    let [short, _] = measure(spring(0.35, 0.7));
    let [long, _] = measure(spring(3.5, 0.7));
    // The treble can be loss-limited. Require a musically longer bass tail,
    // not equality between the feedback dial and a broadband RT60.
    assert!(
        long > 1.5 * short && long - short > 0.08,
        "bass 20 dB span: short {short:.3} s, long {long:.3} s"
    );
}
