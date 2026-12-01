//! Whole-stream A/B of the frozen signal panel. Both runs monitor the same
//! pedals. Only the second run subscribes to the extra pre-chain stream.

use super::{BATCH, Case, Counts, Fixture, Gesture, PANEL, grade, performance};
use crate::backend::{
    capture::{AudioSetup, OfflineOutput},
    controls::RecordSource,
    offline::factory_preset,
};
use crate::shared::pedals::PedalInstance;
use crossbeam::channel::bounded;

struct Render {
    speaker: Vec<f32>,
    analyzer: Vec<i16>,
    recording: Vec<f32>,
    practice: Vec<f32>,
}

fn render(input: &[i16], pedals: Vec<PedalInstance>, on: bool) -> Render {
    let (tx, rx) = bounded(BATCH);
    let setup = AudioSetup::without_audio(tx);
    let mut output = OfflineOutput::new(&setup, pedals);
    setup.controls.set_analysis_dry(false); // player wants to see the processed tone
    setup.controls.set_record_source(Some(RecordSource::Guitar));
    setup.controls.practice_input.request(on);
    let mut take = Render {
        speaker: Vec::new(),
        analyzer: Vec::new(),
        recording: Vec::new(),
        practice: Vec::new(),
    };
    let mut frame = Vec::new();
    for block in input.chunks(BATCH) {
        for &s in block {
            setup.input_tx.try_send(s).unwrap();
        }
        take.speaker.extend_from_slice(output.render(block.len()));
        take.analyzer.extend(rx.try_iter());
        // The recorder queue carries paired frames; compare the recorded (processed) guitar.
        while let Some(frame) = setup.record_rx.pop() {
            take.recording.push(f32::from(frame.processed) / 32767.0);
        }
        assert!(!setup.controls.practice_input.drain(&mut frame));
        take.practice.extend_from_slice(&frame);
    }
    take
}

/// Explicitly check that enabling the coach did not bypass, replace, or
/// alter a *single* sample of the wet monitor or the wet analyzer stream.
fn routed_pair(input: &[i16], pedals: &[PedalInstance]) -> (Vec<f32>, Vec<f32>) {
    let previous = render(input, pedals.to_vec(), false);
    let split = render(input, pedals.to_vec(), true);
    assert!(previous.practice.is_empty());
    assert_eq!(previous.speaker.len(), input.len());
    assert_eq!(previous.analyzer.len(), input.len());
    assert!(
        previous
            .speaker
            .iter()
            .map(|s| s.to_bits())
            .eq(split.speaker.iter().map(|s| s.to_bits())),
        "monitor changed"
    );
    assert!(previous.analyzer == split.analyzer, "analyzer changed");
    assert_eq!(split.recording.len(), input.len());
    assert!(
        previous
            .recording
            .iter()
            .map(|s| s.to_bits())
            .eq(split.recording.iter().map(|s| s.to_bits())),
        "recorded guitar changed"
    );
    let raw: Vec<_> = input.iter().map(|&s| f32::from(s) / 32767.0).collect();
    assert!(
        split.practice == raw,
        "dry tap reordered, altered or dropped input"
    );
    if input.iter().any(|&s| s.abs_diff(0) > 500) {
        assert!(
            split
                .speaker
                .iter()
                .zip(&raw)
                .any(|(fx, di)| (fx - di).abs() > 0.001),
            "control: pedalboard must actually affect output"
        );
        assert_ne!(
            split.analyzer, input,
            "control: analyzer must still receive effects"
        );
    }
    (
        previous
            .analyzer
            .iter()
            .map(|&s| f32::from(s) / 32767.0)
            .collect(),
        split.practice,
    )
}

#[test]
fn practice_dry_tap_is_independent_of_monitor_and_analyzer() {
    let f = Fixture::new(Gesture::PreRelease, PANEL[0]);
    let source: Vec<_> = performance(&f, Case::Correct)
        .iter()
        .map(|s| (s * 32767.0) as i16)
        .collect();
    let (_, practice) = routed_pair(&source, &factory_preset("Blues Crunch").unwrap().pedals);
    assert_eq!(grade(&f, &practice, true), Some(true));
}

#[test]
#[ignore]
fn measure_practice_dry_routing() {
    let pedals = factory_preset("Blues Crunch").unwrap().pedals;
    let mut results = [[Counts::default(); 4]; 2];
    let mut frames = 0;
    for g in Gesture::ALL {
        for v in PANEL {
            let f = Fixture::new(g, v);
            for (col, c) in Case::ALL.into_iter().enumerate() {
                let pcm: Vec<_> = performance(&f, c)
                    .iter()
                    .map(|s| (s * 32767.0) as i16)
                    .collect();
                let (wet, di) = routed_pair(&pcm, &pedals);
                for (i, audio) in [&wet, &di].into_iter().enumerate() {
                    results[i][col].record(grade(&f, audio, true));
                }
                frames += pcm.len();
            }
        }
    }
    for (name, row) in ["previous/processed", "dedicated/dry"]
        .into_iter()
        .zip(results)
    {
        println!(
            "{name}: correct={} wrong-rejected={} omitted-rejected={} plain-accepted={} (count/total:ungraded)",
            row[0].cell(true),
            row[1].cell(false),
            row[2].cell(false),
            row[3].cell(true)
        );
    }
    println!(
        "OfflineOutput Blues Crunch: {frames} speaker and recorded guitar samples bit-identical, {frames} wet analyzer samples identical, {frames} input samples matched on the dry tap; 240 paired performances, 48 kHz, block {BATCH}. No threshold changes."
    );
}
