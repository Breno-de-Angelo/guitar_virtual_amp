# Expressive technique practice — `agent/technique`

## What the player can do

Open a guitar tab, enable **Tabs → Practice → Check techniques** (**Prática → Avaliar técnicas**), and play the selected track. The opt-in is saved; the default and older settings files keep pitch-only practice. Switching grading modes starts a fresh score. Expressive practice now grades a **dedicated dry input** even if the analyzer is set to “after the pedals.” The pedalboard still plays and records normally. The practice card identifies the grading source as **Dry input / Entrada seca**.

- A bend must start at its written fret (or its pre-bent pitch), land within **±25 cents** and follow any return. The practice card shows milliseconds to first reach the target on a hit. On a miss it compares the pitch at the failing part (attack/pre-bend, rise, release or final hold) to that part’s target and gives a correction. When no pitch is clear it withholds cents instead of guessing. A held vibrato may begin after the bend lands.
- Slide-ins and slide-offs follow the written direction. A slide to the next fret must traverse the interval; a shift has a destination pick attack, a legato slide does not. Hammer-ons and pull-offs need a rapid same-string change to the next fret without a gap or a second pick.
- Vibrato needs repeated 4–8 Hz pitch modulation about 20 cents deep or more, not amplitude tremolo. The practice card now reports measured **Hz and ±cents** on steady oscillations, and suggests speeding up, slowing down, widening the motion or centering the written fret. When no stable rate is measurable it says so rather than printing numbers. A harmonic needs its sounding partial to dominate, without the underlying open/fretted fundamental. A dead note needs a short unpitched attack (silence is not a hit); a ghost must have the written pitch but be softer than the preceding ordinary note.
- A check/cross beside the fret works without red/green color vision. The same verdict drives the tab/notation color, normal note/beat statistics, bar heat map, loop trainer and history; an expressive note isn't counted twice. The live technique line counts graded expressive notes and identifies the latest result with a playing cue.

- Missed techniques now offer **Retry [technique] · bar N**. One click returns to the exact occurrence with a short lead-in, starts playback using the existing speed/count-in, and preserves session totals. A later unrelated hit doesn’t hide the miss; replaying it correctly clears that suggestion.

## Integration and limits

`frontend/lib/practice_technique.rs` and its `score` / `feedback` children own the judge. The plan is indexed by *played bar occurrence*, not just a written fret (so alternate endings and tempo changes have their own times). It samples bounded guitar history at the existing latency-compensated score/sample anchors; frequency and vibrato rate use real audio time, even when practicing slowly. The tuner's YIN core exposes a voiced-only slice path: it doesn't invent a pitch for noise. Typical hop 10 ms after reducing to ~12 kHz; slow long bends can use up to 40 ms hops. All processing is on the UI thread, not the audio callback. Sample retention is unchanged at four seconds with technique grading off; it grows only as required up to twelve seconds with it on.

The timing-agent merge surface is **20 added lines** in `frontend/lib/practice.rs` versus `319ac4c`: attach plan, readiness on normal/tail paths, sample access, recording/reset and loop cutoff. `shared/settings.rs` adds one `#[serde(default)]` boolean. Small hooks to the practice card/tab painter and their module registries; UI controls live in `frontend/ui/practice_technique.rs`. `tools/ui_snapshots` adds an exercise filter. No new crate, model, downloaded content or platform-specific runtime code. No changes to transcription, original research, shared roadmap/changelog or promo storyboard.

This grades audible evidence, not hand identity. Chords/overlapping voices remain on ordinary pitch checking (ambiguous muted/harmonic/ghost notes in a chord are not singled out). No grade for unsupported/too-short windows, lost history, ghost notes without a usable dynamic reference, or a link cut off by a practice loop. Relative attack, purity and dynamics become less reliable with heavy effects, room noise or another instrument; a perfectly identical waveform played another way cannot be distinguished. A tab with compound annotations gets one technique mark, not several independent note hits. No human-player calibration study or live audio-device test here.

## Verification and reproducibility

The independent synthetic panel was committed in `1209444` before the judge. Rules were developed with **separate** regression fixtures (`practice_technique/tests.rs`), not fitted to the panel. The 15 signal/scheduling regressions plus 39 existing pitch/practice/model/timeline tests passed in the pre-holdout std-only development probe. Detector rules frozen in `3c133bf`. All takes are generated in memory; no audio in git.

