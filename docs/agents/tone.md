# Tone estimation — final handoff, 2026-11-30 BRT

Branch `agent/tone`, base `319ac4c`. Keep the recorded-tail reverb limit, amplitude-pooled match cabinet, and i16 cabinet headroom fix. Across the three outside amps on the standard 12 performances, averaged over two search seeds, the unchanged referee improves by **0.411 dB**; 9/12 performances improve. The large structure bank is an **ignored benchmark only**. Keep offering both saved presets: on separated Marshall stems the new mean is lower but it beats the factory preset + match on only 5/12 songs. With notes actually transcribed from those stems there is no demonstrated improvement over the old float estimator.

Only `guitar_core/src/tone/` and this handoff changed. No audio, models, data, dependencies, UI, transcription, shared roadmaps or papers changed in the branch. No pushes. Production commits: `3382c0a` (saved Cabinet headroom), `447eb99` (pooled match), `d1ccc63` (recorded-tail constraint, preserving the original exact-DI path). The earlier interrupted sessions' baseline, export fix and probes were preserved; their original candidate bank is now the repeatable test-only `eval_structure_bank`.

## Follow-up protocol frozen at 20:04 BRT

Measure the existing optional guitar calibration on the 12 separated Marshall inputs, using the already extracted full-stem GAPS notes and app velocities. Keep the estimator at `11c0bc8`. Simulate a one-minute clean take by concatenating whole **development DIs in frozen lexicographic order**, stopping after first reaching 60 s (`10,115,135,150`, chosen only by duration); run `transcribe::calibrate_guitar` once on that separate take. No target DI or target labels for fitting. Matched control = the same frozen estimator without calibration. Score **both** the search and the chosen factory preset + match after each fit using the same clean reference, true-DI excerpt, 30 generations, seeds 1 and 17. Primary question: does calibration lower the search's error with realistic notes, and does it beat the *equally calibrated* factory comparator? Do not change a knob, select a seed, or change production behavior on these items. Add the missing equally calibrated preset comparator to the ignored benchmark so later investigations can reproduce it. As a separate diagnostic, compute the same frozen seed-1 calibrated/uncalibrated contrast with the original **labeled** notes. That isolates whether the calibration result depends on transcription; it is not a basis for picking a curve or a setting.

The measured take was 77.551 s, 257 GAPS notes, playing RMS 0.05419 (the app would suggest +5.32 dB input gain). Its colour has 40 bands, 25 nonzero, −9.00…+8.58 dB; JSON SHA-256 `1fee22623f326436f159e66ba2b6a241bb944e6b492bb7aedc3bacfed3756058`. This experiment measures **colour**, not interface gain: both referee arms normalize their player input identically. No stored calibration was written to app settings. The score table now includes the preset selected and matched in the *same calibrated estimate*, not merely the old preset given a different IR. Optional `GVA_TONE_ROWS` writes round-trip per-item scores without overwriting other results; `GVA_TONE_GROUP` leaves the per-item target RNG order unchanged.

To replay on Spark with the observed notes (use `GVA_TONE_SEED=17` for the second seed or `prepared/eval_egdb.tsv` and `eval_mix_bsrofo_sw.tsv` for the labeled-note control):

```sh
source ~/gva_agents/tone/env-tone.sh
ROOT="$HOME/gva_agents/tone"; OBS="$ROOT/transfer/observed-notes"
GVA_TONE_MANIFEST="$OBS/manifest.tsv" GVA_TONE_STEMS="$OBS/stems.tsv" \
GVA_TONE_GROUP=sep-Marshall GVA_TONE_STEMS_ONLY=1 GVA_TONE_LIMIT=12 \
GVA_TONE_ORACLE=0 GVA_TONE_SEED=1 GVA_TONE_GENS=30 GVA_TONE_SECS=12 \
GVA_TONE_FLOOR=80 GVA_TONE_PRIOR=1 \
GVA_TONE_CALIBRATION_FILE="$ROOT/calibration/measured-colour.json" \
GVA_TONE_ROWS="$ROOT/calibration/replay-$(date +%s).tsv" \
  cargo test --locked --release --workspace --exclude guitar_android tone::eval::eval_tone -- --ignored --nocapture
```

