# Expressive technique practice — `agent/technique`

## What the player can do

Open a guitar tab, enable **Tabs → Practice → Check techniques** (**Prática → Avaliar técnicas**), and play the selected track. The opt-in is saved; the default and older settings files keep pitch-only practice. Switching grading modes starts a fresh score. Expressive practice now grades a **dedicated dry input** even if the analyzer is set to “after the pedals.” The pedalboard still plays and records normally. The practice card identifies the grading source as **Dry input / Entrada seca**.

- A bend must start at its written fret (or its pre-bent pitch), land within **±25 cents** and follow any return. The practice card shows milliseconds to first reach the target on a hit, or the measured peak and target in cents on a miss. A held vibrato may begin after the bend lands.
- Slide-ins and slide-offs follow the written direction. A slide to the next fret must traverse the interval; a shift has a destination pick attack, a legato slide does not. Hammer-ons and pull-offs need a rapid same-string change to the next fret without a gap or a second pick.
- Vibrato needs repeated 4–8 Hz pitch modulation about 20 cents deep or more, not amplitude tremolo. A harmonic needs its sounding partial to dominate, without the underlying open/fretted fundamental. A dead note needs a short unpitched attack (silence is not a hit); a ghost must have the written pitch but be softer than the preceding ordinary note.
- A check/cross beside the fret works without red/green color vision. The same verdict drives the tab/notation color, normal note/beat statistics, bar heat map, loop trainer and history; an expressive note isn't counted twice. The live technique line counts graded expressive notes and identifies the latest result with a playing cue.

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

Balanced correct-vs-deliberately-wrong accuracy: **120/120 dry, 102/120 (85%) Crunch**. All 18 missed correct Crunch performances were bends, pre-bend releases or unlinked slides. One normal dry fret was mistaken for a natural harmonic. This is why the control recommends dry analysis; the user can still hear their pedals. No rules were retuned on these results.

## Build and visual verification

- Workspace release check and desktop build passed. Filtered `practice` tests: **30 passed**, one ignored benchmark. Full `RUST_TEST_THREADS=4 cargo test --release --locked --offline --workspace --exclude guitar_android`: **441 passed, 0 failed, 16 ignored**; core suite 22.95 s. No Android toolchain/build or physical input device was exercised.
- The above holdout ran against the just-built Cargo test executable (`measure_practice_techniques --ignored --nocapture --test-threads=1`): **4.07 s** including synthesis, factory renders and 960 replays. `~/gva_agents/technique-out/holdout.log` contains the exact executable command, per-family counts/abstentions and timings. `full-workspace.log`, `integration.log` and `visual.log` retain the verification output.
- All **eight PNGs** rendered and were visually inspected: `~/gva_agents/technique-out/shots/technique_{wide,phone}_{dark,light}_{en,pt}.png`, plus `contact.jpg`. Wide is 1280×820, phone is 390×844. In both languages the study shows 1/2 on screen, the successful first bend, and the flat second bend measured at +1 cent vs +200 requested. On phone the controls scroll independently of the score and the text wraps. Used software Vulkan (`VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json`, `LP_NUM_THREADS=2`) without a window. The Linux host had only the ALSA runtime, so verification used the matching `libasound2-dev` package extracted locally, via `PKG_CONFIG_PATH` and `LIBRARY_PATH`; no system package change was needed.

## Release / next steps

- Suggested CHANGELOG: *Tabs practice can optionally check bends and releases, slides, vibrato, harmonics, dead and ghost notes, and legato. See a technique score and fret badges, plus how high and how quickly your bend landed.*
- ROADMAP: single-note articulation practice implemented; human DI/player validation, more effects/noise conditions and polyphonic technique attribution remain open. Keep this panel frozen across revisions and use a different development set for future tuning.
- Promo scene: use the generated **Two Bends** study; show the first full bend reaching the target, play the second fret without bending, then pause on the green check/red cross, 1/2 score and measured shortfall. Repeat in PT with `Avaliar técnicas`.
