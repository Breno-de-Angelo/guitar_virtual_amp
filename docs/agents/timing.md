# Timing — attack-aware tab practice

Branch `agent/timing`, based on `319ac4c`. Local commits only; no new crate, model, audio asset, device or network requirement.

## What the player can do

Open a tab, select a guitar track, enable **Practice**, and play. A string still ringing through a written re-pick is a miss. Pitched strings in a strum can have different times. Dead, ghost and palm-muted chugs have their own **Rhythm only: hits/total**: they need a new attack, not a stable pitch. Ties don't need a new attack. Use latency calibration or the existing **extra latency** adjustment before interpreting a consistently early/late result.

- Fret color still means hit/miss. Beside a hit: `<` early, `>` late, `|` within 10 ms. Hover a judged fret for its exact offset; the history also works on touchscreens. A miss gets **no fabricated timestamp**.
- A red fret can now distinguish a nearby, correctly pitched attack from silence. The early/late marker and run history show its offset and the tolerance used at the time. It earns no note or rhythm credit and can't speed up the trainer. The timing mean/spread includes all attributable attacks, not just the ones inside the goal. Wrong pitches and ambiguous or distant attacks don't get a guessed time.
- The practice card shows mean signed offset (negative early), spread (population standard deviation) and last hit, all in **real milliseconds**. On a loop it retains the completed pass's summary while a new pass starts. A missed late note or a hit arriving *after* the wrap affects the correct pass and the speed trainer.
- Pause, stop, change tracks, close the tab, finish playback off-page or exit the app to keep judged attempts. **Recent runs for this track** shows the results by bar, voice, beat and note, newest first. Even a short phrase gets a history; the existing best-accuracy rule still requires eight notes. No audio is stored. History write failures keep the take in memory and report the problem.
- The analysis tap is dry by default. If the user explicitly picked post-effects analysis, Practice warns that echoes can score as attacks and offers **Use dry input**. It doesn't silently change the user's analyzer preference.

## Implementation / merge notes

`frontend/lib/practice/onsets.rs` caches Hann-windowed short spectra on a continuous input sample clock (1024 samples, hop 256 at 48 kHz). Positive flux above recent bin levels gives candidate attacks in each expected pitch's harmonics, or across the band for a chug. The existing longer pitch/neighbor match gates pitched notes; pre/post harmonic power growth discounts partials explained by other chord tones. Nearby same-pitch expectations share a timing boundary; a consumed pick can't score twice. The work runs on the UI thread, not the callback. Pure muted chords are marked by the audible strike; muted strings inside an otherwise pitched chord aren't separately verifiable.

`practice/transport.rs` dates each crossed beat by interpolating the score interval actually traversed in an input batch, adds device/user latency on the sample clock, and queues a pass boundary **after** all beats before the exact, exclusive loop end. Delayed notes keep using the same input history. The physical pass score is finalized after its input windows have closed, not from possibly overwritten tab marks or a wall-clock timeout. The small `backend/song_player.rs` hook publishes score position and wrap count together in one atomic word so the GUI cannot combine opposite sides of a wrap. The normal f64 song clock is unchanged. Practice's f32 timestamp rounds toward the past and resolves better than 0.25 ms at an hour.

The practice score and the explanation have separate deadlines. A note is marked and counted as soon as the original scoring window and pitch look-ahead close. Only a miss is eligible for a second look, up to 80 ms farther out. The second stage amends its existing history row by ordinal; it cannot create an extra attempt, award a point, break a streak twice, or speed up the trainer. It runs before moving on to subsequent judgements; dense passages often have no safe outer band. Bounds reserve both adjacent beats' scoring windows and their midpoints, using the queued or projected next beat (also across wraps and with negative latency correction). If the player stops before an identifiable late attack arrives, the miss is already saved and has no guessed offset. This split matters: the first prototype postponed every decision, leaving the last silence on the 9.6 s fixture unjudged. The shipped design again judges all 28.

Public `expected_beats`, `PracticeSession::new/feed/marks/stats/bar_results/reset` signatures remain. `ExpectedBeat.notes` uses `u8::MAX` for an unpitched strike: don't pass this to a pitch estimator. For merging the technique/bassdrums branches: `feed` still receives the same input slice; pitched checks run in `pitched_attack`, `judge(DueBeat)` records each location/offset, and the readiness/look-ahead in `transport.rs` uses `WINDOW`. Percussion tracks are untouched/skipped here.

New `shared/practice_timing.rs` holds moments of **all** matched notes plus a bounded per-note review. Up to eight recent runs per tab and twelve timed tabs; the 12,288 detail slots are shared across them, favoring the newest songs, instead of truncating each song after a few bars. Summaries include notes whose detailed rows aged out. Settings from before this change load with empty timing history. Other shared-file edits: registration in `shared/mod.rs`, a defaulted field and checked save in `shared/settings.rs`, one exit flush in `frontend/gui.rs`, and local practice/overlay integration in `frontend/ui/tab_{player,view}.rs`. No changes to shared roadmaps, papers, the changelog or other worktrees.

