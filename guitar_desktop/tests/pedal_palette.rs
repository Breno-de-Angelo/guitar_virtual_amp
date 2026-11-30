//! Count real heap allocations on this test's audio thread, not allocations
//! by Cargo's test runner or by the simulated UI preparing its descriptions.

use guitar_core::backend::pedals::pedal::PedalChain;
use guitar_core::shared::pedals::{PedalDescription as D, PedalInstance};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

struct CountAlloc;
thread_local! { static ALLOCS: Cell<Option<usize>> = const { Cell::new(None) }; }

// SAFETY: every allocation and free is forwarded to the same system
// allocator with the original arguments. The counter is thread-local, has
// constant initialization and does not allocate. Only this test binary uses it.
unsafe impl GlobalAlloc for CountAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|n| {
            if let Some(count) = n.get() {
                n.set(Some(count + 1));
            }
        });
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
    }
}
#[global_allocator]
static ALLOCATOR: CountAlloc = CountAlloc;

#[test]
fn reinstalling_a_palette_pedal_clears_its_audio_state() {
    // Seed filters, LFO phase and tape history. Removing and re-adding the
    // stompbox must give exactly the same next note as a fresh board.
    for pedal in [
        D::Fuzz(Default::default()),
        D::EnvelopeFilter(Default::default()),
        D::HarmonicTremolo(Default::default()),
        D::TapeEcho(Default::default()),
    ] {
        let board = vec![PedalInstance::new(pedal)];
        let mut live = PedalChain::from_description(board.clone());
        let mut fresh = PedalChain::from_description(board.clone());
        let mut played: Vec<_> = (0..17931)
            .map(|i| ((i as f32 * 0.02).sin() * 12000.0) as i16)
            .collect();
        live.process_block(&mut played);
        live.apply_description(Vec::new());
        live.apply_description(board);
        let mut input = vec![0; 18000];
        input[..64].fill(10000);
        let mut expected = input.clone();
        fresh.process_block(&mut expected);
        live.process_block(&mut input);
        assert!(expected.iter().any(|&s| s != 0));
        assert_eq!(input, expected);
    }
}

#[test]
fn pedal_palette_audio_blocks_and_live_knob_edits_do_not_allocate() {
    let mut board: Vec<_> = [
        D::EnvelopeFilter(Default::default()),
        D::Fuzz(Default::default()),
        D::HarmonicTremolo(Default::default()),
        D::TapeEcho(Default::default()),
        // An untouched legacy delay must not be reconstructed either.
        D::Delay(Default::default()),
    ]
    .map(PedalInstance::new)
    .into();
    let mut chain = PedalChain::from_description(board.clone());
    let mut edits = Vec::new();
    for i in 0..4 {
        match &mut board[i].description {
            D::EnvelopeFilter(p) => p.sensitivity = 0.85,
            D::Fuzz(p) => p.bias = -0.7,
            D::HarmonicTremolo(p) => p.crossover_hz = 350.0,
            D::TapeEcho(p) => p.time_ms = 600.0,
            _ => unreachable!(),
        }
        edits.push(board.clone());
    }
    let signal = std::array::from_fn::<_, 128, _>(|i| if i % 32 < 16 { 8000 } else { -8000 });
    let render = |chain: &mut PedalChain| {
        for _ in 0..375 {
            let mut block = signal;
            chain.process_block(&mut block);
            std::hint::black_box(&block);
        }
    };
    // Positive control: rebuild four fresh boards from the same incoming
    // descriptions and play exactly the same four seconds of input.
    let rebuilds = edits.clone();
    ALLOCS.set(Some(0));
    for next in rebuilds {
        render(&mut PedalChain::from_description(next));
    }
    let fresh = ALLOCS.replace(None).unwrap();
    ALLOCS.set(Some(0));
    for next in edits {
        chain.apply_description(next);
        render(&mut chain);
    }
    let live = ALLOCS.replace(None).unwrap();
    println!("Heap allocations, 4 edits / 192000 samples: fresh boards {fresh}, in-place {live}");
    assert!(fresh >= 4);
    assert_eq!(live, 0);
}
