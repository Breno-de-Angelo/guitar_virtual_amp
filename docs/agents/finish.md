# Finishing the integration — `integration/agents-2026-11-30`

Work on top of `7e855d6` (the 15 merged agent branches), laptop only, one build at a time. Nothing pushed, nothing merged into `main`, no history rewritten. Evidence (logs, rows, PNGs) is outside git in `~/gva_agents/finish-out/<task>/`. Every cargo command below ran after `. ~/gva_agents/int_env.sh`.

| Task | Commit | Result |
|---|---|---|
| 1. Practice timing, non-unit tempo map | `26ba304` | Bug reproduced and fixed; frozen benchmarks unchanged |
| 2. Drum runs in history | `3a12158` | One history attempt per settled hit group, same numbers as the card |
| 3. Tone benchmark after the new boards | `3bdcfae` | Re-run both seeds; boards kept (decided on dev) |
| 4. Frozen guitar-calibration study | `6a14e5c` | Table recorded; calibration does not lower the error |
| 5. Release surfaces | `54b05ee` | 24 pedals / 25 presets, Unreleased changelog |
| 6. UI review | `14cbf7f`, `946fea0` | 720 px added, 646 PNGs reviewed, 7 fixes |
| 7. Tab editor on GP5 downloads | `6e4ff31` | Guitar Pro framing modeled; test split refused 7 → 6 |
| 8. Smoke on the Water GP5 import | — | guitarpro 0.5.0 bug, documented below with a patch |

Final gate on `946fea0`: `~/gva_agents/int_test.sh finish-ui` → **913 passed, 0 failed, 33 ignored** (was 910/0/32: +1 timing regression, +1 drum history test, +1 GP5 framing test, +1 ignored diagnostic). `cargo check --release --workspace --exclude guitar_android --all-targets`: 0 warnings; `tools/ui_snapshots` (release build) and `tools/promo_video` (`cargo check --release`): 0 warnings. `site_colors_match_the_palette` passes.

## 1. Practice timing with a non-unit tempo map

**Bug.** A technique whose evidence spans a backing-sync change (e.g. a hammer-on from score 0.5 s to 1.0 s with the sync slope changing at 0.75 s) was located with the *last* batch's samples-per-score-second slope for the whole link. In the synthetic case the destination was looked for at 0.900 s of recording time instead of 1.050 s (150 ms early), so a correct hammer-on failed both notes.

**Fix.** `practice/transport.rs` keeps the observed score→sample spans of the current loop pass (only for expressive sessions, bounded by the audio history) and `practice.rs` maps technique evidence and its scoring deadline through them; attack latency compensation is unchanged. Regression `non_unit_backing_sync` in `practice_technique/tests.rs`.

| Same two synthetic takes, 600-sample batches | Before | After |
|---|---:|---:|
| Correct 3-fret hammer: notes credited / technique | 0/2 / 0/1 | 2/2 / 1/1 |
| Wrong 1-fret control: notes credited / technique | 0/2 / 0/1 | 0/2 / 0/1 |

Frozen measurements, identical before and after (all values): timing holdout dry 28/28 judged, TP/FP/FN 17/0/0, MAE 2.47 ms; Metal High Gain 16/0/1, MAE 1.94 ms; strict 50 ms goal 8/8 explained, 0/11 false explanations; GuitarSet mic 65/0/5, MAE 9.32 ms. `measure_practice_techniques` 60/60/60/1 dry, 42/60/60/0 Crunch. `bass_held_out_paired_fret_grid` 260/260 clean and distorted. Drums onset F1 1.000, chart 42/4/6 both seeds. Rooms A/B 10→23 and 11→22 of 24. Commands: `~/gva_agents/finish-out/timing/measure.sh {before,after}` (five sequential `cargo test --release ... <filter> -- --include-ignored --nocapture --test-threads=1`), full report in `timing/report.txt`. Limit: a sync change *inside* one UI batch is still interpolated linearly.

## 2. Drum runs in practice history