## Measurements

Frozen synthetic score (`practice/holdout.rs`), separate from development regressions. Same 9.6 s, 28 written notes on both engines: 6 fresh plucks, 3 actual re-picks into ringing strings, 8 unpitched chugs (3 dead, 2 ghost, 3 palm-muted), 4 intentionally held repeats, 2 wrong pitches, 5 silences. Deterministic Karplus–Strong `tone::pluck`, additive re-picks, damped colored-noise chugs, 48 kHz `backend::offline::render`, input as batches of 2–4 × 256 samples, 47 ms round trip, 120 ms tolerance, strictness 0.5. Both plucks and chugs span ±20/40/60/80 ms. This is a **score-conditioned** detection measurement; an unjudged expected positive is a false negative, not silently dropped. No detector threshold was fitted on these results.

| Same take / engine | Judged | TP / FP / FN | Precision | Recall | Timing MAE / signed bias / max abs |
|---|---:|---:|---:|---:|---|
| Dry, original `319ac4c` | 21/28 | 9 / 4 / 8 | 69.2% | 52.9% | unavailable |
| Dry, new | 28/28 | 17 / 0 / 0 | 100% | 100% | 2.47 / −1.18 / 6 ms (17 hits) |
| Metal High Gain post-tap, original | 21/28 | 9 / 4 / 8 | 69.2% | 52.9% | unavailable |
| Metal High Gain post-tap, new | 28/28 | 16 / 0 / 1 | 100% | 94.1% | 1.94 / −0.94 / 5 ms (16 hits) |

Dry: all four held repeats incorrectly credited before, none now; all 9 genuine pitched attacks kept, and all 8 chugs newly credited. Wrong pitches rejected by both. The distorted render missed one genuine re-pick. Do not generalize these figures to arbitrary guitars, pickups, effects, noisy mics or uncalibrated hardware. Matched-note timing error does not include misses.

Release/CPU feed cost at the first timing checkpoint (`87a4688`; not synthesis or I/O): median over five interleaved original/new pairs on the shared laptop for the same 9.6 s take, dry 38.3 → 26.8 ms, distorted 39.1 → 21.7 ms. Informational wall time, not a hard realtime bound. Complete counts and timings: `../timing-out/holdout.log` and `holdout-repeat.log`.

Separate no-tuning mic check: held-out GuitarSet players 03/04/05, each player's lexicographically first `_solo.jams`, notes in seconds [2,12), local `_mic.wav` resampled to 48 kHz with the same dry render. Strummed notes within 25 ms share a beat; the offset reference is each note's own annotation. Long notes (≥450 ms) with no annotated onset within 120 ms of their midpoint get an extra written re-pick that was *not* played. Annotations aren't sample-accurate electronic triggers. On these 70 annotated notes and 8 held controls: original **68 TP / 8 FP / 2 FN** (89.5% precision, 97.1% recall, F1 93.2%); new **65 TP / 0 FP / 5 FN** (100%, 92.9%, F1 96.3%). Thus all 8 fictitious picks were rejected, at the cost of 3 fewer genuine notes matched. Against the labels the 65 matched times have 9.32 ms MAE and −7.17 ms signed bias. Per-clip breakdown and both synthetic renders: `../timing-out/comparison.log`. No audio or annotations copied or changed.

## Verification and reproduction

From the worktree root. On this laptop the release cache was built with Rust 1.100.0, and ALSA headers live in a user-local prefix; no system settings were changed. The normal serialized Cargo wrapper was used.

```sh
export RUSTUP_HOME="$(realpath ../timing-out/rustup)"  # local cache compatibility only
export PKG_CONFIG_PATH="$HOME/.local/alsa-dev/usr/lib/x86_64-linux-gnu/pkgconfig"
export CARGO_NET_OFFLINE=true
cargo check --release --workspace --exclude guitar_android
cargo test --release --workspace --exclude guitar_android practice -- --skip holdout --nocapture
GVA_PRACTICE_GUITARSET="$HOME/.cache/gva_test/guitarset" python3 scripts/bench_practice_timing.py
cargo clippy --release --workspace --exclude guitar_android -- -D warnings
cargo build --release --workspace --exclude guitar_android
cargo test --release --workspace --exclude guitar_android
```

No device or network is used by the synthetic measurements. Final desktop release build and Clippy (`-D warnings`) passed. Full workspace suite, excluding Android: **448 passed, 0 failed, 17 ignored**. The paired benchmark separately ran the dry and both ignored timing measurements for both engines. The trainer regression feeds the real `TabPlayerPanel` through three cases: no final pick, a credited final pick, and a detected pick outside a tight goal. Only the credited one speeds it up. Tests also verify that changing tolerance after the scoring deadline doesn't change the miss or its historical goal. Logs from the follow-up: `../timing-out/{advice-check,advice-lint,advice-build,advice-full,advice-comparison}.log`.

