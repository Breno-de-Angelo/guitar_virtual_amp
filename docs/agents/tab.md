# Tab agent — real-recording benchmark (2026-11-30)

Working in `agent/tab` from `319ac4c`. Read-only baseline artifacts: the 45 previously exported GP5/sidecar pairs at `~/gva_real/app_head` (app at `7734deb`), selected by `eval_real_auto.tsv`. No real-song audio, annotations, checkpoints or per-song outputs belong in Git.

## Protocol fixed before inspecting per-song scores

Use the audio song ID: `key = Path(audio).stem.casefold()` from the first manifest column. Reserve `ac_dc_highway_to_hell` and `pantera_walk` as failed alignments, never select settings on them and never pool them into the primary result. For the other 43 items take `hashlib.sha256(key.encode('utf-8')).digest()[0] % 2`: 0 = dev (16: 6 distorted / 4 clean / 6 acoustic), 1 = held-out test (27: 11 / 11 / 5). Files in `~/gva_agents/tab-out/{dev,test,suspect}.tsv` preserve manifest order and all columns. Settings are chosen only on dev. Also break out the six low-confidence (not known failed) items named in the roadmap, without removing them after seeing a score. Metrics are macro means of song-level scores, one-to-one matching across pooled guitar tracks at 50 ms; report baseline and candidate on identical references and songs.

## References and scorer (17:53 BRT)

The legacy reader decodes Windows-1251 fields without breaking Windows-1252 text and only rescues clearly named guitars (not a track named “melody” or “solo”). Parser-only track inclusion was unchanged on all 45 selected pairs. The two task-identified Paranoid parts have fretted articulations, non-guitar MIDI patches and ambiguous role names. They are included by an explicit **reference** review, bound to this source file's SHA-256, not by a song-specific exception in the reader. Replaying the frozen transpose on the original cached features exactly reproduced all 113 rounded bar anchors, both archived track files and their old union. The new union is 1,736 rather than 1,587 notes (+170/−21 rows with the original unrounded deduplication). No other song's reference changed.

| Split | References | Old → corrected tracks | Old → corrected union notes |
|---|---:|---:|---:|
| dev | 16 | 45 → 47 | 48,423 → 48,572 |
| test | 27 | 68 → 68 | 61,920 → 61,920 |
| failed (separate) | 2 | 5 → 5 | 2,783 → 2,783 |

`scripts/train/score_real_tabs.py` now builds the same bipartite matching on only nearby onsets instead of allocating a quadratic distance matrix. Exact pairs (including ambiguous matches), not just F1, agree with mir_eval in synthetic tests; all 16 original dev report rows match the archive verbatim. Corrected archived **dev** F50 / Tab F1 / string accuracy / P / R: .419/.274/.614/.492/.388 (original .420/.274/.614/.491/.389). Distorted corrected dev: .333/.158/.455/.461/.267. No held-out prediction scores used to select changes.

```sh
cd ~/gva_agents/tab
S=~/gva_agents/tab-out; R=~/gva_real; AL=~/.local/share/guitar_virtual_amp/tools/align-venv/bin/python
export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 NUMBA_NUM_THREADS=1 MKL_NUM_THREADS=1
"$AL" -B scripts/train/relabel_real_tabs.py --splits "$S" --pairs "$R/pairs.tsv" --trusted-feature-cache "$R/cache" --reviewed "$S/reviewed-tracks.tsv" --out "$S/frozen-refs"
GVA_CHECK_DEV_BASELINE=1 "$AL" -B -m unittest discover -s scripts/train -p 'test_*.py' -v
for ref in old corrected; do "$AL" -B scripts/train/score_real_tabs.py --repo "$R/app_head" --names "$R/app_in" --manifest "$S/frozen-refs/$ref/dev.tsv"; done
```

`$S/frozen-refs/{audit.tsv,reproduce.txt}` record per-reference provenance and the independent cold replay. Keep all corpus-derived files outside Git.

## Development diagnostics (18:14 BRT, no real-song test scoring yet)

- Baseline(raw) and candidates use the same 31 saved mono guitar parts, corrected 16-song dev references and 50 ms scorer. Raw GAPS .30/.10 F50 .4160; weak power-chord support .4215. With the saved-mono lead gate: .4174 → .4231, distorted .3273 → .3395, acoustic .4180 → .4190, clean .5517 → .5545. Uniform onset .20, unchanged frame .10: .4217 gated. Electric .30/.10 → .15/.075: .4075 → .4332 raw, .4104 → .4386 gated (distorted .3112 → .3684). These are NOT app GP5 results. Lowering electric still further (.10/.05) lost .034 precision for <.001 pooled gated F50. Level normalization and spectral tilt+normalization both lost to the unmodified wave at .15/.075. Commands: `PYTHONPATH=scripts/train "$AL" -B "$S/raw_dev.py" "$S/frozen-refs/corrected/dev.tsv" "$R" "$S" gaps electric --report indep-raw-fixed-both`; `PYTHONPATH=scripts/train "$AL" -B "$S/probe_support.py"`. Full scratch summaries: `$S/note_extraction_fixed_summary.tsv`.
- Keep the fingering decoder unchanged. `finger_position_controls.py` / `finger_position_octaves.py` in `$S` replayed the archived pitches/times, scored against the corrected dev. Current replay vs per-note argmax Tab F1 .2734 vs .2779, but argmax put several notes on the same string in 1,130/9,071 chords. Distinct-string decoding without stretch/motion costs: .2740 on dev; GuitarSet solo control .5968 → .5891 Tab F1. On Paranoid the tagger itself put the 254 MIDI-52 and 93 MIDI-50 matched notes on string 4; reference string 6 ranked third in all 347. Removing the ergonomic costs cannot fix that. Reference-specific rewards would not generalize.