## Standard held-out result

`eval_tone`, **12 items per group**, 48 kHz mono, loudest 12 s of the observed target, labeled notes through the unmodified pluck for estimation, true DI played through the resulting chain for scoring. For the stem the estimator sees only the separated Marshall; the score uses the clean aligned Marshall. Primary = `features::plain_distance`, original loudness-normalized, two-resolution mean absolute log-band error in dB, lower is better. Pairs check case sets, exact excerpts, identical observed/clean waveforms, input levels and non-reverb pedals. Factory comparator, search budget, target RNG and excerpts are unchanged. “Wins” are strictly smaller *unrounded* scores.

| Target | Preset + match | Seed 1: old → new dB | New wins vs old | Wins vs preset, old → new | Seed 17: old → new dB | New wins vs old | Wins vs preset, old → new |
|---|---:|---:|---:|---:|---:|---:|---:|
| Random app chain + cab | 6.45 | 5.549 → 5.331 | 8/12 | 10 → 11 | 5.644 → 5.440 | 8/12 | 9 → 10 |
| EGDB Marshall | 6.16 | 6.217 → 6.036 | 7/12 | 6 → 6 | 6.285 → 6.079 | 7/12 | 5 → 5 |
| EGDB Mesa | 5.84 | 5.782 → 5.125 | 9/12 | 5 → 9 | 5.544 → 5.029 | 10/12 | 7 → 10 |
| EGDB Plexi | 6.86 | 6.451 → 6.000 | 7/12 | 7 → 10 | 6.442 → 5.984 | 7/12 | 8 → 10 |
| Marshall from BS-RoFormer stem | 5.79 | 5.896 → 5.650 | 6/12 | 6 → 5 | 5.784 → 5.615 | 6/12 | 7 → 5 |

The three clean outside amps together: **6.15 → 5.72 dB** at seed 1; **6.09 → 5.70 dB** at seed 17. Against preset + match, 25/36 outside-amp renders win at either seed (old: 18/36 and 20/36). These are repeated measures on the same guitars, not 72 independent performances. Paired bootstrap, first averaging the three amps × two seeds *within each of the 12 performances*, then resampling the performances 10,000 times (RNG 7): mean new-minus-old −0.4114 dB, percentile 95% interval [−0.7595, −0.1090]. This quantifies song variability in this small set, not generalization to different players.

Secondary diagnostic, **not the referee and not listening scores**: L2 distance of unit-energy A-weighted linear STFT magnitudes, 60 Hz–16 kHz, Hann FFT 512/2048/8192 with N/4 hop, averaged across resolutions. Lower is better; unlike mean dB it emphasizes loud partials.

| Target | Seed 1: old → new (wins) | Seed 17: old → new (wins) |
|---|---:|---:|
| Chain | 0.5225 → 0.5206 (8/12) | 0.5323 → 0.5301 (8/12) |
| Marshall | 0.5139 → 0.5043 (10/12) | 0.5212 → 0.5094 (11/12) |
| Mesa | 0.4904 → 0.4762 (9/12) | 0.4748 → 0.4645 (9/12) |
| Plexi | 0.5076 → 0.5036 (8/12) | 0.5053 → 0.5002 (8/12) |
| Separated Marshall | 0.5119 → 0.5032 (9/12) | 0.5236 → 0.5215 (8/12) |

## What the player gets

