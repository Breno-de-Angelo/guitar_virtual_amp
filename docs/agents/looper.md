# Looper / DI recording handoff

Branch: `agent/looper`; base: `319ac4c74f`. Work is local; no external data or models are needed.

## Baseline

At 18:07 BRT I ran five consecutive executions of the seeded release `bench_pedal_chain` (`for i in 1 2 3 4 5; do target/release/build/guitar_desktop/f26c6a7c4e0617ed/out/bench_pedal_chain; done`). Medians: empty chain 0.0, single Amp 23.1, full 17-pedal chain with idle Looper 206.3 ns/frame, against a 20,833.3 ns/frame budget at 48 kHz. This measures the DSP, not a device callback. Raw runs: `../looper-out/baseline-bench.txt`.

The original looper writes one saturating mix into a growing Vec, has no layer history, seam envelope, or export. Settings lists WAVs but cannot play/re-amp them.

## Implementation checkpoint (19:17 BRT)

- Four-layer engine with independent fades/mix, undo and redo, normal/half/reverse playback, free or 1/2/4-bar first take, and worker-side PCM16/24 export. Each live session retains its playhead through chain reorders. The offline chain has no access to that session.
- Guitar takes now consist of `di.wav` and `processed.wav` inside `<name>.gvatake`; old standalone recordings and Mix WAVs still work. Settings > Recordings supports auditioning either stem, rendering a new WAV through the current board, progress/cancel, rename, confirmed delete and opening the folder. Both recording taps use a single four-byte queue entry per frame.
- Integrated release workspace check passed (`cargo check --release --locked --offline --workspace --exclude guitar_android`). Behavioral tests and offscreen UI measurements to follow. Cargo environment: `CARGO_BUILD_JOBS=6`, `PKG_CONFIG_PATH=$HOME/.local/alsa-dev/usr/lib/x86_64-linux-gnu/pkgconfig`.
