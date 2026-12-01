//! Offline timing of `PedalChain::process_block`, not the whole audio callback.
//!
//! ```text
//! cargo run --release -p guitar_desktop --bin bench_pedal_chain
//! cargo run --release -p guitar_desktop --bin bench_pedal_chain -- --palette
//! ```
//!
//! With no arguments, measure empty, Amp and a fixed legacy 17-pedal chain
//! at 128 frames. Set `NAM_MODEL=/path/to/capture.nam` to also time cached
//! rebuilds, NAM alone and the legacy chain with NAM. `--palette` instead
//! measures empty, six individual default pedals and their chain at 64 and
//! 128 frames, plus the original room Reverb as a reference. These are benchmark block sizes, not device defaults.
//!
//! Each case starts with a fresh mono chain. Feed a repeating i16 square wave
//! (+8000 for 16 samples, -8000 for 16), warm up for 48,000 samples, then time
//! 240,000 samples including the input copy per block. Compare the mean (not
//! the worst case) with the time to play one block at 48 kHz.

#[path = "bench_pedal_chain/loop_station.rs"]
mod loop_station;

use std::time::Instant;

use guitar_core::backend::pedals::pedal::PedalChain;
use guitar_core::shared::config::GLOBAL_CONFIG;
use guitar_core::shared::pedals::{
    AmpParams, CabinetParams, ChorusParams, CompressorParams, DelayParams, DistortionParams,
    EnvelopeFilterParams, EqParams, FlangerParams, FuzzParams, HarmonicTremoloParams, LooperParams,
    LowPassParams, NamParams, NoiseGateParams, OctaverParams, PedalDescription, PedalInstance,
    PhaserParams, PitchShifterParams, ReverbParams, TapeEchoParams, TremoloParams, WahWahParams,
};

const WARMUP_SAMPLES: usize = 48_000;
const LEGACY_FRAMES: usize = 128;
/// The app's default buffer size (the loop-station benchmark measures at it).
const BLOCK_FRAMES: usize = LEGACY_FRAMES;
const MEASURED_SAMPLES: usize = 48_000 * 5;

fn legacy_chain() -> Vec<PedalInstance> {
    vec![
        PedalInstance::new(PedalDescription::NoiseGate(NoiseGateParams::default())),
        PedalInstance::new(PedalDescription::Compressor(CompressorParams::default())),
        PedalInstance::new(PedalDescription::Amp(AmpParams::default())),
        PedalInstance::new(PedalDescription::Distortion(DistortionParams::default())),
        PedalInstance::new(PedalDescription::WahWah(WahWahParams::default())),
        PedalInstance::new(PedalDescription::Eq(EqParams::default())),
        PedalInstance::new(PedalDescription::Octaver(OctaverParams::default())),
        PedalInstance::new(PedalDescription::PitchShift(PitchShifterParams::default())),
        PedalInstance::new(PedalDescription::Chorus(ChorusParams::default())),
        PedalInstance::new(PedalDescription::Flanger(FlangerParams::default())),
        PedalInstance::new(PedalDescription::Phaser(PhaserParams::default())),
        PedalInstance::new(PedalDescription::Tremolo(TremoloParams::default())),
        PedalInstance::new(PedalDescription::LowPass(LowPassParams::default())),
        PedalInstance::new(PedalDescription::Delay(DelayParams::default())),
        PedalInstance::new(PedalDescription::Reverb(ReverbParams::default())),
        PedalInstance::new(PedalDescription::Looper(LooperParams::default())),
        PedalInstance::new(PedalDescription::Cabinet(CabinetParams::default())),
    ]
}

