# Tone estimation — agent/tone

Worktree base `319ac4c`, 2026-11-30 (BRT). Scope: the editable tone estimate, not transcription, separation, or the pluck model. No audio, models, or data belong in this branch.

## Protocol fixed before experimentation

- Referee: existing `tone::eval::eval_tone` and `features::plain_distance`, 48 kHz, loudest 12 s, labeled notes, true DI rendered through the returned chain for scoring only. Fixed target RNG 7; CMA-ES seed 1, population 16, 30 generations, floor 80 dB and preset prior 1. `GVA_TONE_ORACLE=0` skips the additional true-DI estimator, not the true-DI score. The separated Marshall estimate sees only the stem and is scored against the clean Marshall. Preserve the excerpt, targets, factory-preset comparator, and referee metric across runs.
- Final evaluation: all 12 DI items with a BS-RoFormer Marshall stem in the standard manifests, in the harness's lexicographic order: `105,125,145,165,185,205,225,25,45,5,65,85`. No tuning on these recordings. Run the unchanged baseline first. Report paired means and item wins per group (against the old search and preset + match), not just the synthetic chain average.
- Development: from the 48 EGDB DI note paths, remove all 12 above. Sort the remaining paths lexicographically, select `[::3][:12]`: `10,115,135,150,170,190,200,220,240,40,60,80`. No refitting `pluck` or its DI EQ on EGDB. Optional independent stem check: Guitar-TECHS micamp and its BS-RoFormer stem. Its `music-directinput` is the scoring DI, never an estimator input.
- Compare a compact family of editable pedal chains with the fixed-template search. In particular, test drive-dependent filtering *before* a nonlinear pedal (distinct from fitting an unsaved five-point pickup EQ); and whether fitting a cabinet from energetic band observations transfers better from the pluck than averaging dB over all frames. Keep only evidence-backed changes, with the old method as fallback if no convincing win. Target <60 s/track; perfect labels and spectral error alone do not establish perceptual quality.

## Concurrent work coordination (17:36 BRT)

Two tone CLI sessions are live in this worktree (the resumed 17:31 session and the fresh 17:32 session). Please keep both sessions' changes intact, stage specific files, and use this handoff to coordinate. The resumed session owns its existing baseline/dev builds, `eval.rs` diagnostics and cabinet-match experiments. The fresh session is independently testing *editable pedal-chain structures* on the disjoint development material under `tone-out/structure` and `~/gva_agents/tone/structure` on Spark; it will not overwrite the other session's code, remote `repo` or logs. Please leave `tone/structure.rs` to the fresh session and do not begin a duplicate structure search. We will integrate only a validated combination and report a single final comparison. Neither session should stop the other process.

## Editable structure experiment

- The structure probe reuses `GVA_TONE_DUMP` from the dev baseline. It regenerates the pluck from labels and asserts the baseline pre-cab EQ matches the dump (<0.01 dB in every band). No CMA-ES re-run needed. Each alternative is rendered through the actual app pedals at 48 kHz. Up to 44 candidates: old search; its input level ×0.5/1/2, with no front pedal, a mid-emphasis EQ, a low-emphasis EQ, or a small AC-coupled rectified component (Octaver); and four simple amp channels with the same front options, without or with the old chain's delay/reverb. The old search remains in the bank. Ranks use only the target and pluck, not the player's DI. A selection oracle using the DI is separately labeled as unreachable headroom, never an estimator.
- Spark probe and logs: `~/gva_agents/tone/structure/{probe.rs,probe.sh,summarize.py,logs/}`. With the baseline dumps in place, `bash probe.sh dev && python3 summarize.py dev-bank.tsv` (same with `techs` for Guitar-TECHS P3). An already-in-flight alternative bank appeared in the shared worktree's `structure.rs`; the fresh session is not modifying that file. Its probes are independent and test selection, not just list construction.
- First paired result, all 12 development songs: old search / bank minimizing the existing EQ-forgiven fit / unselectable oracle = 6.40/6.50/5.48 Marshall, 6.35/6.33/5.21 Mesa, 6.76/6.64/5.04 Plexi, 5.76/5.78/4.88 chain. Same comparison on 12 Guitar-TECHS P3 items = 5.34/5.65/3.43 micamp, 6.96/7.08/5.15 separated micamp, 4.64/4.84/3.59 chain. The extra freedom fits the wrong guitar. Adding half the absolute difference in octave loudness ranges helps Mesa (6.00) but regresses Marshall (6.56); spectral flatness helps P3 micamp but regresses EGDB. Do not ship these selectors. Now checking a distinct cue: intermodulation products in stable chords outside the sounding notes' harmonics, with the unchanged fit as fallback where there is no usable chord.

## Saved-cabinet playback parity (fresh session)

