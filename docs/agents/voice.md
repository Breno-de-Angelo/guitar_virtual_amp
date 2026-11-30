# Voice agent — vocal isolation and lead/backing benchmark

Branch `agent/voice`, 2026-11-30. All recordings, outputs, checkpoints and per-song results stay outside git. Times below are BRT.

## Decision and use

On the full, frozen **62-song holdout**, use the equal SW + Leap Xe waveform average for all-vocals when installed. For lead/backing, use **Becruily directly on the mix**, with backing = the available all-vocal estimate minus that lead. The held-out all-vocal SDR gain is **+0.50 dB [0.45, 0.55]**. Compared with aufr33 on the *same* enhanced vocal estimate, direct Becruily gains **+1.25 dB [0.27, 2.22]** on the paired positive-role objective and corrects six waveform backing decisions without breaking any. This is a choice among tested downloadable weights, not a claim to beat proprietary hosted systems or human transcription.

Install locally after `scripts/install_bs_roformer.sh`:

```sh
sh scripts/install_vocal_isolation.sh      # optional: SW + Leap Xe; one extra mix pass
sh scripts/install_becruily_karaoke.sh     # optional: replaces the aufr33 pass; also works with SW alone
```

Both verify pinned checksums, use the installed `msst-venv` and download only assets for **local personal use; license unknown, never redistribute**. No global installation was changed during this run. `GVA_VOCAL_ISOLATION=sw+xe` requests the blend; `0` or `sw` keeps SW. `GVA_BACKING_VOCALS=becruily` requests the tested direct model, `aufr33` forces the legacy cascade, `0` disables the split. Without overrides, installed models are discovered automatically on SW; no new model is required. Demucs, separation-off, and `--no-others` do not gain an extra pass. Missing/broken Xe falls back to SW. Missing/failed Becruily falls back to installed aufr33, otherwise one vocal stem. A valid below-threshold decision does not rerun karaoke. CUDA OOM can retry the failed pass on CPU; cancellation does not trigger a fallback. Guitar/bass/piano and the 0.06 and note gates are unchanged. Sidecars record the applied recipe, old tabs do not silently upgrade, and track-audio reconstruction refuses an unavailable recorded vocal recipe instead of replacing the saved audio with a different split.

Only targeted edits to the vocal call sites in the shared `transcribe/mod.rs` were necessary, for initial transcription, replay and sidecar provenance. No shared roadmap, paper, UI or other worktree changed. See the final held-out tables and verification below; earlier checkpoints are development-only.

## Protocol frozen before inference (17:37)