## Development stage ablation and frozen candidates (18:44 BRT)

`score_tab_stages.py --run "$S/saved-tabs/runs/baseline" --manifest "$S/frozen-refs/corrected/dev.tsv" --out "$S/stages-dev.json"` scores all predicted attacks before/after each stage. This control uses the current project (including its repeat merger), old tuning and .30/.10 GAPS thresholds; it is not the `7734deb` app. Source = saved mono parts, recorded track selection, verified beat anchors, GPU posteriors. Distorted F50 / recall: raw .3271/.2643, repeat merger .3045/.2372, prune **unchanged**, technique rules .3026/.2349, mono lead gate .3027/.2347, quantized .3077/.2384, fretted .3075/.2378, GP5 .3069/.2371. Main loss after the model: 1,024 of 10,680 distorted attacks removed by the repeat merger (446 fewer reference matches). Only 46 of 9,425 quantized notes failed placement. `drop_bleed` is for other instruments, not the guitar.

`PYTHONPATH=scripts/train "$AL" -B "$S/repeat_study.py"`: retaining repeats only on the separator's *rhythm* output improves distorted post-merge GAPS .3045→.3271, precision .4479→.4537, recall .2372→.2624; all .4073→.4161. Retaining lead repeats alone leaves distorted .3046. The chosen rule preserves the solo/DI sustain detector. The dev-only mono GP5 replay with the merger/tuning unchanged gave F50/Tab .4083/.266; fixing tuning alone .409/.268; uniform GAPS .20/.10 and fixed tuning .415/.269; electric .15/.075 and fixed tuning .435/.283.

Frozen for real evaluation before opening **any** held-out prediction score: regular built-in GAPS keeps stock notes and adds weak fourth/fifth/octave-supported attacks; opt-in local electric uses .15/.075; both retain repeated attacks on the lead/rhythm model's rhythm output only. Retain conservative E2 veto and original fingering decoder. Primary endpoint default GAPS, electric reported separately, even if the result is negative. No model switching by song, no held-out threshold search. Verify both with exported GP5s, using exact stereo separator outputs when possible.

## Full stereo evaluation (19:03 BRT, predictions frozen at `94168a4`)

Corrected archived holdout baseline: F50 .370, Tab F1 .207, matched-string accuracy .530, precision .439, recall .353 (27 songs). Distorted holdout .341/.185/.540/.467/.287. Known failures are **not** in those means: the two together give .049/.024/.400/.171/.031. Of the 45 archive exports, all predicted guitar setups match some reference setup on 26 songs (10/16 dev, 16/27 test, 0/2 failed); at least one predicted part matches on 34 (12+21+1). The stricter *set equality* metric also demands that every reference setup is represented.

To make fresh predictions without changing the separator or guessing its stereo gate, `$S/stereo-sep-v1/start.sh` caches the actual installed BS-RoFormer SW and listra92 model outputs as stereo FLOAT WAVs. `$S/stereo-sep-v1/with-cache.sh` isolates XDG data/config/temp and serves only PCM-hash-matched inputs, including the second-stage guitar input. No notes, track-selection decisions, bar ranges, or bass parts from an archived GP5 enter the full runs. `$S/verified-posts/v1/_producer/start.sh` evaluates the corresponding GAPS/electric weights on the exact Rust-resampled 16 kHz mono rhythm and lead waveforms. Format: four f32 planes with sidecar-verified audio/model SHA-256, shape and payload digest. FP32 with TF32 off: vs the installed ONNX on a 10 s dev segment, max absolute posterior error was 0.0000116 (GAPS), 0.0000118 (electric). This is numerical parity, not a score.

The ignored `eval_cached_real_exports` calls `transcribe::run` with the same request as `transcribe --no-others --fingering learned`. Only CRNN inference is substituted in the Rust test build; sidecars explicitly mark it. Actual separator decisions, stereo lead gate, techniques, beat clock, bass, tuning, fingering, export and scorer remain in the evaluation. Fresh native CLI controls use the same separated floats, no posterior substitution. All weights stay outside Git; electric remains an opt-in local model (no distribution license). Scratch launchers: `$S/run_native_frozen.py`, `$S/run_paired_frozen.py`; per-stage provenance in `$S/stereo-sep-v1/{queue,identity}.json`, `$S/verified-posts/v1/_producer/validation-{gaps,electric}.json`. With the machine under load, running multiple native full-song inferences simultaneously caused swapping; run one paired export worker instead.

## In progress

The original release solo check (GuitarSet 03–05, 12 excerpts; `$S/build-solo-before-sdk.log`) has median final F1 .85 / raw .89 / matched strings 79%. Native final solo and full stereo exports are in flight; no more tuning on real songs.
