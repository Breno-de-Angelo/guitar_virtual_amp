# Looper / DI recording handoff

Branch: `agent/looper`; base: `319ac4c74f`. Work is local; no external data or models are needed.

## Baseline

At 18:07 BRT I ran five consecutive executions of the seeded release `bench_pedal_chain` (`for i in 1 2 3 4 5; do target/release/build/guitar_desktop/f26c6a7c4e0617ed/out/bench_pedal_chain; done`). Medians: empty chain 0.0, single Amp 23.1, full 17-pedal chain with idle Looper 206.3 ns/frame, against a 20,833.3 ns/frame budget at 48 kHz. This measures the DSP, not a device callback. Raw runs: `../looper-out/baseline-bench.txt`.

The original looper writes one saturating mix into a growing Vec, has no layer history, seam envelope, or export. Settings lists WAVs but cannot play/re-amp them.

## Implementation checkpoint (19:17 BRT)

- Four-layer engine with independent fades/mix, undo and redo, normal/half/reverse playback, free or 1/2/4-bar first take, and worker-side PCM16/24 export. Each live session retains its playhead through chain reorders. The offline chain has no access to that session.
- Guitar takes now consist of `di.wav` and `processed.wav` inside `<name>.gvatake`; old standalone recordings and Mix WAVs still work. Settings > Recordings supports auditioning either stem, rendering a new WAV through the current board, progress/cancel, rename, confirmed delete and opening the folder. Both recording taps use a single four-byte queue entry per frame.
- Integrated release workspace check passed (`cargo check --release --locked --offline --workspace --exclude guitar_android`). Cargo environment: `CARGO_BUILD_JOBS=6`, `PKG_CONFIG_PATH=$HOME/.local/alsa-dev/usr/lib/x86_64-linux-gnu/pkgconfig`.

## Live controls and verification checkpoint (19:40 BRT)

Add Looper on Pedals. Record starts a free take, or a fixed 1/2/4 bars at the current metronome tempo and meter. Recording begins when pressed, not at a future downbeat. Finish or `L` closes a free take; a fixed take punches out by itself. Overdub and Finish add one independently mixed layer per punch. Undo/Redo walk the layer stack; each layer also has a non-destructive on/off checkbox and volume. New loop and Clear require confirmation on a populated pedal. Export WAV writes one pass to Settings > Recordings, excluding the live guitar. Half-speed doubles the exported duration. PCM24 keeps fractional gain/interpolation/fade values; the source guitar is still PCM16. Export depth is an app preference, while layer gains/mutes, directions and first-take length are preset parameters. Unsaved loop audio is session-only: export to keep it.

The callback checks out a preallocated session on demand. Pressing Record prepares only the needed capacity on the UI thread (48 kHz: 3.07 MB for one 4/4 bar at 120 BPM; 46.08 MB for the default 30 s; 92.16 MB at the absolute 60 s limit). No bank is allocated for browsing presets or an unarmed live pedal. Layer slots are reused by changing the recorded span, not by clearing all their samples. Worker-side WAV export checks a generation counter before publishing. Unchanged neighboring effects no longer restart on transport edits.

Current release verification: `cargo test --release --locked --offline --workspace --exclude guitar_android looper` (20 passed), same command with `recorder` (16 passed), and `cargo build --release --locked --offline --workspace --exclude guitar_android` passed. The bipolar fixture (1,000 frames at 10 kHz) measured a 60,000-count raw wrap, 0 after the 4 ms edge ramps, at most 750 counts per adjacent edge sample, and unchanged period. The re-amp equality fixture compared all 789 PCM samples across block boundaries at 44.1 kHz; max error 0. More final measurements below.