- MoisesDB v0.1 ZIP: 240 songs, 239 with a vocal track. `scripts/train/prepare_voice.py` selects one window by the **sum of all isolated vocals**, not the guitar or a prediction: maximize active 1 s bins in a 60 s window (RMS > 10% of the song's 95th-percentile second), break ties by energy. Stereo 44.1 kHz, duplicate mono, zero-pad shorter tracks. Add every original instrument track for the mix. Sum the two `lead_*_singer` labels for lead, `background_vocals` for backing, include the two other/vocoder tracks in all vocals but exclude their songs from role-specific scores. Apply **one gain** from the largest absolute peak across all four signals before PCM24 FLAC; no stem-wise normalization.
- The guitar holdout is **on the Spark**, `~/.cache/gva_test/prepared_moises/test_songs.txt` (55 IDs, SHA256 `01d69b7d2e906f9dc14cbc0e71b0f8d93101ad7d1d06d62fc32f46f8aa0ebbcb`). Test: all 54 vocal songs in it + 8 other vocal songs without guitar with even `int(sha256('voice-v1:'+song),16)`. Development: first 8 other vocal songs per stratum (with/without a labelled background track), ordered by that hash. Reserve unused. Frozen list file SHA256: `dev.txt` (16) `dbbc6790630e6bf5a663f5359b88b79ef026889a8f997418a21c09219f756a10`; `test.txt` (62) `3adc39a56e4d2b459a3688af02fc621621dd0bc5a209c4d2232704ecf08cb430`. If compute-limited, report the **predefined first 24** (hash-order interleaved by background-label strata), clearly labelled, never a convenient intersection of completed songs. No fitting or choosing candidates, weighting, thresholds or orientation on test. Community training overlap is unknown.
- Shortlist from [MVSep Multisong vocals](https://de.mvsep.com/quality_checker/multisong_leaderboard?sort=vocals) and [Lead/Back Vocals](https://de.mvsep.com/quality_checker/leaderboard/lead_back_vocals?sort=lead), read 2026-11-30. Multisong: hosted ensemble 12.4823 dB (entry 11330), BS 124 bands 12.3339 (10197); explicit filenames Leap Xe 11.7615 (10411), anvuew ft1 11.4701 (10622), Mel Deux 11.3596 (10583), SW Fixed 11.2657 (9357). Lead/back (48 × 40 s; closed references): entry 9570 11.0848 lead / 7.1379 backing; three-way Gabox + Becruily + Anvuew avg 10.4296 lead (9205); explicit single filenames Anvuew 10.1586, Becruily 10.1005, Gabox 10.0246 (10630/10632/10633). A public score/name alone does not identify downloadable weights. No submissions or project data sent to these services.
- Local assets: [pinned HF mirror](https://huggingface.co/noblebarkrr/mvsepless_resources/tree/e3963f330c985f30007b896922c11264eb7667e1), `scripts/train/fetch_voice_models.py` verifies LFS SHA256 / config git-blob hashes. License unknown, local use only; SW is the installer's separately pinned checkpoint. MSST `1523206d12a521bdb20673726562524cf0f9635b`, Spark GB10, torch 2.13.0+cu130. Config-native overlap/chunk/batch unless explicitly noted; no TTA. Float stereo estimates, no alignment, clipping or level fits.
- Select on dev: all-vocal mean whole-window SDR; consider the single best, waveform averages of the two best singles, and the best single + already-required SW (cheap blend). Prefer fewer new passes for near-ties. For karaoke use mean of lead SDR and backing SDR on positive windows, with all-lead score and detection as checks. Compare current aufr→lead on SW, other models on the **same** vocal estimate, then evaluate input order on dev: direct lead on mix vs cascade. A direct single-target model needs an estimated all-vocal stem to obtain backing (`estimated vocals - direct lead`); `mix - lead` is instruments **plus** backing, not a backing estimate. A 3-stem model can use its native backing head. Compare top candidates/averages, freeze finalists before scoring test.
- Compute per-song SDX23/MVSep utterance SDR, SDR improvement over mix, SI-SDR, MSST bleedless/fullness; mean and median, paired 10k bootstrap mean differences and two-sided signed-rank Wilcoxon against the current path. Backing SDR primary on positives (isolated stereo `E(back)/(E(lead)+E(back)) >= 0.10`); don't give a silent reference an arbitrary SDR. Classification uses **mid** estimated powers, the app's `>=0.06`, all role-labelled active songs; report AUC and confusion. This is the waveform gate, not Basic Pitch's subsequent minimum notes/agreement. Promote only with paired evidence of better target separation, no material loss on the other role/detection, and an 8 GB-plausible install. Baseline SW is already paid for. Report incremental, not sum-of-all-models time where a pass is reused.

### Downstream check (frozen before results, 17:41)

Measure the app's downstream two-track decision on the same preselected lists: 1% mid-power vocal-vs-mix gate, 6% predicted backing share, at least 20 monophonic Basic Pitch notes in each track, and no lead/backing note agreement ≥0.5 including echo lags (both directions). Report false positives/negatives before and after the note gates. Secondary diagnostic only: same-pitch/50 ms onset F1 against Basic Pitch on the corresponding isolated vocal role is consistency with an isolated-stem proxy, **not** human-labelled vocal transcription accuracy. This check is not used to choose thresholds or models on test. No second GPU queue.

## Reproduction / ongoing work

On the laptop (`O=$HOME/gva_agents/voice-out`, `P=$HOME/.cache/gva_test/bench-venv/bin/python`):

```sh
rsync spark-ef6b:.cache/gva_test/prepared_moises/test_songs.txt "$O/guitar_test_songs.txt"
for set in plan dev test; do
  "$P" scripts/train/prepare_voice.py --zip "$HOME/Downloads/moisesdb.zip" --out "$O/data" \
    --guitar-test "$O/guitar_test_songs.txt" --set "$set"
done
rsync -a --exclude='*.part' "$O/data/" spark-ef6b:gva_agents/voice/data/
```

The read-only laptop ZIP is 88,822,120,667 bytes; `sha256sum ~/Downloads/moisesdb.zip` = `4cde33ce416ac7c868cffcb60eb31f5c741ab7ae5601cbb9d99ed498b72c48c1`, the [publisher's digest](https://github.com/moises-ai/moises-db#dataset-integrity). The archive copy runs separately; all 78 development/test windows and their metadata are already on the Spark. Spark work/products only in `~/gva_agents/voice/`: `data/`, `repo/scripts/train/`, `checkpoints/`, `runs/`, `logs/`, `reports/`. `row.sh` and `dev-queue.sh` there record exact row commands. `bench_voice.py --help` documents direct/cascade/ensemble semantics. Speed is synchronized demix wall time and peak PyTorch allocated memory (not process/device total).

### Baseline checkpoint (17:59)

On Spark, in `~/gva_agents/voice`: `~/gva/venv/bin/python repo/scripts/train/score_voice.py --data data --runs runs --songs data/dev.txt --rows sw --baseline sw --target vocals --msst ~/gva/MSST --out reports/dev-sw.json`. Reference is isolated all-vocals. SW: SDR 13.25 (median 13.37), SDRi 18.00 (17.71), SI-SDR 12.98 (13.16), bleedless 40.37 (36.54), fullness 15.97 (16.20); 16/16 dev, 11.55 s/window, peak 1,759.4 MiB. This is a development baseline, not a claim about the test set.

`python -m unittest discover -s scripts/train -p 'test_*voice*.py'`: 19 tests passed (prepared reference identities, split stability, missing/silent roles, native/residual semantics, invalid inputs, masked metrics, paired inference). The release workspace suite with the added Rust downstream check passed on the laptop: 426 passed, 0 failed, 16 ignored. On this host set `PKG_CONFIG_PATH=$HOME/.local/alsa-dev/usr/lib/x86_64-linux-gnu/pkgconfig` and `CARGO_BUILD_JOBS=6` before `cargo test --release --locked --workspace --exclude guitar_android`.

For native downstream scoring, set `GVA_VOICE_DATA=$O/data`, `GVA_VOICE_RUNS=$O/native-runs`, `GVA_VOICE_SONGS=$O/data/dev.txt`, `GVA_VOICE_ROWS=sw` (or comma-separated rows), `GVA_VOICE_REPORT=$O/native-dev-sw.json`, `GVA_EVAL_CACHE=$O/native-note-cache`; export these and run `cargo test --release --locked --workspace --exclude guitar_android eval_voice_tracks::eval_voice_tracks -- --ignored --nocapture`. Copy the selected rows' `settings.json` and float WAVs from Spark `runs/` without normalizing; the test uses the real Rust `transcribe_stem`, vocal `NoteParams`, `monophonic`, and `agreement` functions. To reduce transfer size, `native_mids.py` on the Spark writes exact float32 `(left+right)*0.5` WAVs solely for this mono note check. Do not score stereo metrics on these mids.

### GPU timing and decision checkpoints

At 18:16, before holdout scoring: `score_voice.py` now reports the preregistered karaoke objective per positive song (mean of its two role SDRs in dB), its paired CI and Wilcoxon p, and the change in backing-detection accuracy on all eligible songs (paired bootstrap CI and exact two-sided McNemar p). For all-vocal ensembles, consider a second *extra* pass only if it beats the best one-extra-pass option by >0.15 dB on dev; the SW pass already exists, and equal-weight averaging with SW costs no second model. No threshold, head, blend weight or selection is fit on test. Python voice tests: 21 passed.

Measured on the actual 8 GB RTX 4070 Laptop, 240 s stereo 44.1 kHz input, default configs, no TTA. `~/gva_agents/voice-out/timing_idle.py` waits for an idle GPU and yields to any other compute job. Each runs one complete `scripts/separate_msst.py --msst "$TOOLS/msst-venv/src/msst" --config CONFIG --checkpoint CKPT --model-type TYPE --device cuda INPUT OUT` in the app venv. The input is a concatenation of dev windows, not a timing extrapolation. Cold/OS cache, desktop load and model import times vary; one sample, not a latency guarantee. Wall includes process startup, model load, inference and file writes (polled to ~1 s); peak is PyTorch allocated, not total device memory. Exact commands and logs in `voice-out/laptop-probe/{row}.{json,log}`.

| Pass | Input | Demix s | End-to-end s | Peak MiB |
|---|---|---:|---:|---:|
| SW | mix | 34.0 | 58.5 | 2314 |
| aufr33 | SW vocals | 23.9 | 34.1 | 2060 |
| anvuew FT1 vocals | mix | 32.3 | 62.1 | 1561 |
| Leap Xe vocals | mix | 60.7 | 66.1 | 3307 |
| anvuew karaoke | SW vocals | 29.4 | 34.1 | 1210 |
| becruily karaoke | SW vocals | 30.4 | 36.1 | 1473 |

For example, SW+Xe uses **one extra** 66.1 s pass per 4 min from the mix, not SW wall plus Xe as an incremental cost (averaging time separate). These timings alone do not select a model.

### Finalist lock (18:36; no test scores read)

All-vocal promotion candidate: **equal waveform average of SW + Leap Xe** (`sw_xe`), only on the SW path and only when vocals are requested. Development SDR: SW 13.246, FT1 13.626, Xe 13.734, Deux 13.077, viperx 1297 13.236, SW+Xe 13.763, Xe+FT1 13.854, Xe+FT1+SW 13.836 dB. The extra FT1 pass over SW+Xe buys only 0.091 dB, below the 0.15 dB dev margin. Test all 62 (54 guitar holdout + 8 without guitar); report SW and Xe alone as controls, **not** alternative post-hoc winners. All 78 audio windows were rendered; 77 are exactly 60 s, one is 56.48 s (no invented silence to fill a short song).

Karaoke finalist: **BS becruily**. On SW, it has the best single positive-role objective (9.625 dB; Gabox 9.610, anvuew 8.985, current aufr33 8.297), but lower all-lead SDR and more false positives. Becruily+Gabox only gains 0.086 dB over becruily, with five rather than three gate false positives. The native three-head GiantAI on the mix scored 7.350. Fusion scored 8.272. We attempted Lambda PoPE2 with the pinned config/checkpoint, but the unmodified app-compatible MSST environment lacks `PoPE_pytorch`; no score, not a loss. Do not silently substitute rotary embeddings. Same-current-model order check: aufr33 on mix + SW residual 7.911 vs SW→aufr33 8.297; same gate confusion. On dev compare the becruily order on the new SW+Xe total, choose that order **before** any test score. `aufr_blend` isolates the effect of changing only the all-vocal input. Confirm the conditional split on SW as well; do not promote a split that increases backing quality by materially worsening all-lead quality or track detection. Keep the app's 0.06 gate and note filters unchanged.

The original `row.sh` GPU queue on the Spark is serial: `dev-queue.sh`, `phase2.sh`, `phase3.sh`. Phase 2 infers the two fixed test baselines but does not score them. Full CPU scores use `bash full_score.sh SET TARGET BASELINE TAG COMMA_ROWS` and tables use `python repo/scripts/train/report_voice.py reports/TAG.json --rows COMMA_ROWS --runs runs`. Raw results remain on the private machine.

**Input order lock, 19:04 (dev only):** same `sw_xe` total, becruily on the vocal estimate (`bec_blend`) 9.961 positive-role dB, but 5 false backing detections, 10.972 dB all-lead; directly on the mix with `sw_xe - direct_lead` (`bec_mix_blend`) 9.148, **1 FP**, 11.584 all-lead. Current aufr33 on that same improved total (`aufr_blend`): 8.995, 2 FP, 12.165 all-lead. All found the five positives. Direct is the becruily promotion candidate, because the extra cascaded backing quality comes at the expense of both all-lead and detection. Test both orders as specified, but do not shop between them on test. Require a genuine benefit over `aufr_blend` (not just over the old input) to change karaoke. Compare the same direct lead with the SW-only estimated total as a compatibility control. The 0.06 threshold is unchanged.

### Re-run the grid on a fresh checkout

`DATA`, `RUNS`, `CK`, `MSST` are the prepared data, prediction root, checkpoint directory and pinned MSST checkout. `SW_CONFIG`/`SW_CKPT` are the two `BS-Rofo-SW-Fixed` files from `install_bs_roformer.sh`; `P` is the MSST venv Python. For each single-model row below fetch its model with `"$P" scripts/train/fetch_voice_models.py --out "$CK" MODEL`; choose the family `bs_roformer` for `bs_*` and SW, `mel_band_roformer` for `mbr_*`. All settings are the YAML defaults except GiantAI's `--batch-size 1`; no rescaling or TTA. Run in dependency order, with `SET=dev` or `test` as appropriate:

```sh
# ROW, MODEL, TARGET, INPUT and STEM are columns below. EXTRA is an optional bash array.
CFG="$CK/${MODEL}_config.yaml"; WEIGHT="$CK/$MODEL.ckpt"
if [ "$MODEL" = sw ]; then CFG="$SW_CONFIG"; WEIGHT="$SW_CKPT"; fi
"$P" scripts/train/bench_voice.py --data "$DATA" --runs "$RUNS" --songs "$DATA/$SET.txt" \
  --name "$ROW" --target "$TARGET" --input "$INPUT" --model-type "$FAMILY" --msst "$MSST" \
  --config "$CFG" --ckpt "$WEIGHT" --stem "$STEM" "${EXTRA[@]}"
# Equal sample-by-sample average (repeat for the ensemble members listed in the tables):
"$P" scripts/train/bench_voice.py --data "$DATA" --runs "$RUNS" --songs "$DATA/$SET.txt" \
  --name sw_xe --target vocals --ensemble sw xe
# Same direct lead with a different available all-vocal stem; no second model run:
"$P" scripts/train/bench_voice.py --data "$DATA" --runs "$RUNS" --songs "$DATA/$SET.txt" \
  --name bec_direct_sw --target lead --reuse-direct-lead bec_mix_blend --total sw
# Full paired scores + formatted tables (ROSTER is a comma-separated list including BASE):
"$P" scripts/train/score_voice.py --data "$DATA" --runs "$RUNS" --songs "$DATA/$SET.txt" \
  --target "$TARGET" --baseline "$BASE" --rows "$ROSTER" --msst "$MSST" --out "$REPORT"
"$P" scripts/train/report_voice.py "$REPORT" --rows "$ROSTER" --runs "$RUNS"
```

| Row(s) | MODEL | TARGET; INPUT → STEM | Extra |
|---|---|---|---|
| sw | sw | vocals; mix → vocals | — |
| xe / ft / viper | bs_leap_xe_voc_unwa / bs_vocalsft1_anvuew / bs_vocals_1297_viperx | vocals; mix → vocals / vocals / Vocals | — |
| deux | mbr_deux_becruily | vocals; mix → Vocals | — |
| aufr_sw / aufr_blend / aufr_mix | mbr_karaoke_aufr33_viperx | lead; sw / sw_xe / mix → karaoke | mix only: `--total sw` |
| bec_sw / bec_blend / bec_mix_blend | bs_karaoke_becruily | lead; sw / sw_xe / mix → Vocals | mix only: `--total sw_xe` |
| anv_sw / gab_sw | bs_karaoke_anvuew / bs_karaoke_gabox | lead; sw → Vocals / vocals | — |
| fusion_sw | mbr_karaoke_fusion_gonzaluigi | lead; sw → Vocals | — |
| giant_mix | bs_karaoke_3stem_giantailab | lead; mix → vocals | `--backing-stem backing_vocal --batch-size 1` |
| pope_sw (unavailable) | bs_pope_karaoke2_lambda | lead; sw → lead | missing optional PoPE |

`sw_ft`, `sw_deux`, `xe_ft`, `xe_deux` and `xe_ft_sw` are the named all-vocal averages. Karaoke averages are over *both* predicted roles: `bec_anv_sw`, `bec_aufr_sw`, `gab_bec_sw`, `gab_bec_anv_sw` use the corresponding two/three `*_sw` rows. A reused direct lead is bit-identical to the original; the runner checks the original mix fingerprint and stores both upstream settings digests.

### Development screen (selection set, not evidence of generalization)

n=16 all-vocal and all-lead, 5 positive backing windows, 8 strictly absent backing. SDR and objective in dB; `mean (median)`. `s/MiB` is mean synchronized GB10 demix time per window / maximum allocated memory for that particular pass. Ensembles reuse existing waveforms; their pass costs still apply. Medians, per-metric paired contrasts, full precision, leakage and all ensemble rows are in `reports/dev-{vocals,karaoke}-full.json`, `dev-orders-full.json`.

| Vocals row | SDR | Δ vs SW [95% CI] | GB10 s / MiB |
|---|---:|---:|---:|
| SW | 13.25 (13.37) | — | 11.55 / 1759 |
| Leap Xe | 13.73 (13.72) | +0.49 [0.38, 0.60] | 24.56 / 3956 |
| anvuew FT1 | 13.63 (13.60) | +0.38 [0.27, 0.49] | 12.67 / 1679 |
| Becruily Deux | 13.08 (13.12) | −0.17 [−0.25, −0.09] | 13.99 / 1919 |
| Viperx 1297 | 13.24 (13.29) | −0.01 [−0.19, 0.16] | 30.67 / 1375 |
| SW+Xe | 13.76 (13.82) | +0.52 [0.44, 0.59] | one new Xe pass |
| Xe+FT1 / Xe+FT1+SW | 13.85 (13.85) / 13.84 (13.87) | +0.61 [0.49, 0.73] / +0.59 [0.49, 0.69] | two new passes |

| Karaoke row | Lead SDR | Backing SDR | Positive objective; Δ vs current [95% CI] | AUC; TP/FP/TN/FN | GB10 s / MiB |
|---|---:|---:|---|---|---:|
| aufr_sw | 11.75 (12.80) | 6.15 (7.87) | 8.30 (11.09); — | 1.000; 5/1/10/0 | 7.09 / 1609 |
| bec_sw | 11.14 (11.54) | 7.66 (9.47) | 9.63 (12.44); +1.33 [0.77, 1.82] | 0.836; 5/3/8/0 | 11.27 / 1560 |
| gab_sw | 10.58 (11.47) | 7.60 (9.45) | 9.61 (12.46); +1.31 [0.81, 1.81] | 0.764; 5/5/6/0 | 9.75 / 798 |
| anv_sw | 10.36 (10.78) | 6.93 (8.92) | 8.98 (12.21); +0.69 [0.18, 1.12] | 0.709; 5/5/6/0 | 11.09 / 1216 |
| fusion_sw | 10.83 (11.54) | 6.14 (7.75) | 8.27 (9.89); −0.02 [−0.76, 0.58] | 0.818; 5/5/6/0 | 7.61 / 1853 |
| giant_mix | 11.42 (10.71) | 4.85 (4.88) | 7.35 (7.82); −0.95 [−3.30, 0.60] | 1.000; 5/1/10/0 | 15.34 / 2054 |
| gab_bec_sw | 10.99 (11.64) | 7.73 (9.48) | 9.71 (12.47); +1.41 [0.91, 1.93] | 0.836; 5/5/6/0 | two passes |
| aufr_mix | 11.81 (11.94) | 5.30 (7.29) | 7.91 (10.47); −0.39 [−0.81, 0.03] | 1.000; 5/1/10/0 | 7.73 / 1609 |

With just five positives, even five concordant differences have two-sided signed-rank p=0.0625. Strictly absent-backing mean leakage (estimated backing energy / true lead energy) was 0.0129 for aufr_sw, 0.0992 for bec_sw. The downstream isolated-stem Basic Pitch note proxy on dev was 0.768 F50 for SW, 0.779 for SW+Xe, 0.785 Xe, 0.794 FT1; this secondary proxy was not used to select the separator.

## Held-out results — all 62 frozen windows

**All vocals**, mean (median) per song. Higher is better. Report `reports/test-vocals.json`, `SET=test TARGET=vocals BASE=sw ROSTER=sw,xe,sw_xe` in the reproduction command above. No missing estimates. CI is over paired songs, 10,000 draws, two-sided Wilcoxon p.

| Row | SDR | SDRi | SI-SDR | Bleedless | Fullness | Paired SDR Δ [95% CI]; p | GB10 s/window; peak MiB |
|---|---:|---:|---:|---:|---:|---|---|
| SW | 13.07 (12.59) | 17.70 (17.42) | 12.79 (12.34) | 39.89 (37.93) | 15.22 (14.01) | — | 11.95; 1759 |
| Xe alone (control) | 13.53 (12.83) | 18.16 (17.98) | 13.28 (12.60) | 41.86 (42.50) | 16.98 (15.61) | +0.46 [0.39, 0.53]; 6.24e−11 | 25.00; 3956 |
| SW+Xe (selected) | **13.57 (12.92)** | 18.20 (17.97) | 13.32 (12.69) | 42.69 (40.63) | 16.21 (14.90) | **+0.50 [0.45, 0.55]; 7.58e−12** | SW already paid; +25.00 |

SW+Xe also improves SI-SDR by +0.54 [0.49, 0.59], bleedless +2.80 [0.33, 5.17], fullness +0.99 [0.18, 1.88]. Cost on the actual laptop: **one extra 66.1 s runner invocation per 4-minute song** (60.7 s demix, 3307 MiB peak allocated), plus a streaming float32 mean; no second SW run. The karaoke model *replaces* the old pass, not another all-vocal pass. See the measured 240 s timings above for standalone models.

**Karaoke**, same 62 windows, one excluded from role scoring for an unassigned vocal; n=61 lead/detection, n=24 backing/positive objective, n=30 strictly absent backing. `SET=test TARGET=lead`; `reports/test-karaoke.json` has `BASE=aufr_sw ROSTER=aufr_sw,aufr_blend,bec_sw,bec_blend,bec_mix_blend`; `test-karaoke-conditional.json` has `BASE=aufr_blend ROSTER=aufr_blend,bec_blend,bec_mix_blend`; `test-direct-on-sw.json` has `BASE=aufr_sw ROSTER=aufr_sw,bec_direct_sw`. Full metric summaries, paired contrasts and settings receipts are reproducible using the commands above.

| Karaoke architecture | All-lead SDR | Positive backing SDR | Positive objective | Δ objective vs old app [95% CI]; p | Waveform AUC; TP/FP/TN/FN |
|---|---:|---:|---:|---|---|
| SW → aufr (old app) | 9.80 (10.71) | 2.32 (2.49) | 4.20 (4.58) | — | 0.825; 21/10/27/3 |
| SW+Xe → aufr (input-only control) | 10.29 (11.04) | 2.74 (2.85) | 4.63 (5.14) | +0.42 [0.28, 0.60]; 1.19e−6 | 0.830; 21/10/27/3 |
| SW → bec (cascade control) | 10.74 (10.85) | 4.06 (4.64) | 5.80 (6.72) | +1.60 [0.63, 2.58]; 0.00178 | 0.846; 21/8/29/3 |
| SW+Xe → bec (cascade control) | 11.10 (11.13) | 4.37 (4.77) | 6.18 (6.88) | +1.98 [1.02, 2.93]; 0.000239 | 0.841; 21/9/28/3 |
| mix → bec, SW residual | 10.91 (10.59) | 3.63 (3.09) | 5.75 (5.82) | +1.55 [0.54, 2.55]; 0.00958 | 0.909; 23/7/30/1 |
| **mix → bec, SW+Xe residual** | **10.91 (10.59)** | **3.87 (3.31)** | **5.87 (5.91)** | **+1.67 [0.66, 2.68]; 0.00390** | **0.909; 23/6/31/1** |

Primary conditional contrast (direct Becruily vs aufr **on the same SW+Xe total**): objective +1.246 [0.273, 2.219] dB, p=0.03665; backing +1.133 [0.218, 2.046], p=0.04249; all-lead +0.621 [−0.165, 1.468], p=0.963 (not a significant all-lead improvement). Accuracy 48/61 → 54/61, +0.098 [0.033, 0.180], 6 corrected / 0 regressed, exact McNemar p=0.03125. Direct also passed the independent SW-only compatibility comparison. Cascading Becruily has better held-out role SDR but gets fewer backing decisions right. We did **not** switch the frozen order after seeing that control.

| Role / row | SDRi | SI-SDR | Bleedless | Fullness |
|---|---:|---:|---:|---:|
| Lead / old app | 15.40 (16.20) | 7.25 (10.33) | 34.94 (30.35) | 12.52 (11.95) |
| Lead / input only | 15.89 (16.57) | 8.05 (10.69) | 34.84 (31.80) | 13.96 (13.13) |
| Lead / selected | 16.51 (16.51) | 10.45 (10.21) | 31.60 (30.17) | 14.71 (12.83) |
| Backing / old app | 14.26 (14.91) | −0.26 (−0.58) | 18.74 (17.15) | 9.72 (8.06) |
| Backing / input only | 14.68 (15.51) | 0.25 (−0.11) | 21.74 (19.24) | 9.56 (7.90) |
| Backing / selected | 15.81 (15.59) | 1.55 (1.09) | **9.96 (8.80)** | 13.01 (12.68) |

Do not infer uniformly cleaner karaoke audio: direct residual **loses backing bleedless**, even though it retains more backing (fullness), improves SDR and counts voices better. Mean strictly-absent backing leakage improves 0.1164 → 0.0366, but its median worsens 0.00037 → 0.01168. These are not competing listening-test results. MoisesDB and the community training sets may overlap; no listening panel or human vocal-note labels were available.

**Native downstream check:** SW vs SW+Xe all-vocal Basic Pitch F50 0.7421 (median 0.7529) → 0.7634 (0.7711), Δ +0.0213 [0.0156, 0.0273]. Old app → input-only control: lead proxy 0.6881 → 0.7123; positive backing 0.3578 → 0.3847. After actual note/count/agreement gates the old app has 21/6/31/3 (TP/FP/TN/FN); input only 21/5/32/3. Exact commands: run the ignored `eval_voice_tracks::eval_voice_tracks` as above with `GVA_VOICE_SONGS=$O/data/test.txt` for `sw,aufr_sw`, `sw_xe`, `aufr_blend`, `bec_sw`, `bec_blend` and `bec_mix_blend`, reusing the release test binary and note cache. `voice-out/native-test-*.json` contains every score. This compares to Basic Pitch on isolated stems, not human transcription or a subjective singing-quality score. On the selected direct row the post-note confusion is **23/6/31/1** (54/61), versus **21/6/31/3** (52/61) with the old app: two corrected, no regressions, exact p=0.50. The waveform gain is significant; the smaller final track-count gain is not. Direct lead note proxy 0.7454 (median 0.7541), +0.0573 [0.0239, 0.0972] vs old app; positive backing proxy 0.3957 (0.3792), +0.0379 [−0.0057, 0.0823].

**Verification:** 26 research Python tests pass. The isolation integration passed `cargo build --release --locked --workspace --exclude guitar_android` and the corresponding full `cargo test` (431 passed, 0 failed, 16 ignored). Pinned installers were exercised only against the isolated `voice-out/smoke/xdg-data` installation with the real verified weights, never the global install. `target/release/transcribe --repo "$O/smoke/tabs" --no-guitar --no-bass --fingering viterbi --artist 'Vocal benchmark' --title 'Development smoke' "$O/data/audio/$(sed -n '2p' "$O/data/dev.txt")__mix.flac"` with `XDG_DATA_HOME=$O/smoke/xdg-data`, `GVA_SEPARATOR=bs-roformer`, `GVA_VOCAL_ISOLATION=sw+xe` produced a recorded SW+Xe + legacy split with 157/51 lead/backing notes and both saved track-audio files. **Final direct integration verification:** `CARGO_BUILD_JOBS=6 PKG_CONFIG_PATH=$HOME/.local/alsa-dev/usr/lib/x86_64-linux-gnu/pkgconfig cargo build --release --locked --workspace --exclude guitar_android`, then the same environment and `cargo test --release --locked --workspace --exclude guitar_android`: **434 passed, 0 failed, 16 ignored**, workspace binaries and doctests successful. `PYTHONDONTWRITEBYTECODE=1 "$P" -m unittest discover -s scripts/train -p 'test_*voice*.py'` using the laptop bench venv: **26 passed**. Both installers rejected a preexisting wrong-checksum config without overwriting it (also tested in a path with a space and apostrophe). The real direct CLI smoke used the same dev file/options with `--repo "$O/smoke/direct-tabs"`, title `Direct smoke`, and `GVA_BACKING_VOCALS=becruily`. It finished in 61 s, wrote the SW+Xe *and direct Becruily* engine names and saved a nonempty lead FLAC, 162 notes. Only one sung track survived the note filters on this window; this is not a false claim that the smoke emitted two. Synthetic runner tests also exercise genuine fallback, missing/corrupt outputs, direct vs cascade inputs, 0.06 gate, recorded-recipe replay, CPU retry and cancellation. Linux tested; other platforms not run here.

GB10 holdout standalone demix (mean s/window, max allocated MiB): aufr on SW 7.23 / 1609, aufr on blend 7.42 / 1609, Becruily on SW 11.35 / 1560, Becruily on blend 10.95 / 1560, **Becruily on mix 11.37 / 1560**. The unchanged SW + optional Xe + direct Becruily sequence costs 11.95 + 25.00 + 11.37 s/window on GB10, versus 11.95 + 7.23 s/window for the old path; models are sequential, not resident together. This benchmark's 0.825 baseline waveform AUC need not reproduce the historical 0.85: these are a different set of windows and the inputs are estimates from complete mixtures.

### Artifacts, provenance, and remaining limits

- Implementation checkpoints `5db1f0a` (isolation) and `4e49c5d` (karaoke) on `agent/voice`. No push. License unknown for these weights; all 19 changed paths are source, tests, installers or this handoff, none near 2 MB. No audio, song IDs, predictions, datasets or checkpoints committed.
- Spark `~/gva_agents/voice/{data,runs,checkpoints,reports,logs}` holds the complete benchmark. Laptop `~/gva_agents/voice-out/final-reports/` mirrors the five final JSON reports and dev reports; `row-receipts/` mirrors settings/timing/digests; `native-test-*.json` is the Rust downstream result. Recreate the tables with `python3 scripts/train/report_voice.py "$O/final-reports/test-karaoke.json" --runs "$O/row-receipts"`. Original split lists, data metadata, runner commands, dev/test counts and settings are independent of output availability. Quantized FLAC reference sums hold up to PCM24 rounding, not mathematical bit identity after separately encoding the four files.
- The full set of 78 prepared windows is byte-identical on both hosts and all inference finished. In each `data/`, `sha256sum audio/*.flac meta/*.json dev.txt test.txt test24.txt | sha256sum` = `58549bb4f416be2ee429df558ef4c8a1247515f54550b2252ddd35527b81314c`. **The complete original ZIP is a separate deliverable**: the laptop source digest matches the publisher; the private archive transfer was bandwidth-limited. Spark `moisesdb.zip` alone is *not* a usable archive until the final SHA matches. `zip-parts/<14-digit byte offset>` holds resumable 256 MiB ranges above the first 20 GiB. Some ranges travel as exact reversible PCM→FLAC→PCM + original ZIP DEFLATE; those coded ranges are published only after checking the source SHA, otherwise retried literally. Raw partitions are size-checked; the final whole-file SHA is authoritative. No project data was sent to a third-party service. The assembly script verifies the 88,822,120,667-byte archive against `4cde33ce416ac7c868cffcb60eb31f5c741ab7ae5601cbb9d99ed498b72c48c1` before replacing the partial prefix. See the timestamped transfer status below.
- To resume an interrupted archive copy, use the already-staged ranges (`cd ~/gva_agents/voice-out/zip-reverse-v1; OPENBLAS_NUM_THREADS=1 ~/.cache/gva_test/bench-venv/bin/python -B -u finish_copy.py finish`; the session script accepts launches before 20:20 BRT). For a simple slower path after all workers have stopped: `rsync --partial --append-verify "$HOME/Downloads/moisesdb.zip" spark-ef6b:gva_agents/voice/moisesdb.zip`, then `ssh spark-ef6b 'sha256sum ~/gva_agents/voice/moisesdb.zip'`. Do **not** run that over an active assembly. Neither a partial original ZIP nor a missing optional PoPE dependency affects the completed held-out results.
- Not established: listening preference, generalization to independent artists, community-model training overlap, or quality of cloud-only systems on these recordings. No further threshold tuning or test-set model search is justified by these results.

**Transfer checkpoint (20:22 BRT):** 21,208,039,424 prefix bytes and 183 complete nonoverlapping chunks (49,093,673,179 bytes); 18,520,408,064 bytes not yet covered by complete ranges. The resumable sender and final checksum assembly were queued before 20:20. This checkpoint is not a completed archive.