The referee convolves in float (`Candidate::render`), but the live Cabinet clamps each sample back to i16. On the dev baseline, applying the unscaled saved IR to the player's pre-cab render would clip 15.60% / 19.78% / 16.67% / 21.82% of samples on Marshall / Mesa / Plexi / chain (12 items each); on Guitar-TECHS P3, 40.45% / 51.31% / 47.73% on Micamp / separated Micamp / chain. Diagnostic: `cd ~/gva_agents/tone/structure && OPENBLAS_NUM_THREADS=1 ~/gva/venv/bin/python headroom.py ../data/dev-base-s1 ../data/techs-base-s1`. An empirical -1.94 dBFS ceiling measured on the stand-in still clips as much as 5.00% on average on the different player DI. The fresh session will measure a deterministic FIR headroom trim and test the actual saved Cabinet, not change the float referee to manufacture an improvement. This is independent of search/IR shape. Leave `tone/matching.rs`'s new export helper and the single `save_presets` write call to the fresh session.

The export fix is frozen before looking at any new result on the standard 12. `write_cabinet_match` attenuates the whole IR by `0.999 / sum(abs(taps))` only if that sum exceeds 1. Unlike normalizing to the largest individual tap, this bounds the output for *any* i16 guitar signal. Only IRs written by `save_presets` are changed (both search and preset + match); the levels that drive the nonlinear pedals, EQ shape, target generation, ideal float rendering and all search/score math are unchanged. Re-estimate an old preset to regenerate its IR. The tradeoff is playback level: on these dev sets mean pad was 17.1–20.0 dB, resulting group-mean RMS −15 to −26 dBFS, quietest excerpt −41 dBFS. Raise the listening volume **after** the chain, not the input gain. Previously saved files aren't rewritten.

Actual live Cabinet (WAV loaded into `PedalChain`, original i16 pre-cab samples, aligned by its measured 1,023-sample latency), same `features::plain_distance` against clean truth, 12 items per line. This is a separate playback metric, **not** a new ideal-estimator win. No trim vs bounded trim, and bounded trim wins/12:

| Development target | Float referee | Old saved | Fixed saved | Wins | Samples at i16 rails, old → fixed |
|---|---:|---:|---:|---:|---:|
| EGDB Marshall | 6.40 | 7.85 | 6.41 | 10 | 15.66% → 0% |
| EGDB Mesa | 6.35 | 9.85 | 6.36 | 12 | 19.85% → 0% |
| EGDB Plexi | 6.76 | 7.92 | 6.78 | 8 | 16.73% → 0% |
| EGDB chain | 5.76 | 8.28 | 5.79 | 10 | 21.89% → 0% |
| Guitar-TECHS micamp | 5.34 | 9.60 | 5.33 | 11 | 40.59% → 0% |
| Guitar-TECHS sep-micamp | 6.96 | 10.70 | 6.95 | 10 | 51.49% → 0% |
| Guitar-TECHS chain | 4.64 | 10.61 | 4.64 | 12 | 47.89% → 0% |

Reproduce on Spark: from `~/gva_agents/tone/structure`, run `bash probe.sh dev cabinet && bash probe.sh techs cabinet && python3 cab_summary.py dev-cabinet.tsv techs-cabinet.tsv`. This also reports max-frequency-gain (passive) and stand-in-peak trims, which still hit the rails on unknown DIs. The independent test `a_saved_match_plays_the_fitted_filter_without_clipping` exercises identity and a signed, overlapping FIR on a full-scale player signal through the real Cabinet. Release build and workspace tests passed on Spark with this fix (426 non-ignored core tests in the isolated checkout).

## Resumed investigation (18:08 BRT)

The baseline and development dumps above are complete; the untracked `structure.rs` was present on resumption. Do not tune on the 12 standard items. Continue from the cached fits, not another copy of the unchanged baseline. Two distinct hypotheses: (1) estimate the final cabinet from mean **band amplitudes** rather than mean dB (averaging dB overweights near-silent tails); (2) use the notes and the wet recording together to better constrain an editable chain, rather than simply adding more pedal knobs. For any learnt excitation or response prior, fit only on Guitar-TECHS P1/P2; reserve P3 as a cross-player development check. Experiment scripts and intermediates for this continuation go under `tone-out/transfer/` and the Spark's `tone/transfer/`. Only a frozen recipe goes to the standard EGDB 12, with the legacy preset + match comparator unchanged.

### Development decisions, 18:34 BRT

