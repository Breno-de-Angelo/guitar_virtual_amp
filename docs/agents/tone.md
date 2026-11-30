# Tone estimation — agent/tone

Worktree base `319ac4c`, 2026-11-30 (BRT). Scope: the editable tone estimate, not transcription, separation, or the pluck model. No audio, models, or data belong in this branch.

## Protocol fixed before experimentation

- Referee: existing `tone::eval::eval_tone` and `features::plain_distance`, 48 kHz, loudest 12 s, labeled notes, true DI rendered through the returned chain for scoring only. Fixed target RNG 7; CMA-ES seed 1, population 16, 30 generations, floor 80 dB and preset prior 1. `GVA_TONE_ORACLE=0` skips the additional true-DI estimator, not the true-DI score. The separated Marshall estimate sees only the stem and is scored against the clean Marshall. Preserve the excerpt, targets, factory-preset comparator, and referee metric across runs.
- Final evaluation: all 12 DI items with a BS-RoFormer Marshall stem in the standard manifests, in the harness's lexicographic order: `105,125,145,165,185,205,225,25,45,5,65,85`. No tuning on these recordings. Run the unchanged baseline first. Report paired means and item wins per group (against the old search and preset + match), not just the synthetic chain average.
- Development: from the 48 EGDB DI note paths, remove all 12 above. Sort the remaining paths lexicographically, select `[::3][:12]`: `10,115,135,150,170,190,200,220,240,40,60,80`. No refitting `pluck` or its DI EQ on EGDB. Optional independent stem check: Guitar-TECHS micamp and its BS-RoFormer stem. Its `music-directinput` is the scoring DI, never an estimator input.
- Compare a compact family of editable pedal chains with the fixed-template search. In particular, test drive-dependent filtering *before* a nonlinear pedal (distinct from fitting an unsaved five-point pickup EQ); and whether fitting a cabinet from energetic band observations transfers better from the pluck than averaging dB over all frames. Keep only evidence-backed changes, with the old method as fallback if no convincing win. Target <60 s/track; perfect labels and spectral error alone do not establish perceptual quality.

## Concurrent work coordination (17:36 BRT)

Two tone CLI sessions are live in this worktree (the resumed 17:31 session and the fresh 17:32 session). Please keep both sessions' changes intact, stage specific files, and use this handoff to coordinate. The resumed session owns its existing baseline/dev builds, `eval.rs` diagnostics and cabinet-match experiments. The fresh session is independently testing *editable pedal-chain structures* on the disjoint development material under `tone-out/structure` and `~/gva_agents/tone/structure` on Spark; it will not overwrite the other session's code, remote `repo` or logs. Please leave `tone/structure.rs` to the fresh session and do not begin a duplicate structure search. We will integrate only a validated combination and report a single final comparison. Neither session should stop the other process.

## Execution

The Spark has both manifests and all referenced audio/labels. It initially lacked Rust and ALSA headers. Provisioning Rust 1.100.0 and the ALSA development files in `~/gva_agents/tone` only; no administrator changes or GPU use. Builds, logs and intermediate artifacts stay outside git. Deadline: stop new long runs by 20:15, complete handoff by 20:35 BRT.