The Python command compiles the original scorer from `git show 319ac4c:guitar_core/src/frontend/lib/practice.rs` against exactly the same fixtures/labels; only its non-existent offset observation is `None`. It removes its temporary integration-test shim. Without the dataset variable the dry and distorted synthetic cases still run. For the wall-time medians, run the two release test executables printed by Cargo with `practice_timing_holdout --include-ignored --test-threads=1 --nocapture`, five pairs alternating original/new order (without the dataset variable).

**50 ms scoring goal, same unchanged 9.6 s dry take (separate target: useful feedback on red notes):** 9 genuine attacks fall within the goal, another 8 pitches/chugs land ±60/80 ms away, and 11 slots contain silence, a wrong pitch or an unrepicked sustain. Before (`87a4688`) all 8 out-of-goal attacks were simply marked wrong (`../timing-out/near-miss-before.log`). Now all 8 are correctly identified as too early/late with 1.75 ms mean absolute error and 0 false timing explanations on the 11 controls. The note score remains 9/28. Run `cargo test --release --workspace --exclude guitar_android practice_timing_holdout_strict_goal -- --nocapture` (the regression plus the per-item generator are in `practice/holdout.rs`). The original 120 ms dry/processed and real-mic counts and timing errors in this file were rerun without a change; see `../timing-out/advice-comparison.log`.

**UI demonstration:** `tools/ui_snapshots` loads an original GP5 and drives real audio blocks through `OfflineOutput`, selects the dry tap, plays through the wrap, stops, reloads saved settings from disk, and opens the per-note review. The wide dark demo also quits while a second run is still playing and checks that exactly two runs were saved. Ground truth −55, [no re-pick], +60, 0, +70 ms (the last chug physically arrives after the wrap). Observed −58, miss, +61, −1, +66 ms: 4/5, chugs 1/1, mean +17 ms, spread 50.7 ms. The new **40 ms goal** screenshot variant uses the identical audio and correctly gives just 1/5, with three red arrows (−58/+61/+66), one unannotated red miss, and one green centered fret. The chug still gets a +66 ms diagnosis after the wrap without receiving a rhythm point (0/1). All four measured attacks still contribute to the +17 ms mean and 50.7 ms spread. Thirty-two PNGs (120 ms and 40 ms goals × live/pass and expanded history × English/Portuguese × dark/light × 1280×820/390×844) under `../timing-out/shots-goal/{en,pt}`. Inspected strict goal layouts and their per-note reviews; the fixture also checks non-empty score, timing, disk history and both UI states for every render. No SoundFont, network or audio device needed.

```sh
cd tools/ui_snapshots
for lang in en pt; do
  GVA_SNAPSHOT_LANG="$lang" cargo run --release -- "../../../timing-out/shots-goal/$lang" practice_timing
done
```

Here the tool was built in `spark-ef6b:~/gva_agents/timing` at `nice -n 19`, 3 build jobs, Rust 1.100.0, `CARGO_PROFILE_RELEASE_OPT_LEVEL=1` and rendered on **Mesa lavapipe, not the GPU**, with `VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json WGPU_BACKEND=vulkan LP_NUM_THREADS=2`. Nothing installed system-wide. To reproduce on the staged Spark build, `cd ~/gva_agents/timing` and run `XDG_RUNTIME_DIR="$PWD/runtime" TMPDIR="$PWD/runtime" VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json WGPU_BACKEND=vulkan LP_NUM_THREADS=2 GVA_SNAPSHOT_LANG=pt ./target/release/ui_snapshots "$PWD/shots-goal/pt" practice_timing` (substitute `en` for English). All analysis and screenshot jobs finished; no recording, model, build artifact or screenshot is in Git.

## Handoff

- CHANGELOG suggestion: “Tab practice now distinguishes a fresh pick from a ringing note, scores muted chugs by rhythm, and shows how early or late each attack was. Review a loop pass's timing spread and your recent runs, including near misses with their signed offset and original timing goal.”
- ROADMAP: practice onset detection, signed per-note timing and rhythm-only muted chugs implemented. Expressive technique classification, percussion and speaker-bleed removal are separate work.
- Promo scene: one bar of *Ostinato*; hold through the second A (red), pick the D late (`>`), then chug just over the wrap. Pause on **Last loop pass** and expand its saved note-by-note review. The snapshot fixture contains this exact score/performance. Repeat with a 40 ms goal: three of the notes now show red arrows rather than unexplained misses; open the review to see why each was outside ±40 ms.
- Remaining limits: timestamps belong only to identifiable matched attacks; quiet legato, octaves and strings with overlapping partials can be ambiguous. Chug scoring cannot tell which muted string was struck or distinguish a clap from a chug. Looping works without discarding input history; pausing/seeking intentionally discards pending, not-yet-observable audio. No Android NDK was available on the laptop; neither an APK nor a physical guitar interface was tested.