`practice_drums.rs` now records one rhythm-only `NoteAttempt` when a hit group settles: the group's first note gives the score position, the offset is the card's signed real-time ms, or none for a miss. Simultaneous lanes count once; extra strokes and still-open groups add nothing. Mute, trainer and clock are unchanged. Regression `practice_input_tests.rs` (kick+hat +21 ms, snare miss, hat −22 ms → reloaded from a scratch `settings.json` as 2/3 with those offsets): failed before the fix (no run saved), passes after. 11 drum tests and 5 input-panel tests pass. Commands: `~/gva_agents/finish-out/drums/verify.sh {red,green,check,drum-tests,panel-tests,full}`.

## 3. Tone benchmark after the five new boards

The standard command in `docs/agents/tone.md` was run on the integrated code, both seeds, 60 cases each (`~/gva_agents/finish-out/tone/tone_run.sh`, rows in `replay-ZRoCa7g1/standard/rows-s{1,17}.tsv`, case-by-case comparison with agent/tone's `new-s{1,17}.log` by `compare.py`).

| Group | Search agent/tone → now, s1 | s17 | Preset + match agent/tone → now |
|---|---:|---:|---:|
| chain | 5.332 → 5.378 | 5.440 → 5.410 | 6.455 → 6.341 |
| Marshall | 6.035 → 6.130 | 6.079 → 6.154 | 6.156 → 6.140 |
| Mesa | 5.127 → 5.094 | 5.027 → 5.041 | 5.843 → 5.803 |
| Plexi | 6.001 → 5.952 | 5.985 → 6.102 | 6.863 → 7.329 |
| sep-Marshall | 5.647 → 5.622 | 5.614 → 5.586 | 5.786 → 5.888 |

Outside amps: search 5.721 → 5.725 (s1), 5.697 → 5.766 (s17); preset + match 6.287 → 6.424. A new board was the nearest preset in 12/60 cases. `eval_saved_cabinet` on the new dumps: saved i16 within 0.008 dB of float, 0% at the rails.

**Decision (on the dev split, not on the reported items):** the 12 dev performances, seed 1, 23 candidates vs the old 18 via the new test-only `GVA_TONE_EXCLUDE_PRESETS`. Search on the outside amps 5.647 vs 5.647 dB, chain 4.863 vs 4.880; preset + match on the amps 7.772 vs 7.747 (+0.025). The boards stay. The held-out Plexi preset + match loss (+0.47 dB, Velvet Fuzz picks) is recorded, not tuned away. Details in `docs/agents/tone.md`.

## 4. Frozen guitar-calibration study

Protocol run unchanged on `fd880be` (11c0bc8 estimator + evaluator) from a `git archive` under the ignored `target/`, frozen colour JSON and GAPS model hash-checked, observed notes re-extracted with the archived extractor (counts identical to the original log).

| Notes, seed | Preset + match | Search | Preset + match, calibrated | Search, calibrated | Calibration lowered search |
|---|---:|---:|---:|---:|---:|
| Observed, 1 | 6.154 | 5.982 | 7.076 | 5.916 | 6/12 |
| Observed, 17 | 6.154 | 5.991 | 7.076 | 5.998 | 6/12 |
| Labeled, 1 | 5.785 | 5.669 | 6.401 | 5.912 | 5/12 |

Observed notes, both seeds averaged per song: −0.029 dB, bootstrap 95% [−0.686, +0.654]. Calibration makes the calibrated preset + match 0.92 dB worse, which is why the calibrated search "wins" 11/12 and 10/12 against it. Means agree with the earlier Spark rows within 0.02 dB (largest per-item difference 0.31 dB, labeled control). Commands: `~/gva_agents/finish-out/tone/calibration/run.sh`, table in `table.txt`.

## 5. Release surfaces

Counts verified in code: 24 `PedalDescription` variants, 25 embedded factory presets (`shared/factory_presets.rs`), 15 named tunings (unchanged). Updated `README.md`, `docs/user-guide.md` (also the stale "no onset detection yet" practice text, looper, sound check, recorder/re-amp, MIDI, tab editor, file tone), `site/index.html` and `site/assets/js/i18n.js` (en + pt). `CHANGELOG.md` has an Unreleased section with Added/Changed/Fixed built from every handoff's suggested lines plus tasks 1-2; the 0.1.0 entry is untouched.

**The snapshot filter names were the other way round from the task text.** `matrix` *is* the uiux agent's 13-state, three-width audit set (`tools/ui_snapshots/src/matrix.rs`, from agent/uiux); `uiux_matrix` is the app agent's 7 pages × 2 themes × 2 sizes set, renamed during the merge (the message of merge `3530f15` describes them backwards). So `docs/agents/uiux.md` keeps `matrix` with a note, and `tools/ui_snapshots/README.md` now calls the app set `uiux_matrix`.

## 6. UI review

`14cbf7f` adds a 720×820 viewport to uiux_matrix, spotify_extras, midi, looper, onboarding, practice_inputs and the four technique filters (default run gained 8 MIDI 720 shots). Before and after: 646 PNGs each (248 at 1280, 172 at 720, 226 at 390), en and pt, rendered by `~/gva_agents/finish-out/ui/render_{before,after}.sh` into `ui/{before,after}/` (manifest `before/MANIFEST.tsv`, changed files in `ui/changed.txt`, comparison crops in `ui/crops/`). Every PNG was opened at native size (split across parallel reviewers, then the issues below re-checked by me on crops).

Fixed in `946fea0` (verified on the after PNGs):

| Issue | Where seen | Fix |
|---|---|---|
| Phone top bar wraps "…" onto a second row when the preset is edited (💾 shown) | all 390 px MIDI shots | 💾 moves into the "…" menu on phones |
| Onboarding footer hint wraps under the step rail | pt, step 4, 720 px | hint shown only when it fits the row |
| Technique ✓/× badge covers the early/late timing marker | all 96 technique shots | badge above the fret box's corner |
| "Find section…" hides Files with no scroll hint | MIDI 1280 shots | list tall enough for every section |
| Dangling separator after "History: …" | practice focus/timing/technique | separator only before hardest bars |
| "Nenhum pre…" truncated | every pt phone shot | "Sem preset" |
| Space key not translated | pt shortcuts | "Espaço" |
| "how early or late you pick" on drum tracks | practice_inputs drums | neutral wording |

The known looper case: in these fixtures Export WAV is fully visible at 1280×820 (the fixture scrolls it into view since the onboarding merge); it is below the fold only on the 390 px armed view, reachable by scrolling.

Still open (seen, not fixed: not small or needs a design call): Add-pedal menu at 1280 cuts Spring Reverb and hides Cabinet/NAM/Looper rows (raising the scroll cap had no effect; the popup's height comes from elsewhere in egui); Spotify attribution line below the fold in most scenes (branding requirement); Spotify "Link a local tab" dialog anchored top-left; after a successful technique Retry the row shrinks and Reset moves under the pointer; practice card's inner scroll cuts the last row mid-widget (phone and 720, drums card at 1280); toasts cover controls on phones; tuner at 720 stacks the metronome below the fold; factory preset chain subtitles truncated at 1280; Portuguese numbers use a decimal point (onboarding, MIDI clock); "Clock"/"frames" left in English in pt; light-theme meter and looper progress tracks almost invisible; looper layer rows misaligned; transcribe form shows disabled options as checked; several cosmetic gaps from touch-height rows. One reviewer reported swapped `_retried`/`*_light` captures in the technique and practice_timing sets; I did not confirm it (image batches can come back out of order).

## 7. Tab editor on downloaded GP5 tabs

Measured with `measure_edited_copies` on a `/tmp` copy of `~/gva_real/tabs` (20 GP5 files: 10 dev, 10 test by basename hash), and the new ignored `diagnose_unmodeled_measures`, which walks the measures like the save does but aligned on the codec's own song and reports which content differs (counts only):

```
GVA_EDIT_EVAL_DIR=/tmp/gva_finish_tabs GVA_EDIT_EVAL_SPLIT={dev,test} cargo test --release --offline --workspace --exclude guitar_android measure_edited_copies -- --ignored --nocapture
GVA_EDIT_EVAL_DIR=/tmp/gva_finish_tabs GVA_EDIT_EVAL_SPLIT={dev,test} cargo test --release --offline --workspace --exclude guitar_android diagnose_unmodeled_measures -- --ignored --nocapture
```

What made *every* file fail (dev): Guitar Pro writes an unused voice as one beat with the "empty" status (the importer drops it, this app writes no beat), and Guitar Pro ends the file before the last measure's line-break byte (the proof assumed a line break plus an optional zero int). Neither carries content. `6e4ff31` accepts both spellings in the proof and writes the copy back the same way; the refusal is otherwise untouched (`check_reloaded` and the byte proof still run). The benchmark now counts an import error instead of panicking (the Smoke on the Water file is in dev).

| Split | Before (code before `6e4ff31`) | After (`6e4ff31`) |
|---|---|---|
| dev (10 GP5) | 7 refused "unmodeled measures", 1 import error, 2 without an edit candidate, 0 saved | same, 0 saved |
| test (10 GP5) | 7 refused "unmodeled measures", 1 mid-bar tempo, 2 without an edit candidate, 0 saved | **6** refused, 1 mid-bar tempo, **1 saved** and verified (159 bars, source hash unchanged) |

What still blocks the rest is in the guitarpro codec, not in our model: once framing is accepted, 7/9 dev and 5/8 test refusals stop at a beat the crate cannot re-encode from what it read (tied notes are written with fret 0 while Guitar Pro stores the fret, a beat-effect flag the reader drops, bend point positions and note duration percent rounded). Model-level differences behind them (beam/bracket display flags in one file, beat durations, statuses, chord diagrams, mix-table changes) can't be reached until those beats can be reproduced. Modeling them needs either a fork of the crate's GP5 writer or saving by byte spans of the original; both are larger than this task and are left open. These counts differ from the tabedit handoff's "15 of 19" because that measurement is not reproducible from the handoff (it reports no command output); the numbers above are from the same files before and after.

## 8. Smoke on the Water GP5 import failure

Cause: **guitarpro 0.5.0**, not our importer. In `model/legacy/headers/io.rs`, `read_measure_header` reads a bar's alternate-ending byte (flag 0x10) *before* its marker (0x20) and key (0x40) for every version. GP5 stores it after the key. This file has a bar with both a marker and an alternate ending (header at byte 2617, flags 0x30): the reader takes the marker's length byte as the ending, then reads the length `00 00 00 08` = 134,217,728 at offset 2619, hence "Unexpected EOF at offset 2623, needed 134217728 bytes". The crate's GP5 writer uses the same wrong order, so it round-trips with itself and its tests pass; a tab exported by this app with a marker and an alternate ending (or alternate ending + key change) in the same bar would be misread by Guitar Pro.

Minimal reproduction: `~/gva_agents/finish-out/gp5-import/` has a 15-line probe (`probe_main.rs`, `probe_Cargo.toml`) that reads files with the stock crate and with a copy patched by `guitarpro-gp5-alternate-ending.patch` (move the v5 alternate-ending read after the key). On all 20 GP5 files (`probe.log`): this file goes from the error above to 128 bars, 8 tracks, 11 markers, 2 alternate endings; the other 19 read identically (none of them has an alternate ending). The fix belongs upstream in the reader and the writer; it was not vendored here. The tab was not committed.

## Open: needs hardware, a human, or another machine

- Real audio interfaces: input/output latency, hot-unplug and Retry, buffer clamping, jack-2 recovery in Sound check, speaker-check level, practice timing and bleed reduction with a real mic and speakers, drum pads, bass DI.
- Physical MIDI footboards (Learn, banks, expression, held-switch release, reconnect); Windows/macOS MIDI and audio.
- Android: no NDK/SDK here, no APK built; TalkBack, touch, soft keyboard and permissions on a phone.
- Spotify with a real Premium account (library scope upgrade, Connect transfer, queue).
- Listening: pedal tails and spring drip, tone estimates (the blind pairs in `~/gva_agents/tone-out/transfer/listening/`), technique grading with real players.
- The voice agent's MoisesDB transfer to the Spark (not complete) and the tab agent's transcription-quality research.
- UI at 150-200% scale and with a screen reader; the open UI items in task 6.
- Upstream guitarpro fixes (task 8, and the writer losses that block task 7).
