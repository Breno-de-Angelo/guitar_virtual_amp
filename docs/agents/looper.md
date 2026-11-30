# Looper / DI recording handoff

Branch: `agent/looper`; base: `319ac4c74f`. Work is local; no external data or models are needed.

## Baseline

At 18:07 BRT I ran five consecutive executions of the seeded release `bench_pedal_chain` (`for i in 1 2 3 4 5; do target/release/build/guitar_desktop/f26c6a7c4e0617ed/out/bench_pedal_chain; done`). Medians: empty chain 0.0, single Amp 23.1, full 17-pedal chain with idle Looper 206.3 ns/frame, against a 20,833.3 ns/frame budget at 48 kHz. This measures the DSP, not a device callback. Raw runs: `../looper-out/baseline-bench.txt`.

The original looper writes one saturating mix into a growing Vec, has no layer history, seam envelope, or export. Settings lists WAVs but cannot play/re-amp them. Planned verification: exact PCM fixtures for capture, render, layer edits, transport, seams and WAV export; the release workspace suite; EN/PT × light/dark × wide/phone snapshots of both surfaces.