From the root (Linux needs `libasound2-dev`):

```sh
export CARGO_BUILD_JOBS=6
cargo check --release --locked --offline --workspace --exclude guitar_android
cargo test --release --locked --offline --workspace --exclude guitar_android practice
cargo test --release --locked --offline --workspace --exclude guitar_android measure_practice_techniques -- --ignored --nocapture --test-threads=1
cargo test --release --locked --offline --workspace --exclude guitar_android
```

Signal protocol: 48 kHz phase-integrated string synth, four fixed takes per family × four cases (correct, deliberately wrong, omitted, plain), 15 families. Same complete waveforms dry and through the real factory **Blues Crunch** chain; then replayed with technique grading on and off, 768-sample frames, 80 ms tolerance and zero extra latency. No per-note normalization. That's 240 performances / 960 session replays. A missing grade is reported explicitly, **not** a correct rejection. Links require both source and target marks; a ghost is graded on its own mark. Synthetic rates are not accuracy estimates for real players.

Offscreen protocol: the `technique` filter creates a GP5, a silent bank and two played bends, drives the real `OfflineOutput`/`AudioApp`, and checks that the first fret/arrow is green, the second red and the localized **1/2** summary and checkbox are actually painted. No live audio hardware, real personal preset, screenshot-only mock state or copyrighted input.

```sh
out="$HOME/gva_agents/technique-out/shots"
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release --locked --offline --manifest-path tools/ui_snapshots/Cargo.toml
for lang in en pt; do
  GVA_SNAPSHOT_LANG="$lang" "$CARGO_TARGET_DIR/release/ui_snapshots" "$out" technique
done
```

## Measured results

| Grader / signal | Correct accepted | Deliberate errors rejected | Omissions rejected | Plain-note false positives |
|---|---:|---:|---:|---:|
| Pitch-only, dry or Crunch | 34/44 | 14/44 | 36/44 | 44/44 (100%) |
| Technique, dry | **60/60** | **60/60** | **60/60** | **1/60 (1.7%)** |
| Technique, Blues Crunch | **42/60** | **60/60** | **60/60** | **0/60 (0%)** |

Pitch-only had **16 ungraded out of 60 in each column** (harmonics, dead, ghost), hence the 44 denominators. The new judge graded all 60. On just the 44 previously scorable takes, correct accepts were **44/44 dry, 26/44 Crunch**, versus 34/44 before; false positives fell from 44/44 to 0/44 on both. This is a discrimination improvement, *not* a claim that the stricter judge green-lights more correct processed performances in every family.

Each cell below is **correct accepted / wrong rejected / omitted rejected / plain accepted** (four trials for each number; lower is better only for the last number). `—` = all four ungraded in every column. The two baseline signals had identical counts.

| Technique | Dry | Blues Crunch | Pitch-only baseline |
|---|---|---|---|
| Bend | 4 / 4 / 4 / 0 | 1 / 4 / 4 / 0 | 4 / 0 / 4 / 4 |
| Pre-bend release | 4 / 4 / 4 / 0 | 1 / 4 / 4 / 0 | 0 / 0 / 4 / 4 |
| Slide in from below | 4 / 4 / 4 / 0 | 1 / 4 / 4 / 0 | 1 / 3 / 4 / 4 |
| Slide in from above | 4 / 4 / 4 / 0 | 1 / 4 / 4 / 0 | 1 / 3 / 4 / 4 |
| Slide off down | 4 / 4 / 4 / 0 | 1 / 4 / 4 / 0 | 4 / 0 / 4 / 4 |
| Slide off up | 4 / 4 / 4 / 0 | 1 / 4 / 4 / 0 | 4 / 0 / 4 / 4 |
| Shift slide, picked target | 4 / 4 / 4 / 0 | 4 / 4 / 4 / 0 | 4 / 0 / 0 / 4 |
| Legato slide | 4 / 4 / 4 / 0 | 4 / 4 / 4 / 0 | 4 / 0 / 0 / 4 |
| Vibrato | 4 / 4 / 4 / 0 | 4 / 4 / 4 / 0 | 4 / 0 / 4 / 4 |
| Natural harmonic | 4 / 4 / 4 / **1** | 4 / 4 / 4 / 0 | — |
| Artificial harmonic | 4 / 4 / 4 / 0 | 4 / 4 / 4 / 0 | — |
| Dead | 4 / 4 / 4 / 0 | 4 / 4 / 4 / 0 | — |
| Ghost | 4 / 4 / 4 / 0 | 4 / 4 / 4 / 0 | — |
| Hammer-on | 4 / 4 / 4 / 0 | 4 / 4 / 4 / 0 | 4 / 4 / 4 / 4 |
| Pull-off | 4 / 4 / 4 / 0 | 4 / 4 / 4 / 0 | 4 / 4 / 4 / 4 |

