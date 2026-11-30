# Voice agent — vocal isolation and lead/backing benchmark

Branch `agent/voice`, 2026-11-30. All recordings, outputs, checkpoints and per-song results stay outside git. No app change unless the prespecified held-out comparison supports one. Times below are BRT.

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