- The three-voicing CMA-ES and preset prior still set the front-end drive, compression, delay and proposed room. Reverb was often filling notes the pluck damped too early; several false fits chose room feedback 0.95 (~3.8 s RT60). `tone/ambience.rs` constrains the **actual editable Reverb mix** using the return energy that the observed recording's quiet bands can support. Four parallel combs, incoherent first-pass power 1/4, average traversal 28 ms with the fitted damping/feedback, initial delay ~40 ms. Subtract estimated reflected power before using a frame as new excitation, so a genuinely reverberant target doesn't excite the room twice. Across 150 Hz–8 kHz: observed power over ±1 hop, 5th percentile of observed/return amplitude over credible returns (within 35 dB of each band's peak return), lower quartile across bands, 2× amplitude allowance. It never increases mix; below the template's existing 2%-wet switch-off point the pedal is omitted. It lowered mix on 20/60 standard cases at seed 1 (one omission). It does not remove real ambience just because the recording is dense or too short to measure.
- Re-render the **surviving** chain and fit the cabinet to `20 log10(mean target band amplitude / mean render band amplitude)` on the target's active frames, finest FFT/40 bands, centered and limited to ±18 dB. The dB loss for optimization and `plain_distance` for scoring stay intact. The returned settings, pedals, comparison distance and cabinet refer to the same final chain. `estimate_from_transcription` (including calibrated guitars) and `estimate_from_notes` use this stand-in fit. `estimate` with an actual paired DI, guitar calibration and the alternative factory preset's fit retain their original algorithms. No pluck weights changed.
- `save_presets` pads both exported IRs by `0.999 / sum(abs(taps))` only when the sum exceeds 1. The live Cabinet converts to i16; previously an EQ boost became another distortion stage. This bound holds regardless of the player's waveform, unlike a peak measured on the pluck. It does **not** change the ideal float score, pre-amp gain, or cabinet frequency shape. Existing presets are not rewritten: re-estimate to regenerate their IRs. Output can be quieter; compensate **after** the chain, not by turning up the guitar input.

Full saved-preset verification, standard 12 at seed 1: scratch `XDG_DATA_HOME`, actual `save_presets` and JSON reload, check both song/artist/track tags and actual cabinet WAVs. Play original DI at the live reference RMS through the entire i16 chain (including its clean input stage), 256-sample blocks, compensate only the Cabinet's measured 1,023-sample latency. Legacy = old fitted chain with its original untrimmed IR. These are *playback* gains, separate from the float-estimator gains above.

| Target | Legacy full → new full dB | New ideal float | Full-chain wins | Samples at rails, old → new | New output RMS dBFS |
|---|---:|---:|---:|---:|---:|
| Chain | 8.516 → 5.338 | 5.331 | 11/12 | 18.38% → 0% | −19.2 |
| Marshall | 7.039 → 6.068 | 6.036 | 10/12 | 4.85% → 0% | −24.9 |
| Mesa | 8.743 → 5.134 | 5.125 | 12/12 | 15.34% → 0% | −22.6 |
| Plexi | 7.683 → 6.016 | 6.000 | 11/12 | 11.03% → 0% | −21.2 |
| Separated Marshall | 7.144 → 5.649 | 5.650 | 10/12 | 13.34% → 0% | −24.2 |

Earlier fixed-rig playback ablation (no new estimator involved): same old i16 pre-cab inputs, actual Cabinet, old vs bounded IR. Dev Marshall/Mesa/Plexi/chain: 7.85→6.41 / 9.85→6.36 / 7.92→6.78 / 8.28→5.79 dB, wins 10/12/8/10 out of 12 respectively. P3 micamp/sep-micamp/chain: 9.60→5.33 / 10.70→6.95 / 10.61→4.64, wins 11/10/12. Mean pad 17.1–20.0 dB on those sets, quietest whole excerpt −41 dBFS. A stand-in-peak trim still clipped up to 5.00% on average on an unknown DI. `eval_saved_cabinet` reproduces the single-Cabinet ablation; `transfer/scripts/live_preset.sh` runs the full-chain check above.

## Development, replication and realistic notes

Protocol fixed at `5403c93`, before tuning. Standard 12: `105,125,145,165,185,205,225,25,45,5,65,85`. Dev: sort the 48 EGDB DI note paths lexicographically, remove those 12, take `[::3][:12]`: `10,115,135,150,170,190,200,220,240,40,60,80`. Cross-player dev check: Guitar-TECHS P3 music 01–12 with true micamp/BS-RoFormer targets. Synthetic targets use RNG 7; changing the CMA seed does not change the targets. The synthetic rig draws repeat by position across splits. No fitting `pluck` on EGDB. Any learned-source experiment was trained only on P1/P2. Freeze reverb and cabinet rules before evaluating the replication split `sorted(remaining paths after dev + standard)[::2]`: `100,120,140,155,175,195,210,230,30,50,70,90`. No subsequent tuning on replication or standard items.

| Split / target | Old → frozen dB | New wins vs old | Wins vs preset, old → new |
|---|---:|---:|---:|
| Dev Marshall | 6.404 → 5.863 | 10/12 | 9 → 11 |
| Dev Mesa | 6.346 → 5.262 | 9/12 | 7 → 11 |
| Dev Plexi | 6.755 → 5.773 | 10/12 | 10 → 11 |
| Dev chain | 5.756 → 4.918 | 10/12 | 9 → 10 |
| P3 micamp | 5.340 → 4.996 | 7/12 | 9 → 9 |
| P3 separated micamp | 6.956 → 5.697 | 11/12 | 6 → 8 |
| P3 chain | 4.642 → 4.564 | 5/12 | 10 → 11 |
| Replication Marshall | 6.223 → 6.259 | 6/12 | 8 → 7 |
| Replication Mesa | 5.569 → 5.242 | 7/12 | 9 → 9 |
| Replication Plexi | 6.051 → 6.084 | 6/12 | 8 → 7 |
| Replication chain | 5.457 → 5.370 | 8/12 | 10 → 10 |

Replication outside-amp mean: 5.948→5.862 dB, driven by Mesa, **not** a uniform win on new songs. It satisfied the predeclared gate (outside-amp mean and synthetic mean improve). On the standard set, fixed counterfactual ablations explain why neither component alone suffices: at seed 1, Marshall old / pooled cabinet alone / room alone / both = 6.218/6.398/5.880/6.036 dB; separated Marshall = 5.896/5.680/6.127/5.650. Same analysis for every group and both seeds is in `transfer/logs/factorial-all.log` (`scripts/factorial.py`, Python replica within ~0.001 dB of native). No per-amp or per-dataset method switch.

**Actual note errors matter.** For a separate frozen seed-1 test, transcribe the entire observed separated Marshall stem with `transcribe::guitar_notes` (GAPS ONNX, SHA-256 `8b3b3dbe3758bcc6076d068138d25fc7d41cf77e3e1da158c8c3ed8ef22411c2`, tract on CPU), then use the app's `0.4 + 0.6 × amplitude` stand-in velocity. No source DI or label during transcription. Same 12 items and clean scoring targets. Float estimate: **5.810 old → 5.979 new**, only 6/12 improved; weighted 0.5054→0.5057. The factory + match using those same noisy notes scored 6.16 dB; wins against it went 8→9/12. This does not establish a gain on actual transcribed stems. To separate the export fix from the fit, replay those same pre-cab signals through the live Cabinet: **6.634 dB legacy untrimmed → 5.988 new trimmed**, 10.736% → zero samples at the i16 rails. Merely padding the *old* fit would give 5.812 dB; the end-to-end Cabinet improvement here is due to avoiding clipping, not a better note-driven estimate. Reproduce with `eval_saved_cabinet` using `GVA_TONE_DUMP=.../transfer/{old,new}-observed` separately (`logs/cab-{old,new}-observed.log`). Only the separated row of this alternate manifest represents those notes' input. This is a stem-level check, not a claim about whole-song multitrack separation.

## Why not ship a bigger rack?

All gear alternatives used the app's real pedals. Fitting/ranking used only the proxy and observed target. Any “oracle” below is a *scoring-only* selection using the true DI, unavailable to the estimator. Each group contains 12 performances.

- First 44-rig bank (input level ×0.5/1/2, mid/low emphasis, rectified component via Octaver, simple amp channels, fitted time effects or none): legacy fit / minimum proxy distance / oracle = 6.40/6.50/5.48 Marshall, 6.35/6.33/5.21 Mesa, 6.76/6.64/5.04 Plexi, 5.76/5.78/4.88 chain; P3 micamp 5.34/5.65/3.43, sep 6.96/7.08/5.15, chain 4.64/4.84/3.59. More freedom fits the wrong guitar. Reproduce in Spark `tone/structure`: `bash probe.sh dev && python3 summarize.py dev-bank.tsv` (also `techs`). Chord intermodulation, spectral flatness and envelope alternatives are in that directory; no reliable selector.
- Second 45-rig bank (the recovered `structure.rs`), amplitude-pooled cab on every rig: base / base without reverb / proxy choice / oracle = **6.370/6.064/6.341/5.583** Marshall, **5.742/5.241/5.697/4.868** Mesa, **6.390/6.103/6.491/5.304** Plexi, **5.343/4.785/5.403/4.498** chain. P3 micamp 5.234/4.851/5.304/3.500, sep 5.871/5.680/5.812/4.610, chain 4.669/4.485/4.809/3.580. Removing the compressor did almost nothing. Modulation distributions, local time-insensitive distances and EQ agreement across registers/playing levels did not select broadly better rigs. `eval_structure_bank` checks that both base pre-cab renders match the cached pluck and DI sample-for-sample. Research descriptors: `cd ~/gva_agents/tone/transfer && bash scripts/probe.sh && python3 scripts/summary.py texture`.
- Omitting all reverbs improved the development means, but lost genuine wet rooms. A conservative energy check was selected using five excitations (irregular strikes + four dev performances), three feedbacks 0.55/0.8/0.94, four true mixes 0/0.10/0.25/0.45, and **two** room types (actual app, independent exponentially decaying diffuse IR). The frozen rule preserved nonzero true mix within 0.01 on **45/45 app, 43/45 diffuse** controls; rapid dry stops ruled out the long room. Simply feeding the already-wet target through another reverb was too strict: on true mix 0.45 it retained only 0.165 app / 0.214 diffuse on average. Spark `transfer`: `bash scripts/decay.sh dev techs && bash scripts/energy.sh`; `energy-controls.tsv`, column index 6 of the eight evidence variants, 2× amplitude allowance. The early dev ablation rounded to six candidate mix fractions; the final evaluator uses the continuous knob.
- An actual editable, gain-balanced pre-drive EQ, fitted from half the required cab curve and bounded at ±6 dB, changed the three outside amps from 6.167→6.180 (6/12 performances better; paired bootstrap change −0.112…+0.122 dB). P3 micamp 5.234→5.363; inverse/post-amp controls found no transferable advantage. Laptop `cd ~/gva_agents/tone-out/preamp && bash reproduce.sh`; `RESULTS.txt`, `compact.tsv`.
- A 3,888-byte sample-free harmonic/decay prior from 267 P1/P2 Guitar-TECHS isolated notes worsened **all seven** dev group means (19 wins, 3 ties, 62 losses). Legacy→harmonic Marshall/Mesa/Plexi/chain 6.404→7.556 / 6.346→7.636 / 6.755→6.925 / 5.756→7.037; P3 micamp/sep/chain 5.340→6.424 / 6.956→7.869 / 4.642→5.683. Laptop `cd ~/gva_agents/tone-out/harmonic && bash reproduce.sh`; `RESULTS.txt`, `native.tsv`. No new source model or coefficients shipped.
- A 25% pull towards a fitted bandpass speaker prior helped EGDB but hurt P3 micamp 5.234→5.530 and chain 4.670→4.867. No domain switch. Spark `transfer`: `OPENBLAS_NUM_THREADS=1 ~/gva/venv/bin/python scripts/speaker.py && python3 scripts/summary.py speaker`; confidence variants `scripts/confidence.py`. Original amplitude sweep: from Spark `tone`, `OPENBLAS_NUM_THREADS=1 ~/gva/venv/bin/python cab_probe.py data/dev-base-s1 data/dev-pool.json` (also `techs`). `pool0.5_1` alone gave dev Marshall/Mesa/Plexi/chain 6.37/5.74/6.39/5.34, P3 micamp/sep/chain 5.23/5.87/4.67.

## Reproduction, runtime and next steps

Spark CPU only, 20 cores, AArch64 Rust 1.100.0. `source ~/gva_agents/tone/env-tone.sh` selects the private toolchain, locked registry and ALSA headers, sets `CARGO_BUILD_JOBS=6` and enters the private repo. No system install or GPU use. The unchanged baseline ran first: 60 cases in 294.57 s. In chain/Marshall/Mesa/Plexi/sep order: dry DI 7.34/6.82/7.71/6.77/6.84, bare nearest preset 8.25/7.02/8.15/8.84/7.07, nearest + match 6.45/6.16/5.84/6.86/5.79, old search 5.55/6.22/5.78/6.45/5.90. This is within 0.02 dB of `ROADMAP.md`. `a68cc4a` added ignored-test instrumentation only; its baseline binary is `~/gva_agents/tone/base-tests`, SHA-256 `f8c7d95a78a898c322b38f3bb68a55690e0780a21c921730b5ab31a84717b0ba`.

Standard command (choose a fresh dump path, repeat with seed 17; no real DI given to the fit):

```sh
P="$HOME/.cache/gva_test/prepared"
export GVA_TONE_MANIFEST="$P/eval_egdb.tsv" GVA_TONE_STEMS="$P/eval_mix_bsrofo_sw.tsv"
export GVA_TONE_STEMS_ONLY=1 GVA_TONE_LIMIT=12 GVA_TONE_ORACLE=0 GVA_TONE_SECS=12
export GVA_TONE_GENS=30 GVA_TONE_FLOOR=80 GVA_TONE_PRIOR=1 GVA_TONE_SEED=1
export GVA_TONE_DUMP="$HOME/gva_agents/tone/transfer/new-s1"
cargo test --locked --release --workspace --exclude guitar_android tone::eval::eval_tone -- --ignored --nocapture
GVA_TONE_BASE="$HOME/gva_agents/tone/transfer/old-s1" cargo test --locked --release --workspace --exclude guitar_android eval_tone_pair -- --ignored --nocapture
cargo test --locked --release --workspace --exclude guitar_android eval_saved_cabinet -- --ignored --nocapture
```

- Exact run launchers on Spark under `~/gva_agents/tone/transfer/scripts/`: `old_referee.sh` (both baseline seeds), `repl_base.sh`, `frozen_dev.sh`, `heldout.sh`, `notes.sh` + `observed_fits.sh` (actual notes), `live_preset.sh` (JSON + full live chain), `finish_extras.sh` (listening and full-track timing). `cd ~/gva_agents/tone/transfer && python3 scripts/report.py dev techs repl s1 s17 observed` checks per-case pairings, counts and latency. `bash scripts/bank_check.sh` runs the committed ignored bank on the original dev and P3 dumps without another search. Logs also copied to laptop `~/gva_agents/tone-out/transfer/logs/`; large WAV dumps remain private on Spark. Earlier experiment history is retained in `git show 324270f:docs/agents/tone.md`.
- Mean estimate-only wall time on the standard 60 cases: **6.78 s/track** (seed 1), **7.02 s** (seed 17); even the longest complete case, *including* scoring/exports, rounded to 8/9 s respectively. No speedup claim across varying machine loads. `long_track.rs` times the app's `estimate_from_transcription` from full audio, not just the excerpt: a 240 s repetition of P3 micamp 01, 778 notes, default 20 threads, 1,461 scored candidates: **10.609 s** including stand-in generation; process peak 778,532 KiB. This isn't a separation or transcription latency measurement.
- `cargo build --locked --release --workspace --exclude guitar_android` and `cargo test --locked --release --workspace --exclude guitar_android` passed on Spark: **439 passed, 0 failed, 18 ignored**. Separately ran the ignored tone referee, paired distance, actual Cabinet and 45-rig tests on real fixtures. New tests cover known amplitude ratios, EQ bounds, silence/short inputs, sparse dry strikes vs true app and diffuse tails, preservation of paired-DI and factory paths, final chain/settings/EQ parity, and exported i16 headroom. Desktop/core workspace on Linux verified; no Android build or human listening ratings claimed.
- For listening: `~/gva_agents/tone-out/transfer/listening/` on the laptop contains **five preselected, blind** reference/A/B trials (15 level-matched FLACs). Open `reference.flac`, then A/B; keep `answer-key.tsv` closed until rating. One group per case, selected before seeing holdout scores: `105_chain`, `145_Marshall`, `185_Mesa`, `225_Plexi`, `45_sep-Marshall`. These compare the actual Cabinet stage on each rig's pre-cab player signal (legacy IR vs new saved IR), compensated for latency and equalized **only in overall RMS** with a common peak ceiling. Recreate with `bash scripts/listen.sh` on Spark. Nothing in the listening pack is in Git.
- Next: collect listening judgments on those pairs and test a new held-apart set with *transcribed* parts/bleed, not only aligned labels. Measure fit vs the player's calibrated DI on those same songs and keep the calibrated preset comparator fair. The replication and observed-note reversals argue against choosing cabinet strength or adding pedal types on these 12. No blind listening or comparison on personal-use commercial recordings was performed.

## Post-merge re-run with the five new factory boards (finish task, 2026-12-01)

The pedals merge added five factory boards (Velvet Fuzz, Touch Funk, Tidal Tremolo, Surf Tank, Presence Carve), so `preset_candidates` went from 18 to 23 eligible presets. They feed both the nearest-preset comparator and the search prior. The standard command above was re-run on the integration branch (`3a12158` code + the test-only knob below), laptop x86-64, both seeds, all 60 cases each; per-case rows were compared with this agent's `new-s{1,17}.log` (same items, groups and targets; the old values are the log's two-decimal figures).