Balanced correct-vs-deliberately-wrong accuracy: **120/120 dry, 102/120 (85%) Crunch**. All 18 missed correct Crunch performances were bends, pre-bend releases or unlinked slides. One normal dry fret was mistaken for a natural harmonic. This raw-input comparison motivated the independent grading feed below; it does not describe a limitation of playing through the app’s pedalboard with that feed enabled. No rules were retuned on these results.

## Build and visual verification

- Workspace release check and desktop build passed. Filtered `practice` tests: **30 passed**, one ignored benchmark. Full `RUST_TEST_THREADS=4 cargo test --release --locked --offline --workspace --exclude guitar_android`: **441 passed, 0 failed, 16 ignored**; core suite 22.95 s. No Android toolchain/build or physical input device was exercised.
- The above holdout ran against the just-built Cargo test executable (`measure_practice_techniques --ignored --nocapture --test-threads=1`): **4.07 s** including synthesis, factory renders and 960 replays. `~/gva_agents/technique-out/holdout.log` contains the exact executable command, per-family counts/abstentions and timings. `full-workspace.log`, `integration.log` and `visual.log` retain the verification output.
- All **eight PNGs** rendered and were visually inspected: `~/gva_agents/technique-out/shots/technique_{wide,phone}_{dark,light}_{en,pt}.png`, plus `contact.jpg`. Wide is 1280×820, phone is 390×844. In both languages the study shows 1/2 on screen, the successful first bend, and the flat second bend measured at +1 cent vs +200 requested. On phone the controls scroll independently of the score and the text wraps. Used software Vulkan (`VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json`, `LP_NUM_THREADS=2`) without a window. The Linux host had only the ALSA runtime, so verification used the matching `libasound2-dev` package extracted locally, via `PKG_CONFIG_PATH` and `LIBRARY_PATH`; no system package change was needed.

## Follow-up: keep the pedalboard, grade the DI (19:48 BRT)

The original experiment measured the *algorithm* with post-chain PCM, but a player should not have to change the sound they hear, their recording, or their analyzer to get dry-input accuracy. `3988e8f` now splits only the practice feed. No extra toggle: it follows **Check techniques**. Ordinary practice/calibration/tuner/analyzer retain their previous routing. This does not remove effects baked into an interface or microphone signal upstream of the app.

| Blues Crunch monitor and post-pedal analyzer, both runs | Correct accepted | Deliberate errors rejected | Omissions rejected | Plain falsely accepted |
|---|---:|---:|---:|---:|
| Former shared processed feed | 42/60 (70%) | 60/60 | 60/60 | 0/60 |
| Dedicated dry grading feed | **60/60 (100%)** | 60/60 | 60/60 | **1/60** |

Paired result: **18 more correct performances accepted (30 percentage points)**, with one extra plain-note false positive, not a blanket improvement in every metric. No ungraded cases and no changes to the detectors, thresholds or frozen input performances. These are still synthetic, single-guitar examples, not a live player study.

**Measurement:** `practice_technique/measurement/routing.rs` replays all 240 fixed performances twice through the real `OfflineOutput`, fresh **Blues Crunch** chain each time, same i16 input, 48 kHz, 768 samples per block. In both runs the ordinary analyzer was explicitly wet, and the recorder received the processed guitar. With practice disabled vs enabled, **17,700,940 speaker samples, 17,700,940 guitar-recorder samples and 17,700,940 wet analyzer samples were identical**. The coach received all 17,700,940 gained pre-pedal input samples in order. The old/new scores above use the respective actual callback outputs and the same practice clock. Runtime 9.37 s; command and full output in `~/gva_agents/technique-out/dry-routing.log`.

