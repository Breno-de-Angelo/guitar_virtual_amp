# First-run setup · agent/onboarding

Worktree: `onboarding`, branch `agent/onboarding`. In progress, 2026-11-30. No new dependencies or bundled recordings.

## Signal path checkpoint

- A test-tone request belongs to the installed output stream only. It is opt-in, 440 Hz, 500 ms with 50 ms smooth attack/release. The master can attenuate it, but not boost its contribution past 1/32 full scale (−30.1 dBFS peak). Mute stops the burst. A request cannot survive a rebuild. The analysis and recorder taps remain guitar/mix, not the speaker check.
- Each output stream now publishes non-consuming cumulative callback count, actual frames, work time, stream ID/rate, over-budget callbacks, empty-input-queue frames and CPAL output xrun/error counts. A UI frame can miss a concurrent publication and retry without blocking the callback. Missing guitar samples, a callback exceeding its budget and a driver-reported xrun are different indicators; zero driver reports is not proof of zero glitches.
- Isolated synthetic checks: 5/5 passed. Command from worktree root: `bin=$(mktemp ../onboarding-out/probe-test.XXXXXX); printf '#[path="%s/guitar_core/src/backend/capture/output_probe.rs"] mod probe;\n' "$PWD" | rustc -Awarnings --edition=2024 --test - -o "$bin" && "$bin"; rm -f "$bin"`. Tested at 44.1/48 kHz, 220 cycles, peak in [0.031, 0.03125] at 4× master, first/last 10 ms below 0.0035, zero after burst. Hardware not measured.
- Integration verification and UI evidence will be recorded here. Workspace builds use the shared Cargo gate. Snapshot outputs belong in `../onboarding-out/`, not git.
