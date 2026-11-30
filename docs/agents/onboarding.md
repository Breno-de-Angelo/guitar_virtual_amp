# First-run setup · agent/onboarding

Worktree: `onboarding`, branch `agent/onboarding`. In progress, 2026-11-30. No new dependencies or bundled recordings.

## Signal path checkpoint

- A test-tone request belongs to the installed output stream only. It is opt-in, 440 Hz, 500 ms with 50 ms smooth attack/release. The master can attenuate it, but not boost its contribution past 1/32 full scale (−30.1 dBFS peak). Mute stops the burst. A request cannot survive a rebuild. The analysis and recorder taps remain guitar/mix, not the speaker check.
- Each output stream now publishes non-consuming cumulative callback count, actual frames, work time, stream ID/rate, over-budget callbacks, empty-input-queue frames and CPAL output xrun/error counts. A UI frame can miss a concurrent publication and retry without blocking the callback. Missing guitar samples, a callback exceeding its budget and a driver-reported xrun are different indicators; zero driver reports is not proof of zero glitches.
- Isolated synthetic checks: 5/5 passed. Command from worktree root: `bin=$(mktemp ../onboarding-out/probe-test.XXXXXX); printf '#[path="%s/guitar_core/src/backend/capture/output_probe.rs"] mod probe;\n' "$PWD" | rustc -Awarnings --edition=2024 --test - -o "$bin" && "$bin"; rm -f "$bin"`. Tested at 44.1/48 kHz, 220 cycles, peak in [0.031, 0.03125] at 4× master, first/last 10 ms below 0.0035, zero after burst. Hardware not measured.
- Integration verification and UI evidence will be recorded here. Workspace builds use the shared Cargo gate. Snapshot outputs belong in `../onboarding-out/`, not git.

## Buffer and tone checkpoints

- Candidate requests: 64, 128, 256, 512 and 1024 frames. The worker rebuilds without persisting trials. Ignore the first 500 ms; require at least 1.2 s of continuous delivered audio and 12 callbacks. Pick the shortest observed output period among tests at ≤80% weighted callback load with no reported xruns, over-budget callbacks, missing input frames or other output errors. A clamped request is not a latency win. Re-open and validate on Apply; on rejection restore the previous request, not an arbitrary fallback. Retry/enumeration and stream destruction/reopening run off the UI thread.
- Synthetic 48 kHz case: a reported xrun disqualifies the nominal 64. Both 128 and 256 actually deliver 256-frame blocks (240 callbacks, 5.333 ms). Recommend the matching 256 request rather than claiming 128-frame latency. Reproduce with `cargo test --release --workspace --exclude guitar_android onboarding::buffer`.
- A is the exact live board; B sends only an audition chain. Use is explicit and goes through the normal factory preset loader. The optional My Guitar widget reuses the calibrated DI recorder/worker (record-only here; file import remains in Transcribe). Leaving cancels a take/job. No models or audio added.
- Synthetic protocol: `cargo test --release --workspace --exclude guitar_android live_ab_changes_a_synthetic_pluck_without_audio_devices -- --nocapture` (110 Hz + 0.35× third harmonic, decaying 250 ms + 250 ms silence, normalized by the offline renderer to −20 dBFS). Isolated test harness RMS difference from dry, full scale: Pop Clean .0443, Blues Crunch .1518, Rock Lead .2352, Clean Jazz .0197, Acoustic Simulation .0198. Clean Jazz is the bass-friendly alternative; it is not billed as a dedicated bass model.