```
cargo test --release --locked --offline --workspace --exclude guitar_android measure_practice_dry_routing -- --ignored --nocapture --test-threads=1
```

Merge surface for this follow-up: one new packet publisher in `backend/practice_input.rs` and a one-line hook before `PedalChain::process_block` in `capture.rs`. `AudioControls` shares the tap across output-device rebuilds. The audio thread uses preallocated, fixed 256-sample packets and `try_send`; the queue is allocated **on the UI thread**, only on first use. Inactive cost in the renderer is an atomic state check per processing block, not per sample. The UI uses run IDs to discard old packets and clears the practice history on overflow instead of scoring a discontinuity. `frontend/gui.rs` chooses the two feeds; the Settings label and practice card distinguish them. No new edits to the timing agent's `frontend/lib/practice.rs`. Verified run-boundary, uneven callback and overflow recovery tests. Full workspace release tests: **444 passed, 0 failed, 17 ignored** (`dry-full.log`; 18.05 s core suite). No live audio-device or Android build run.

The desktop release build passed. All eight new EN/PT × dark/light × wide/phone screenshots were rendered and visually inspected (`~/gva_agents/technique-out/shots-dry/`, `contact.jpg`). They show Blues Crunch selected, **Dry input / Entrada seca**, the 1/2 score and the missed bend's measured shortfall. The harness also asserts the monitor actually differs from DI and the analyzer preference remains wet. Reproduce with:

```sh
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release --locked --offline --manifest-path tools/ui_snapshots/Cargo.toml
for lang in en pt; do
  GVA_SNAPSHOT_LANG="$lang" "$CARGO_TARGET_DIR/release/ui_snapshots" "$HOME/gva_agents/technique-out/shots-dry" technique_dry
done
```

## Follow-up: actionable vibrato feedback (19:59 BRT)

Previously a tab's vibrato was marked right or wrong with the same generic playing hint in both cases. The practice line now shows measured rate in **Hz** and depth in **±cents from the local pitch center**, not peak-to-peak. A steady miss can prompt “speed up”, “slow down”, “widen the vibrato” or “center on the written pitch”. Without reliable repeated pitch motion it says **no steady vibrato**, not a spurious rate. Notes too short to observe the gesture remain ungraded. Both UI languages are supported.

`f2c2451` carries the rate/depth already fitted in the judge into the display. For a miss the judge also considers shallow/wrong-center contours, but only reports a diagnostic fit if the voiced coverage, periodicity, fit quality and cycles support it. These diagnostic candidates **cannot** pass the existing hit rule. During compound bends it can report modulation on the held plateau. No new settings, dependencies, audio callback, history of guitar samples, or changes to the timing agent's `practice.rs`.

**Measurement:** independent synthetic readout grid (not the original hit/miss panel), 48 kHz mono, 70 bpm, zero calibrated latency, 50 ms tolerance, 600-sample UI batches: rate 3.15 / 4.65 / 6.35 / 7.40 / 9.35 Hz (all deliberately off the 0.25 Hz fitting grid), depth 12 / 34 cents, four registers (MIDI 45, 52, 59, 66) and two timbre/phase combinations. Each clip goes through the real `PracticeSession::for_track` and note-marking path; compare the reported result with the known waveform. Before: **0/80** numeric readouts/specific corrections by design. Now:

| Readout metric | Result |
|---|---:|
| Numeric readouts / periodic performances | 80/80 |
| Correct playing cue / performances | 80/80 |
| Correct hit/miss / performances | 80/80 |
| Rate error, mean absolute / maximum | 0.100 / 0.100 Hz |
| Depth error, mean absolute / maximum | 0.942 / 3.035 cents |
| Spurious numbers on silence, steady pitch, amplitude tremolo or linear pitch drift | 0/16 |

A separate regression also covers oscillation centered one fret sharp. The original frozen 240-take test was rerun: all 30 per-family/per-signal rows, including every old/new acceptance, rejection, plain-note false positive and abstention count, matched the prior results. Full workspace release tests: **445 passed, 0 failed, 18 ignored** (25.10 s core suite). Readout grid: 0.77 s. These are stable synthetic oscillations, not measured accuracy on human players; irregular hand vibrato or phrase fragments may have no numeric diagnostic.

