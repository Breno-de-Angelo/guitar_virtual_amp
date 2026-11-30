# Practice beyond lead guitar — `agent/bassdrums`

Work in progress as of 18:16 BRT. No dependencies or external data. Do not push.

- `frontend/lib/practice_bass.rs`: pitch-dependent 50–200 ms windows (open E1 ≈194 ms), clipped to the next onset. Tests compare the legacy guitar scorer and the bass scorer on exactly the same samples, frets 0–12 on E/A/D/G with clean and distorted timbres. The opt-in mode rejects octave substitutes instead of forgiving them. Non-percussion GM bass programs 32–39 identify the tracks.
- `frontend/lib/practice_drums.rs`: grouped GM targets, broadband/high-band attack detection, latency-corrected mic input and keyboard taps, one-to-one timing windows and signed milliseconds per hit. Simultaneous kick/snare/hat/other lanes are *expected* kit parts, not a timbre classification. Shares existing marks, accuracy, run history and loop accounting. The legacy pitch path still skips percussion.
- Both engines hang off small hooks in `frontend/lib/practice.rs` (timing agent owns the file). No pitch or attack analysis is done on the audio callback.

Standalone synthetic engine checks passed. Paired bass accuracy: clean 167/260 → 260/260; distorted 171/260 → 260/260. Each set includes correct pitches, ±1 and ±12 semitones. On two synthetic drum trains, all 46 played attacks (42 chart strokes, four extras) detected per train; six of 48 targets intentionally omitted. Held-out onset F1 1.000, mean absolute detection error 0.168 ms; target-scoring F1 0.894, signed feedback MAE 0.181 ms. No real hardware testing yet. Workspace reproduction commands, UI evidence, bleed evaluation and final status to follow.