| Group | Search, agent/tone → now (s1) | (s17) | Preset + match, agent/tone → now | Search beats preset + match s1 / s17, old → now | New board chosen as nearest |
|---|---:|---:|---:|---:|---:|
| chain | 5.332 → 5.378 | 5.440 → 5.410 | 6.455 → 6.341 | 11 → 10 / 10 → 10 | 3/12 |
| Marshall | 6.035 → 6.130 | 6.079 → 6.154 | 6.156 → 6.140 | 6 → 5 / 5 → 5 | 2/12 |
| Mesa | 5.127 → 5.094 | 5.027 → 5.041 | 5.843 → 5.803 | 9 → 9 / 10 → 10 | 2/12 |
| Plexi | 6.001 → 5.952 | 5.985 → 6.102 | 6.863 → 7.329 | 10 → 11 / 10 → 10 | 3/12 |
| sep-Marshall | 5.647 → 5.622 | 5.614 → 5.586 | 5.786 → 5.888 | 5 → 7 / 5 → 7 | 2/12 |

Outside amps (36 renders): search 5.721 → 5.725 dB (seed 1), 5.697 → 5.766 (seed 17); preset + match 6.287 → 6.424 (it is deterministic, identical at both seeds). On the 12/60 cases where a new board was the nearest preset, preset + match went 6.185 → 6.445 and the search 5.646 → 5.831 (seed 1). `eval_saved_cabinet` on the new seed-1 dumps: saved i16 vs float within 0.008 dB per group, 0% samples at the rails.