```sh
cargo test --release --locked --offline --workspace --exclude guitar_android measure_practice_vibrato_readout -- --ignored --nocapture --test-threads=1
cargo test --release --locked --offline --workspace --exclude guitar_android measure_practice_techniques -- --ignored --nocapture --test-threads=1
```

Logs: `~/gva_agents/technique-out/vibrato-{panel,original-panel,full,visual}.log`. Snapshot filter `technique_vibrato`: generates its own two-note GP5 and phase-continuous 5.5 Hz / 9.5 Hz performance at ±32 cents, monitors Blues Crunch, checks the real 1/2 score and looks for the measured 9.5 Hz plus the slow-down cue in each locale.

All **eight** `~/gva_agents/technique-out/shots-vibrato/vibrato_{wide,phone}_{dark,light}_{en,pt}.png` renders were inspected. On the phone the line wraps with the measured **9.5 Hz, ±29 cents** and **slow down / vá mais devagar** visible above the two fret verdicts. The harness checks visible, not merely present, labels. To reproduce:

```sh
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release --locked --offline --manifest-path tools/ui_snapshots/Cargo.toml
for lang in en pt; do
  GVA_SNAPSHOT_LANG="$lang" "$CARGO_TARGET_DIR/release/ui_snapshots" "$HOME/gva_agents/technique-out/shots-vibrato" technique_vibrato
done
```

## Follow-up: retry the actual mistake (20:06 BRT)

**Retry [technique] · bar N** starts a new attempt at the latest unresolved expressive note. Unlike the pre-existing hardest-bar loop (whole bars with at least two judged notes), this works for a single miss and does not install or change a loop. It preserves earlier statistics, starts playback if paused, uses the existing speed and count-in, and gives up to 0.5 **score** seconds of lead-in. The source is the exact played occurrence, not the nearest copy of the written bar. A ghost includes its reference attack and a hammer/pull or linked slide needs its target. If an existing loop cuts off that evidence, the control is disabled with an explanation; it never escapes a player's loop.

`6a76c61`: session-only unresolved misses, one entry per occurrence, ordered by attempt. A successful retry removes that specific entry and reveals the next most recent unresolved miss. An unrelated success leaves the suggestion available. Reset discards suggestions. The action clears only the old sample/score anchors to prevent a manual rewind being treated as a musical loop wrap. No change to the grading thresholds, audio thread, persisted settings, or timing agent's `practice.rs`. The control offers one pending miss at a time; it is not a saved exercise playlist.

**Measurement:** run the original bend and vibrato studies through `OfflineOutput`/`AudioApp`, with Blues Crunch audible and the analyzer post-pedals. Both start at **1/2**: the second note, at 1.5 s, was wrong. The real localized button is clicked once; the synth/recording clock seeks, and the real practice session receives the corrected second note. Eight cases started paused and eight during playback. Theme/locale/layout repetitions test the UI action and clock, not 16 independent guitar performances.

| Observed outcome | Bend | Vibrato |
|---|---:|---:|
| One click started the retry at the expected **1.000 s** | 8/8 | 8/8 |
| Maximum seek error (offline clock, 48 kHz samples) | 0 | 0 |
| After correct replay: **2/3**, both frets green, resolved button gone | 8/8 | 8/8 |

Before: no technique-specific retry action. Tests additionally cover the same written note on two repeat passes, eight successive misses without list growth, an unrelated hit, reset, a ghost's preceding reference, a note linked across a barline, and clamping/refusing a retry at a loop boundary. `retry-full.log`: **447 passed, 0 failed, 18 ignored** in the release workspace core suite (9.39 s); desktop release and snapshot builds passed. Physical devices and user learning outcomes were not measured.

```sh
export CARGO_BUILD_JOBS=6 CARGO_TARGET_DIR="$PWD/target"
RUST_TEST_THREADS=4 cargo test --release --locked --offline --workspace --exclude guitar_android
cargo build --release --locked --offline --manifest-path tools/ui_snapshots/Cargo.toml
for study in technique_dry technique_vibrato; do
  for lang in en pt; do
    GVA_SNAPSHOT_LANG="$lang" "$CARGO_TARGET_DIR/release/ui_snapshots" "$HOME/gva_agents/technique-out/shots-retry/$study" "$study"
  done
done
```

