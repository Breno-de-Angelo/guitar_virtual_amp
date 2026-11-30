//! Additional hot-path checks for a *running* looper (the stock full-chain
//! benchmark has an idle one). Count actual allocations only on this thread,
//! excluding UI preparation, the WAV writer and background storage retirement.
use super::{BLOCK_FRAMES, MEASURED_SAMPLES, WARMUP_SAMPLES};
use guitar_core::backend::pedals::pedal::PedalChain;
use guitar_core::shared::pedals::{
    DelayParams, LooperCommand as Cmd, LooperParams, PedalDescription, PedalInstance,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    time::Instant,
};

#[derive(Clone, Copy, Default)]
struct Counts {
    alloc: usize,
    free: usize,
}
thread_local! { static COUNTS: Cell<Option<Counts>> = const { Cell::new(None) }; }
struct Meter;

fn count(alloc: bool) {
    COUNTS.with(|slot| {
        if let Some(mut n) = slot.get() {
            if alloc {
                n.alloc += 1;
            } else {
                n.free += 1;
            }
            slot.set(Some(n));
        }
    });
}

// SAFETY: the adapter forwards the original pointer/layout/size unchanged to
// System. The const TLS counter uses no allocation, formatting, or lock.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count(true);
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        count(true);
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        count(false);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        count(true);
        unsafe { System.realloc(p, l, n) }
    }
}
#[global_allocator]
static METER: Meter = Meter;

fn measured(f: impl FnOnce()) -> Counts {
    COUNTS.set(Some(Counts::default()));
    f();
    COUNTS.replace(None).unwrap()
}

pub(super) fn audit_recording_tap() {
    use guitar_core::backend::capture::{AudioSetup, OfflineOutput};
    use guitar_core::backend::controls::RecordSource;
    let (analysis, _rx) = crossbeam::channel::bounded(32);
    let setup = AudioSetup::without_audio(analysis);
    let mut p = LooperParams {
        max_loop_seconds: 1.0,
        ..Default::default()
    };
    let board = |p: &LooperParams| {
        vec![
            PedalInstance::new(PedalDescription::Amp(Default::default())),
            PedalInstance::new(PedalDescription::Looper(p.clone())),
        ]
    };
    let mut output = OfflineOutput::new(&setup, board(&p));
    setup.controls.reclaim_board_updates();
    setup.controls.set_record_source(Some(RecordSource::Guitar));
    setup.controls.set_analysis_dry(false);
    let mut round = || {
        for x in 0..BLOCK_FRAMES {
            setup.input_tx.try_send(100 + x as i16).unwrap();
        }
        output.render(BLOCK_FRAMES);
        // Stand in for the WAV writer. Read exactly one paired value for
        // every post-trim source frame, even with analysis set to processed.
        for x in 0..BLOCK_FRAMES {
            assert_eq!(setup.record_rx.pop().unwrap().dry, 100 + x as i16);
        }
    };
    round(); // reserve the offscreen speaker buffer, like CPAL's output slice
    for cmd in [Cmd::Record, Cmd::Play, Cmd::Overdub, Cmd::Play] {
        p.press_transport(cmd).unwrap();
        setup.controls.reclaim_board_updates();
        setup.pedal_tx.try_send(board(&p)).unwrap();
        let count = measured(&mut round);
        assert_eq!(
            (count.alloc, count.free),
            (0, 0),
            "hot-path heap activity on {cmd:?}"
        );
    }
    assert_eq!(p.session.as_ref().unwrap().status().layers, 2);
    let counts = measured(|| {
        for _ in 0..48_000 / BLOCK_FRAMES {
            round();
        }
    });
    assert_eq!((counts.alloc, counts.free), (0, 0));
    let rate = p.timing.0;
    let old = p.current_session().unwrap().clone();
    setup
        .metronome_bpm
        .store(137.0_f32.to_bits(), std::sync::atomic::Ordering::Relaxed);
    setup
        .metronome_running
        .store(true, std::sync::atomic::Ordering::Relaxed);
    round(); // downbeat 0 passed; arm inside the bar, using a larger bank
    p.bars = 1;
    p.next_bar = true;
    p.timing = (rate, 137.0, 4);
    p.press_transport(Cmd::Record).unwrap();
    setup.controls.reclaim_board_updates();
    setup.pedal_tx.try_send(board(&p)).unwrap();
    let counts = measured(|| {
        for _ in 0..658 {
            round();
        }
    });
    assert_eq!((counts.alloc, counts.free), (0, 0));
    let current = p.current_session().unwrap();
    assert_ne!(current, &old);
    assert_eq!(current.status().command, Cmd::Record);
    println!("Next-bar arm and sample-aligned bank swap inside a callback: 0 allocations, 0 frees");
    println!(
        "48,000 paired DI/processed frames through OfflineOutput: 0 allocations, 0 frees after warmup"
    );
}