Decision, made on the development split (not on the items above): `GVA_TONE_ITEMS=10,115,135,150,170,190,200,220,240,40,60,80`, `GVA_TONE_STEMS_ONLY=0`, `GVA_TONE_LIMIT=48`, seed 1, all 23 candidates vs the old 18 (`GVA_TONE_EXCLUDE_PRESETS="Velvet Fuzz,Touch Funk,Tidal Tremolo,Surf Tank,Presence Carve"`, a `cfg(test)`-only knob in `tone::preset_candidates`). Search on the three outside amps 5.647 vs 5.647 dB (23 renders better, 13 worse with the new boards), chain 4.863 vs 4.880; preset + match on the amps 7.772 vs 7.747 (+0.025 dB, 4 better / 6 worse of 36), chain 7.166 vs 7.203. The new boards don't hurt the search and change preset + match by less than 0.03 dB on dev, so they stay in the candidates. The held-out Plexi preset + match loss (+0.47 dB, driven by Velvet Fuzz picks) is not reproduced on dev and is recorded here rather than tuned away. Logs, rows and the launcher (`tone_run.sh`, `compare.py`) are in `~/gva_agents/finish-out/tone/`.

## Result of the protocol frozen at 20:04 (finish task, 2026-12-01)

Run exactly as frozen above, on a laptop x86-64 replay: `git archive fd880be` (the `11c0bc8` estimator plus this evaluator) built under the integration worktree's ignored `target/`, the frozen measured colour (`measured-colour.json`, SHA-256 checked), group `sep-Marshall`, 12 items, 30 generations, 12 s, floor 80, prior 1. Observed notes were re-extracted from the full BS-RoFormer stems with the archived `stem_notes.rs` and the same GAPS model (SHA-256 checked); per-file note counts are identical to `transfer/logs/observed-notes.log`. Lower is better (mean `plain_distance`, dB).