- Wet signal + extracted-note harmonic source is **not** shipping. A 3,888-byte analytic source prior (amplitudes/decays only, measured on 267 isolated Guitar-TECHS P1/P2 notes; no stored audio or phases) was tested through exactly the same fixed pedals/head gain. Only the final EQ changed. Old vs new mean dB: dev Marshall 6.404 → 7.556, Mesa 6.346 → 7.636, Plexi 6.755 → 6.925, chain 5.756 → 7.037; P3 micamp 5.340 → 6.424, separated micamp 6.956 → 7.869, chain 4.642 → 5.683. 19 wins / 3 ties / 62 losses across 24 performances × multiple rigs, not 84 independent songs. Calibrating the existing pluck on the same independent P1/P2 scales/chords explained the apparent stem-only benefit of calibrating the new model. Exact protocol and replay: `cd ~/gva_agents/tone-out/harmonic && bash reproduce.sh` (`RESULTS.txt`, `native.tsv`; native `plain_distance` replay of six methods; max difference from Python 0.00096 dB). No pluck weights changed.
- First surviving improvement: measure the winning chain's cabinet from **mean band amplitude**, not mean dB, in each of the same 40 bands / same target-active frames. Loud notes now inform the cabinet more than near-silence. The EQ for ranking factory presets, template search objective, colour calibration, published preset + match comparator and float referee remain unchanged. Power-pooling sweep on the frozen dev fits: `cd ~/gva_agents/tone && OPENBLAS_NUM_THREADS=1 ~/gva/venv/bin/python cab_probe.py data/dev-base-s1 data/dev-pool.json` (repeat for `techs`). `pool0.5_1` = average amplitude then ratio, full strength. Old → pooled dev (n=12 each) 6.40 → 6.37 Marshall, 6.35 → 5.74 Mesa, 6.75 → 6.39 Plexi, 5.76 → 5.34 chain; P3 5.34 → 5.23 micamp, 6.96 → 5.87 separated micamp, 4.64 → 4.67 chain. The much quieter saved i16 IR is still applied only at export; this change is to the actual float transfer curve. Rust release build and non-ignored workspace tests passed on Spark (432 passed, 16 ignored); running the native development benchmark before the held-out comparison.
- Further development probes: does requiring the *same* cabinet across different registers and playing levels help select the editable pedal structure? Does a gentle loudspeaker-bandwidth prior transfer better than a flat prior? Do not replace the fitted template unless the selector also generalises across the independent data. A second EGDB development split for replication (not the published test) is `sorted(remaining note paths after the original dev + standard 12)[::2]`; its targets use the same seed-7 generation order. No decisions from the standard 12.

## Execution

The Spark has both manifests and all referenced audio/labels. Rust 1.100.0 (AArch64, official distribution SHA-256 verified), Cargo's locked registry artifacts, and Ubuntu's `libasound2-dev=1.2.11-1build2` headers/linker symlink are private under `~/gva_agents/tone`; no administrator changes or GPU use. `source ~/gva_agents/tone/env-tone.sh` sets the private paths and enters `repo/`; `CARGO_BUILD_JOBS=6`.

Unmodified baseline reproduced on Spark, 17:38 BRT. Command (private env sourced; `P=$HOME/.cache/gva_test/prepared`):

```sh
GVA_TONE_MANIFEST="$P/eval_egdb.tsv" GVA_TONE_STEMS="$P/eval_mix_bsrofo_sw.tsv" \
GVA_TONE_STEMS_ONLY=1 GVA_TONE_LIMIT=12 GVA_TONE_ORACLE=0 GVA_TONE_SECS=12 \
GVA_TONE_GENS=30 GVA_TONE_FLOOR=80 GVA_TONE_PRIOR=1 \
  cargo test --locked --release --workspace --exclude guitar_android tone::eval::eval_tone -- --ignored --nocapture
```

| 12 targets each | dry DI | nearest preset | preset + match | old search | wins vs preset + match |
|---|---:|---:|---:|---:|---:|
| Random chain | 7.34 | 8.25 | 6.45 | 5.55 | 10/12 |
| Marshall | 6.82 | 7.02 | 6.16 | 6.22 | 6/12 |
| Mesa | 7.71 | 8.15 | 5.84 | 5.78 | 5/12 |
| Plexi | 6.77 | 8.84 | 6.86 | 6.45 | 7/12 |
| Marshall from stem | 6.84 | 7.07 | 5.79 | 5.90 | 6/12 |

All 60 cases in 294.57 s (4.91 s/case including scoring and fixture work); matches the published baseline to 0.02 dB. Raw log: `tone-out/baseline-test.log` on laptop, `tone/logs/baseline-test.log` on Spark. The ignored benchmark now supports `GVA_TONE_DUMP` for an explicitly requested development-only dump (true-DI renders and clean references kept away from fitting), reports strict unrounded paired preset wins and times the estimate alone. `GVA_TONE_SEED` varies CMA-ES without altering synthetic targets.