/// Optional disk-inclusive throughput measurement; only writes original
/// synthesized PCM in an exclusively created temporary directory.
pub(super) fn measure_reamp() -> Result<(), Box<dyn std::error::Error>> {
    use guitar_core::backend::{offline, recorder};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};
    let dir = std::env::temp_dir().join(format!(
        "gva-reamp-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    fs::create_dir(&dir)?;
    let dry = dir.join("fixture.wav");
    let rate = 48_000;
    let seconds = 30;
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&dry, spec)?;
    for i in 0..rate * seconds {
        writer.write_sample(
            ((i as f64 * std::f64::consts::TAU * 110.0 / f64::from(rate)).sin() * 6000.0) as i16,
        )?;
    }
    writer.finalize()?;
    let preset = offline::factory_preset("Blues Crunch").ok_or("missing factory preset")?;
    let start = Instant::now();
    let path = recorder::reamp_take(&dry, preset.pedals, &dir, |_| true)?.ok_or("cancelled")?;
    let elapsed = start.elapsed().as_secs_f64();
    let wav = hound::WavReader::open(&path)?;
    assert_eq!((wav.spec(), wav.duration()), (spec, rate * seconds));
    drop(wav);
    println!(
        "30 s DI → Blues Crunch, including WAV I/O: {:.1} ms, {:.1}x realtime ({} frames)",
        elapsed * 1000.0,
        f64::from(seconds) / elapsed,
        rate * seconds
    );
    fs::remove_file(path)?;
    fs::remove_file(dry)?;
    fs::remove_dir(dir)?;
    Ok(())
}

pub(super) fn bench() {
    let mut p = LooperParams {
        max_loop_seconds: 2.0,
        ..Default::default()
    };
    // A delay elsewhere on the board would allocate and restart its tail if
    // the whole chain were still rebuilt on each layer/transport change.
    let board = |p: &LooperParams| {
        vec![
            PedalInstance::new(PedalDescription::Delay(DelayParams::default())),
            PedalInstance::new(PedalDescription::Looper(p.clone())),
        ]
    };
    let mut chain = PedalChain::from_live_description(board(&p));
    let mut messages = 0;
    let mut deliver = |chain: &mut PedalChain, p: &LooperParams| {
        let mut msg = board(p); // made by the UI, outside the measured section
        let n = measured(|| chain.exchange_description(&mut msg));
        assert_eq!(
            (n.alloc, n.free),
            (0, 0),
            "heap activity on a looper-only edit"
        );
        messages += 1;
        // The app sends this allocation back to the UI for disposal.
    };
    let signal =
        std::array::from_fn::<_, BLOCK_FRAMES, _>(|i| if (i / 16) % 2 == 0 { 3000 } else { -3000 });
    let mut block = signal;
    let mut render = |chain: &mut PedalChain, blocks: usize| {
        let n = measured(|| {
            for _ in 0..blocks {
                block.copy_from_slice(&signal);
                chain.process_block(&mut block);
                std::hint::black_box(&block);
            }
        });
        assert_eq!(
            (n.alloc, n.free),
            (0, 0),
            "heap activity during sample processing"
        );
    };
    p.set_transport(Cmd::Record);
    p.arm_take(48_000, 120.0, 4).unwrap();
    deliver(&mut chain, &p);
    render(&mut chain, WARMUP_SAMPLES / BLOCK_FRAMES);
    p.set_transport(Cmd::Play);
    deliver(&mut chain, &p);
    for _ in 0..3 {
        p.set_transport(Cmd::Overdub);
        deliver(&mut chain, &p);
        render(&mut chain, WARMUP_SAMPLES / BLOCK_FRAMES);
        p.set_transport(Cmd::Play);
        deliver(&mut chain, &p);
    }
    assert_eq!(p.session.as_ref().unwrap().status().layers, 4);
    p.undo();
    deliver(&mut chain, &p);
    p.redo();
    deliver(&mut chain, &p);
    p.half_speed = true;
    p.reverse = true;
    p.levels[2] = 0.7;
    deliver(&mut chain, &p);
    render(&mut chain, WARMUP_SAMPLES / BLOCK_FRAMES);
    let start = Instant::now();
    render(&mut chain, MEASURED_SAMPLES / BLOCK_FRAMES);
    let ns = start.elapsed().as_nanos() as f64 / MEASURED_SAMPLES as f64;
    println!(
        "delay + 4-layer reverse half-speed loop: {ns:.1} ns/sample ({:.1}% headroom)",
        100.0 * (1.0 - ns / (1e9 / 48_000.0))
    );
    p.set_transport(Cmd::Clear);
    deliver(&mut chain, &p);
    assert_eq!(p.session.as_ref().unwrap().status().layers, 0);
    println!(
        "record/play/overdub/undo/redo/levels/clear: {messages} edits; both edits and sample processing: 0 allocations, 0 frees"
    );
}