| Notes, seed | Preset + match | Search | Preset + match, calibrated | Search, calibrated | Calibration lowered the search | Search beats its own arm's preset + match, plain / calibrated |
|---|---:|---:|---:|---:|---:|---:|
| Observed (GAPS on the stem), 1 | 6.154 | 5.982 | 7.076 | 5.916 | 6/12 | 9/12 / 11/12 |
| Observed (GAPS on the stem), 17 | 6.154 | 5.991 | 7.076 | 5.998 | 6/12 | 9/12 / 10/12 |
| Labeled notes (diagnostic), 1 | 5.785 | 5.669 | 6.401 | 5.912 | 5/12 | 5/12 / 9/12 |

Answers to the frozen questions. With realistic notes, calibration does **not** measurably lower the search's error: calibrated minus uncalibrated, averaged over both seeds within each song, −0.029 dB, 6/12 songs lower, song-bootstrap 95% interval [−0.686, +0.654] (10,000 resamples, RNG 7). The calibrated search beats the equally calibrated factory preset + match on 11/12 and 10/12 songs, but only because calibration makes that comparator worse (+0.921 dB, 2/12 songs lower): it is not evidence that calibration helps. With labeled notes the calibrated search is worse (5.669 → 5.912), so the observed-note result does not come from transcription errors hiding a gain. Nothing in production changed.

Agreement with the earlier Spark (AArch64) rows: means within 0.02 dB (observed s1 search 5.979/5.916 archived, s17 6.000/5.998, labeled 5.650/5.903); the largest per-item difference is 0.31 dB (labeled control), from floating-point differences between the two machines in the search. Commands, rows and logs: `~/gva_agents/finish-out/tone/calibration/` (`run.sh`, `*-s*.tsv`, `table.txt`).