fn bench(label: &str, description: Vec<PedalInstance>, frames: usize) {
    let mut chain = PedalChain::from_description(description);
    let signal: Vec<i16> = (0..frames)
        .map(|i| if (i / 16) % 2 == 0 { 8000 } else { -8000 })
        .collect();
    let mut block = signal.clone();
    let mut process = || {
        block.copy_from_slice(&signal);
        chain.process_block(&mut block);
        std::hint::black_box(block.as_slice());
    };
    for _ in 0..WARMUP_SAMPLES / frames {
        process();
    }
    let blocks = MEASURED_SAMPLES / frames;
    let start = Instant::now();
    for _ in 0..blocks {
        process();
    }
    let mean_us = start.elapsed().as_secs_f64() * 1_000_000.0 / blocks as f64;
    let per_sample_ns = mean_us * 1000.0 / frames as f64;
    let budget_us = frames as f64 * 1_000_000.0 / GLOBAL_CONFIG.sample_rate as f64;
    let headroom_pct = (1.0 - mean_us / budget_us) * 100.0;

    println!(
        "{label} ({frames} frames): mean {mean_us:.2} us/block (budget @ {} Hz: {budget_us:.0} us/block), {per_sample_ns:.1} ns/sample -> {headroom_pct:.1}% headroom",
        GLOBAL_CONFIG.sample_rate
    );
}

fn bench_palette() {
    let pedals = [
        PedalDescription::Fuzz(FuzzParams::default()),
        PedalDescription::EnvelopeFilter(EnvelopeFilterParams::default()),
        PedalDescription::HarmonicTremolo(HarmonicTremoloParams::default()),
        PedalDescription::TapeEcho(TapeEchoParams::default()),
        PedalDescription::SpringReverb(Default::default()),
        PedalDescription::ParametricEq(Default::default()),
    ]
    .map(PedalInstance::new);
    for frames in [64, 128] {
        bench("empty chain", Vec::new(), frames);
        for pedal in &pedals {
            bench(pedal.description.name(), vec![pedal.clone()], frames);
        }
        bench("palette chain (6 pedals)", pedals.to_vec(), frames);
        bench(
            "Room Reverb (reference)",
            vec![PedalDescription::Reverb(Default::default()).into()],
            frames,
        );
    }
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    if let Some(arg) = args.next() {
        if arg == "--palette" && args.next().is_none() {
            return bench_palette();
        }
        eprintln!("usage: bench_pedal_chain [--palette]");
        std::process::exit(2);
    }

    bench("empty chain", Vec::new(), LEGACY_FRAMES);
    bench(
        "single Amp",
        vec![PedalInstance::new(PedalDescription::Amp(
            AmpParams::default(),
        ))],
        LEGACY_FRAMES,
    );
    bench("legacy chain (17 pedals)", legacy_chain(), LEGACY_FRAMES);
    loop_station::bench();
    loop_station::audit_recording_tap();
    if std::env::var_os("GVA_BENCH_TAKES").is_some() {
        loop_station::measure_reamp().expect("offline take benchmark");
    }

    if let Ok(path) = std::env::var("NAM_MODEL") {
        match guitar_core::backend::pedals::nam::preload(&path) {
            Ok(info) => println!(
                "NAM model: {:?} ({}, {} Hz)",
                info.name, info.architecture, info.sample_rate
            ),
            Err(e) => {
                eprintln!("NAM_MODEL could not be loaded: {e}");
                return;
            }
        }
        let nam_chain = vec![PedalInstance::new(PedalDescription::Nam(NamParams {
            model_path: Some(path),
            ..Default::default()
        }))];

        let start = Instant::now();
        let rebuilds = 20;
        for _ in 0..rebuilds {
            std::hint::black_box(PedalChain::from_description(nam_chain.clone()));
        }
        println!(
            "NAM pedal rebuild from cache: {:.2} ms",
            start.elapsed().as_secs_f64() * 1000.0 / rebuilds as f64
        );

        bench("single NAM Model", nam_chain.clone(), LEGACY_FRAMES);
        let mut with_nam = legacy_chain();
        with_nam.extend(nam_chain);
        bench("legacy chain + NAM Model", with_nam, LEGACY_FRAMES);
    }
}