`~/gva_agents/technique-out/retry-visual.log` has each observed clock value and count. The 32 before/after PNGs and two visually inspected contact sheets are in `~/gva_agents/technique-out/shots-retry/{technique_dry,technique_vibrato}/` (EN/PT × wide/phone × dark/light). Extend the promo clip: click **Retry** on the red fret; show the player correcting it and the total changing to 2/3, not a rewritten 2/2.

## Follow-up: diagnose the failed part of a bend (20:15 BRT)

The former card could say “miss · peak +200 / target +200 cents” when the player reached a full bend but never released it. `49aec49` now reports **which part missed**, that part's measured and written pitch, and what to adjust: the fretted attack, the pre-bend at pick attack, a rise, a release or the final hold. A partial release is compared to its written height, **not** assumed to end at zero. Silence/insufficient voicing gets “no clear pitch” rather than a number. Hits retain the existing time-to-target feedback; no extra setting or audio capture.

The grading conditions and tolerances are unchanged. The judge now returns the first failing stage in playing order before checking the final hold, rather than dropping that information in a boolean. UI corrections use the same evidence as the verdict (±25 cents on a target, existing attack allowance). This update does not touch shared settings, the audio backend or `frontend/lib/practice.rs`.

**Evidence:** phase-integrated 48 kHz guitar synth; 68 bpm, 600-sample batches, 50 ms tolerance, notes scored by the actual session. Twelve cases × four MIDI registers (45, 53, 61, 68) × two timbres: wrong start; under/over-prebend; under/over-rise; absent, short, excessive and misjudged partial release; drooping final hold; correct release; and silence. Fixed expected stage, direction and pitch before the first run. Synthetic performance, not real-player accuracy.

| Stage readout measurement | Result |
|---|---:|
| Wrong stage + target correctly identified | 80/80 voiced misses |
| Correct direction to adjust | 80/80 |
| Played pitch error vs. generator (mean absolute / maximum) | 0.263 / 2 cents |
| Old peak-only display appeared within ±25 cents of target despite the miss | **48/80** |
| No numerical cue on silence; correctly played controls still hits | 8/8; 8/8 |
| Correct overall verdicts | 96/96 |

`bend-panel.log`: 0.38 s. Rerunning the original frozen 240-performance panel (`bend-original-panel.log`) gave **identical** acceptance/rejection/false-positive/abstention counts for all 30 gesture/signal rows. Full workspace release tests: **448 passed, 0 failed, 19 ignored** (`bend-full.log`, core suite 10.31 s).

```sh
cargo test --release --locked --offline --workspace --exclude guitar_android measure_practice_bend_stages -- --ignored --nocapture --test-threads=1
cargo test --release --locked --offline --workspace --exclude guitar_android measure_practice_techniques -- --ignored --nocapture --test-threads=1
```

Desktop release and snapshot builds passed. `technique_release` generated 16 before/after PNGs (EN/PT, wide/phone, dark/light) under `~/gva_agents/technique-out/shots-release/`. In 8/8 runs the first pass showed the release correction (“release farther” / “solte mais”, target +0 cents). Correcting the second bend via Retry turned both frets green, removed the retry button and changed 1/2 to 2/3. Reproduce with the existing snapshot command above, replacing the filter with `technique_release`. Full log: `~/gva_agents/technique-out/bend-visual.log`.

## Release / next steps

- Suggested CHANGELOG: *Tabs practice can optionally check bends and releases, slides, vibrato, harmonics, dead and ghost notes, and legato. Hear and record the pedalboard while the coach grades the clean guitar. See fret badges, a technique score, bend timing/height and vibrato rate/depth with a playing cue. Retry a missed gesture in one click without resetting your score.*
- ROADMAP: single-note articulation practice implemented; human DI/player validation, more effects/noise conditions and polyphonic technique attribution remain open. Keep this panel frozen across revisions and use a different development set for future tuning.
- Promo scene: use the generated **Two Bends** study; show the first full bend reaching the target, play the second fret without bending, then pause on the green check/red cross, 1/2 score and measured shortfall. Repeat in PT with `Avaliar técnicas`.
