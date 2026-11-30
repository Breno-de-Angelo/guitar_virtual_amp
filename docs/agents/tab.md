# Tab agent — real recordings, 2026-11-30

Branch `agent/tab`, based on `319ac4c`. The requested baseline is the archived `7734deb` app, not a rerun or a raw model score. All 45 recordings now have complete, scored GP5 exports for both frozen candidates. No audio, labels, checkpoints, per-song exports or personal corpus files are in Git.

## Result

On 27 held-out songs, the largest gain is the **opt-in local electric model**: note F50 .370 → .420, Tab F1 .207 → .232. Distorted recall .287 → .447. This is a precision/recall trade, not a general improvement in fingering: held-out precision .439 → .398 and matched-string accuracy .530 → .521. The default GAPS change is smaller: F50 .372, Tab F1 .211, recall .369, matched strings .542. Its mean F50 gain over the archive is not statistically resolved. Do not silently select electric by song or distribute its EGDB-trained weights.

Each cell is **note F50 / Tab F1 / matched-string accuracy / precision / recall**. Macro mean over the same songs and corrected references; no offset criterion. The two known failed alignments are excluded from both primary splits.

| Split | n | Archived GAPS | New GAPS (default) | New electric (local) |
|---|---:|---|---|---|
| Dev | 16 | .419/.274/.614/.492/.388 | .425/.276/.621/.474/.411 | .438/.285/.621/.440/.462 |
| Dev distorted | 6 | .333/.158/.455/.461/.267 | .344/.165/.473/.456/.284 | .365/.163/.449/.425/.341 |
| Dev clean | 4 | .555/.416/.737/.570/.543 | .559/.412/.723/.536/.585 | .577/.454/.777/.532/.634 |
| Dev acoustic | 6 | .416/.295/.690/.470/.406 | .416/.296/.702/.450/.423 | .419/.294/.688/.394/.467 |
| Held-out | 27 | .370/.207/.530/.439/.353 | .372/.211/.542/.419/.369 | .420/.232/.521/.398/.469 |
| Held-out distorted | 11 | .341/.185/.540/.467/.287 | .349/.194/.556/.451/.302 | .420/.235/.546/.412/.447 |
| Held-out clean | 11 | .379/.223/.539/.418/.373 | .378/.225/.549/.397/.391 | .418/.232/.506/.397/.466 |
| Held-out acoustic | 5 | .413/.219/.490/.421/.454 | .407/.216/.496/.398/.470 | .426/.226/.501/.371/.523 |
| All accepted (descriptive, not another test set) | 43 | .388/.232/.561/.458/.366 | .391/.235/.571/.439/.385 | .427/.252/.558/.414/.466 |

Paired, song-level bootstrap (10,000 resamples, seed 20261130), held-out change vs archive:

- GAPS: F50 +.0016 [−.0036, +.0067], Tab F1 +.0039 [−.0022, +.0108], recall +.0166 [+.0119, +.0220]. Sixteen of 27 F50s improved. Distorted F50 +.0075 [+.0009, +.0135]; the five acoustic songs averaged **−.0057 F50**, not a win in every genre.
- Electric: F50 +.0503 [+.0214, +.0818], Tab F1 +.0257 [−.0089, +.0680], recall +.1158 [+.0765, +.1601]. Twenty of 27 F50s improved. Distorted F50 +.0783 [+.0252, +.1351]. On 61,920 held-out reference attacks, archive/GAPS/electric produced 47,737/53,548/70,947 estimates, with 19,881/21,094/26,977 pitch matches. These are counts, not macro F1s.

### Separate control: what changed relative to this branch's starting point?

`319ac4c` already had the repeat merger and newer technique rules; it is not the archived `7734deb` binary. On the same 45 fresh stereo inputs we also reconstructed its **policies**: hash-checked original GAPS weights, .30/.10 thresholds, repeat merging on all parts, and the original second-percentile tuning. Current production assembly and the same verified caches did the rest. No frozen candidate was changed. On Rooster (unchanged tuning), the reconstructed control also reproduced the native pre-decoder GP5 byte-for-byte.

| Reconstructed control | n | F50 / Tab F1 / strings / P / R |
|---|---:|---|
| Dev | 16 | .409/.265/.611/.493/.374 |
| Held-out | 27 | .365/.205/.535/.442/.343 |
| Held-out distorted | 11 | .331/.179/.539/.470/.271 |
| Failed, separate | 2 | .049/.025/.380/.178/.030 |

Relative to this control, default GAPS gained .0063 F50 and .0053 Tab F1 on the holdout; on distorted songs it gained **.0175 F50** [+.0101, +.0247] and **.0142 Tab F1** [+.0045, +.0256]. Electric gained .0550 F50 [+.0260, +.0876] across the holdout. The acoustic caveat remains (default F50 .4111 → .4074 on five songs). This supplemental result isolates the branch changes; it does not replace the requested archived comparison.

## Shipping changes

- `guitar_crnn.rs`, `transcribe/mod.rs`: on **successful lead/rhythm separation** with built-in GAPS, keep the stock .30 onset/.10 frame decode. Read the *same* posteriors at .05/.03 and add an attack only if its peak is >.08 and an original attack on that part starts within 50 ms at an absolute interval of 5, 7, 12 or 19 semitones. No duplicate stock attacks, no weak-to-weak support and no second model inference. A distinct re-strike can shorten an overlapping tail. The built-in electric checkpoint uses .15 onset/.075 frame instead; offset .30 and 30 ms minimum duration are unchanged.
- On the second separator's **rhythm** output only, keep detected repeats: absence of a pick burst there is poor evidence of a held note. The isolated/lead sustain merger remains on. No chord is synthesized, and stereo lead gating, track admission, quantization and the learned string decoder are not loosened. No separator, first-stage-only, failed second-stage and pan fallbacks, Basic Pitch and custom checkpoints keep stock **extraction**. `d255785` narrowed eligibility to the measured path: every full real-song export verifies that its second stage succeeded, so this did not change a reported prediction. The actual decoder settings were frozen at `94168a4` before held-out scoring.
- `arrange.rs`: the guitar's second-percentile pitch still proposes a tuning. Veto a proposed Drop D only when E2 is ≥10% of all attacks, the entire sub-E tail is <10%, and E2 is at least twice as frequent as that tail. No song-title logic or change to bass tuning.
- `gp_tabs.py` / `relabel_real_tabs.py`: decode untagged legacy text field-by-field, preserve Western names, recognize explicit Cyrillic guitar/bass/drum labels, and keep ambiguous roles ambiguous. `score_real_tabs.py` now constructs only nearby onset edges instead of dense song-by-song distance matrices; it preserves mir_eval's exact matched pairs, including tie order. Other changes are research/evaluation tools and this handoff. Outside the named core modules, the small `basic_pitch.rs` hook shares identical model outputs **only in paired test builds**. No UI, separator, preset, installer, model distribution or shared roadmap edit.

## Where the notes went

Corrected archived dev: 48,572 reference attacks, 38,044 predictions, 18,630 pitch/onset matches. **29,942** reference attacks had no pitch match; another **6,885** could not match a string (11,745 Tab matches). Distorted alone: 13,049 without pitch and 2,395 further without string. Only 119 dev pitches were outside the union of the exported guitars' 0–22 fret ranges. Tuning matters more for placement than for recovering all the missing notes.

For diagnostics only, replay the 31 **saved mono** dev parts, original track selection and verified native beat grids. This is not the full-stereo result above. Distorted F50 / recall by stage of the branch-start GAPS decoder:

| Stage | Estimates | Matched | F50 / recall |
|---|---:|---:|---|
| Raw CRNN | 10,680 | 4,684 | .3271/.2643 |
| Merge unstruck repeats | 9,656 | 4,238 | .3045/.2372 |
| Prune weak | 9,656 | 4,238 | .3045/.2372 |
| Techniques | 9,574 | 4,194 | .3026/.2349 |
| Lead gate (mono power proxy) | 9,533 | 4,190 | .3027/.2347 |
| Quantized | 9,425 | 4,260 | .3077/.2384 |
| Fretted | 9,379 | 4,246 | .3075/.2378 |
| Scored GP5 | 9,379 | 4,232 | .3069/.2371 |

Most recall was already absent before assembly. The largest downstream loss was repeat merging: 1,024 estimates and 446 matches. `prune_weak` removed none here; `drop_bleed` applies to *other instruments*, not the guitar. Quantization can improve onset matches as well as remove events. GP5 evaluation interpolates within each bar rather than using the per-beat clock of the stage dumps. Restoring only rhythm repeats raises distorted post-merge F50 .3045 → .3271 and precision .4479 → .4537; restoring only lead repeats gives .3046 F50. The remainder cannot be attributed separately to separation, transcription and reference errors without trustworthy isolated recordings.

Dev mono GP5 ablations, identical parts, scorer and labels:

| Decoder / tuning | F50 | Tab F1 | Precision | Recall |
|---|---:|---:|---:|---:|
| Stock GAPS, old tuning, merge everywhere | .408 | .266 | .492 | .374 |
| Conservative tuning only | .409 | .268 | .495 | .374 |
| Tuning + rhythm repeats only | .418 | .276 | .497 | .385 |
| Tuning + supported weak attacks only | .417 | .270 | .472 | .402 |
| Tuning + both, GAPS | .425 | .276 | .475 | .411 |
| Electric stock .30/.10 + tuning | .405 | .269 | .522 | .367 |
| Electric .15/.075 + tuning, merge everywhere | .435 | .283 | .444 | .454 |
| Electric .15/.075 + tuning + rhythm repeats | .438 | .284 | .442 | .460 |

Uniform GAPS onset .20 gave .415/.269 F50/Tab F1 on this replay. The raw-posterior dev sweep also tested input normalization and tilt+normalization (both lost to unchanged waveforms at .15/.075); lowering electric further to .10/.05 gained <.001 gated F50 but lost .034 precision. No inference-time gain/tilt adjustment was kept.

## Tuning and hand position

A song can have multiple legitimate guitar setups. “All” = every predicted part has some reference tuning; “any” = at least one does; “same set” also requires every reference setup to appear. No artificial one-to-one pairing of separator parts with human GP tracks. Over **all 45** (including the two failed *timing* alignments for this tuning-only question):

| Ordered physical open strings, ignoring capo | Archive | GAPS | Electric |
|---|---:|---:|---:|
| All predicted parts match: dev / test / failed | 10/16, 17/27, 0/2 | 12/16, 19/27, 0/2 | 12/16, 20/27, 0/2 |
| All / any / same set, out of 45 songs | 27 / 35 / 24 | 31 / 36 / 28 | 32 / 32 / 29 |
| Matching individual parts | 59/84 | 63/84 | 60/85 |
| All parts match including capo (literal setup) | 26/45 | 30/45 | 31/45 |
| All parts match sounding open pitches (capo + frozen recording transpose) | 24/45 | 28/45 | 30/45 |

The E2 veto *alone* on identical dev note lists changes only Paranoid and The Trooper: open-tuning hits 22/31 → 24/31 parts, all-parts-correct 10/16 → 12/16 songs (`$S/stock_tuning_ablation.py`). Changing the note model can separately change its tuning evidence.

GAPS corrects **Paranoid** and **The Trooper** to standard and preserves Afterlife's real Drop D on rhythm. It **does not** correct Sunshine of Your Love's rhythm part; electric does. The GAPS rhythm GP5 has 78 D2 attacks but only 8 E2s; 65/78 of those D2 attacks match a reference D3 one-to-one within 50 ms if moved up an octave (the reference has no note below E2). This points to an octave error upstream, not a reason to declare every frequent D2 spurious. Electric also calls Afterlife standard, making its 259 reference pitches below E2 unreachable, and leaves 2,583/113,275 pooled reference pitches outside the 0–22 fret ranges, vs 1,462 for archive and GAPS. Do not read the song-level “all” count as tuning accuracy on every part.

No fingering decoder change. Replay of the archived pitches and grid events, corrected dev: current decoder .2734 Tab F1 / .6129 matched strings; per-note logit argmax .2779/.6225 but assigned colliding strings in **1,130/9,071 chords**. Enforcing distinct strings without stretch or movement costs gives .2740/.6147 and regresses the independent GuitarSet solo control from .5968 to .5891 Tab F1. On Paranoid the tagger itself ranks reference string 6 third on 254 matched MIDI-52 and 93 MIDI-50 notes, median logit gap 14.19. The original export had only 2/384 matched strings correct. The tuning fix does not fix this riff. Better audio-conditioned string/range evidence is the next experiment, not a title-specific 12th-fret bonus.

## References, split and alignment sensitivity

`316abc4` fixed the split before per-song scores: case-fold the first manifest column's audio stem, reserve `ac_dc_highway_to_hell` and `pantera_walk`, then use `sha256(id.encode()).digest()[0] % 2`: 0 dev, 1 held-out. Manifest order, tab variant, transpose, matching tolerance and alignment stay fixed. Pool all eligible guitar tracks on each side. Pitch matching is one-to-one within 50 ms; Tab F1 additionally requires the same string (not a separate fret-number match under different tunings). String accuracy uses the pitch-matched pairs. These metrics do not adjudicate note durations, bends or whether two playable voicings sound equivalent.

Simply decoding Cyrillic changed **no** automatic track selection on the 45 selected pairs. Paranoid's two task-identified parts have fretted articulations, non-guitar MIDI patches and ambiguous role names. They were included by an explicit review bound to the original GP file's SHA-256, not by promoting every “solo” or “melody.” The retained transpose and cached DTW features reproduced all 113 archived bar anchors, both old track files and the old union byte-for-byte. The corrected union has 1,736 vs 1,587 notes (+170/−21 complete rows under the original unrounded 30 ms deduplication). Dev goes 45→47 tracks, 48,423→48,572 notes. Holdout (68 tracks / 61,920 notes) and failures (5 / 2,783) are unchanged. Existing dev JSON rows on original references match the archive verbatim. Original→corrected dev F50/Tab: archive .420/.274→.419/.274; new GAPS .426/.276→.425/.276; electric .440/.285→.438/.285.

Predeclared sensitivity, **F50 / Tab F1** per song:

| Alignment | Song | Archive | GAPS | Electric |
|---|---|---|---|---|
| Failed; excluded | Highway to Hell | .017/.005 | .023/.005 | .122/.019 |
| Failed; excluded | Walk | .080/.042 | .081/.050 | .040/.017 |
| Low confidence; dev | Paranoid | .301/.002 | .332/.002 | .420/.014 |
| Low confidence; held-out | Purple Haze | .292/.155 | .282/.149 | .316/.143 |
| Low confidence; held-out | Smells Like Teen Spirit | .128/.110 | .139/.121 | .347/.313 |
| Low confidence; held-out | Creep | .218/.058 | .215/.053 | .260/.042 |
| Low confidence; held-out | The Boxer | .216/.057 | .240/.063 | .325/.090 |
| Low confidence; held-out | Every Breath You Take | .408/.129 | .405/.139 | .606/.218 |

The two failures separately average .049/.024 → .052/.028 (GAPS) or .081/.018 (electric); these are not reliable accuracy estimates. The six low-confidence songs **remain** in the primary 43. On just the other 22 held-out songs: .397/.231 → .398/.235 or .431/.249, so the electric improvement is not entirely driven by suspect labels. Fan tabs still need manual alignment/part audits; more estimates are not automatically better tabs.

### Follow-up: sensitivity to alternative fan tabs

No new inference or tuning. On the same recording, compare the frozen primary chart against **every** other accepted, nonempty chart; exclude the primary source, identical source GP bytes and identical label unions. Keep the original alternative alignments and labels, average alternatives within song first, and compare each model on the **same eligible songs**. This measures combined chart/warp disagreement, not ground truth or a new independent holdout.

| Eligible cohort | Charts compared | Primary vs alternate reference F50/Tab | Archive primary → alternate | GAPS primary → alternate | Electric primary → alternate |
|---|---:|---|---|---|---|
| Dev, 13/16 songs | 20 alternates | .647/.551 | .460/.305 → .433/.282 | .462/.303 → .435/.281 | .457/.297 → .424/.276 |
| Held-out, 16/27 songs | 27 alternates | .675/.572 | .366/.208 → .346/.228 | .367/.214 → .350/.233 | .407/.213 → .384/.244 |

Electric's held-out **note** advantage over the archive persists: +.041 on primary charts, +.038 with alternate charts. Its Tab F1 gain is more reference-sensitive: +.005 vs +.015. GAPS alternate gains are +.004/+ .005. Neither failed-alignment song has an eligible alternate. Dev does not show an electric gain on this particular subset: do not extrapolate to songs without alternate charts or select a preferred label after the fact. The primary benchmark above is unchanged. Reproduce with the variables below:

```sh
for k in dev test suspect; do
  "$AL" -B scripts/train/score_alternate_tabs.py --manifest "$S/frozen-refs/corrected/$k.tsv" --pairs "$R/pairs" --names "$R/app_in" --repo "archive=$R/app_head" --repo "gaps=$S/gpu-94168a4/gaps" --repo "electric=$S/gpu-94168a4/electric" --out "$S/alternate-$k.json"
done
```

## Fidelity and controls

- Full stereo, not the mono diagnostic: exact installed BS-RoFormer SW and listra92 outputs cached as FLOAT WAVs; source and second-stage input PCM verified by SHA-256. `eval_cached_real_exports` runs **`transcribe::run`**, same request as the batch CLI with `--no-others --fingering learned`. No human notes or timing enter inference. Track admission, stereo lead gate, bass, techniques, arrangement and GP5 export run in Rust. All 129 common GAPS track FLACs were byte-identical to the archive; electric added two parts and omitted one, with all 128 common FLACs identical.
- CRNN acceleration used the same model weights, FP32 with TF32 off. Model bytes, exact Rust-resampled mono samples, output shape and posterior bytes are hash-bound; the first 10 s check vs installed ONNX differed by at most .0000116 (GAPS) / .0000118 (electric). For 9 songs per candidate the beat net ran natively, for 36 it used CPU ONNX logits and the **native beat decoder**, with every archived app bar anchor verified before use. Candidate note extents still select their own bars. Independent check on all 45: **6,279/6,279** archived app bar anchors identical; on 16 dev songs all **10,084** intra-bar beat times and all meters identical to native. Three CPU cores on `spark-ef6b` used its existing read-only WAVs; no recording/labels transferred, no Spark GPU work. Paired exports reuse only identical beat and Basic Pitch outputs, never note decisions between models. Research sidecars identify this path.
- The earlier mono dev sweep used GPU TF32 and is diagnostic rather than a bitwise native baseline. On the first 900 retained Rooster frames, mean absolute error of those old caches against the installed native-weight ONNX was .000075 (GAPS) / .000079 (electric); alternate electric checkpoints were .011–.014. `$S/verify_dev_model.py` reruns this identification. Final exports below used the stricter verified caches.
- Native CLI controls use the same cached stereo waveforms but run all note/beat inference natively. Rooster GAPS and Paranoid electric produced byte-identical GP5s, including 2,810 / 929 pooled guitar attacks. The three held-out control songs (More Than Words, Smells Like Teen Spirit, Wind of Change) were selected before their results by minimum SHA-256 of `validation:<id>` within each test genre. **All eight native GP5 files** (two dev controls plus both models on all three held-out controls) are byte-identical to their accelerated counterparts, and the bar clocks are identical. The last two electric controls used the final scoped release binary. `$S/check_native_parity.py` checks both native output dirs and writes `$D/native-parity.json`. This validates the acceleration on the checked songs, not a claim that 90 native CLI inferences were run.
- Native GuitarSet 03–05 (12 evenly spread excerpts, no separation, learned fingering; the project's own 80 ms final / 50 ms raw metric): **all 12 per-excerpt score lines identical** before/after, median final F1 .85, raw .89, matched string/fret 79%. No gains claimed there. Independent first-stage-only control: native GAPS stock vs hypothetically relaxed .7589→.7688 note F50, precision .7901→.7821; electric .8266→.8288, precision .8589→.8146. Used all 12 available held-out EGDB Marshall BS-only stems (267.30 s; 12/41 broader manifest entries exist locally), same raw/post-repeat/prune pipeline, one-to-one 50 ms, original labels. This does not establish that calibration should be broadened to arbitrary pan/first-stage inputs; those remain stock.

## Reproduce / resume

Linux laptop variables and ordinary release verification:

```sh
cd ~/gva_agents/tab
S=~/gva_agents/tab-out; R=~/gva_real; D="$S/score-94168a4"
AL=~/.local/share/guitar_virtual_amp/tools/align-venv/bin/python
BENCH=~/.cache/gva_test/bench-venv/bin/python
sdk=~/.local/alsa-dev/usr/lib/x86_64-linux-gnu
export PKG_CONFIG_PATH="$sdk/pkgconfig" LIBRARY_PATH="$sdk" CARGO_BUILD_JOBS=6
export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 NUMBA_NUM_THREADS=1 MKL_NUM_THREADS=1
cargo build --release --workspace --exclude guitar_android --locked
cargo test --release --workspace --exclude guitar_android --locked -- --test-threads=2
cargo clippy --release --workspace --exclude guitar_android --locked -- -D warnings
GVA_CHECK_DEV_BASELINE=1 "$AL" -B -m unittest discover -s scripts/train -p 'test_*.py' -v
"$AL" -B -m doctest scripts/train/score_real_tunings.py
```

Verified locally: release workspace build; **439 tests passed, 17 ignored**; Clippy with `--all-targets -- -D warnings`; 18 Python unit tests and five tuning doctest examples. The ignored real-recording and GuitarSet benchmarks above were run separately.

The frozen `{dev,test,suspect}.tsv`, review, warp and all derived data stay in scratch. `frozen-refs/{audit.tsv,reproduce.txt}` gives the exact reference-only cold replay. To rescore the canonical exports (change `test` to `dev` or `suspect` throughout):

```sh
"$AL" -B scripts/train/relabel_real_tabs.py --splits "$S" --pairs "$R/pairs.tsv" \
  --trusted-feature-cache "$R/cache" --reviewed "$S/reviewed-tracks.tsv" --out "$S/frozen-refs"
for model in archive gaps electric; do
  p="$S/gpu-94168a4/$model"; [ "$model" != archive ] || p="$R/app_head"
  "$AL" -B scripts/train/score_real_tabs.py --repo "$p" --names "$R/app_in" \
    --manifest "$S/frozen-refs/corrected/test.tsv" --out "$D/$model-corrected-test.json"
  "$AL" -B scripts/train/score_real_tunings.py --repo "$p" --names "$R/app_in" \
    --pairs "$R/pairs" --manifest "$S/frozen-refs/corrected/test.tsv"
done
"$AL" -B scripts/train/compare_real_tabs.py "$D/archive-corrected-test.json" "$D/electric-corrected-test.json"
```

`$S/final_report.py` ran all three splits, asserted **zero missing or duplicate songs**, and checked the independent summary against the canonical scorer row-for-row. `$D/{summary-gpu.json,final-paired-summary.txt,parity.json}` and the per-model/per-split score and tuning reports contain the underlying numbers. Dev `old` vs `corrected` manifests differ for Paranoid only.

The simplest independent rerun uses only the ordinary app, not a test harness or previously predicted notes:

```sh
target/release/transcribe --no-others --fingering learned --guitar-model gaps --repo "$S/native-fresh-gaps" "$R/app_in"
target/release/transcribe --no-others --fingering learned --guitar-model electric --repo "$S/native-fresh-electric" "$R/app_in"
```

To replay exports with the existing, verified local caches, put **only** absolute `app_in/Artist - Title.wav` alias paths, one per line, in `$S/aliases.lst` (e.g. `python3 -c 'import json,sys;print("\n".join(r["app_in"] for r in json.load(open(sys.argv[1]))))' "$S/stereo-sep-v1/queue.json" > "$S/aliases.lst"`). Use a **fresh** output dir, or list only unfinished songs. The native check needs no posterior cache:

```sh
unset GVA_EVAL_CACHE GVA_GUITAR_MODEL
GVA_EVAL_EXPORT_LIST="$S/aliases.lst" GVA_EVAL_EXPORT_REPO="$S/owner-paired" GVA_EVAL_GUITAR_MODEL=both \
 GVA_EVAL_CRNN_POSTS="$S/verified-posts/v1" GVA_EVAL_BEAT_POSTS="$S/beat-posts" GVA_EVAL_BEAT_ARCHIVE="$R/app_head" \
 bash "$S/stereo-sep-v1/with-cache.sh" cargo test --release --workspace --exclude guitar_android \
 eval_cached_real_exports -- --ignored --nocapture --test-threads=1
bash "$S/stereo-sep-v1/with-cache.sh" target/release/transcribe --repo "$S/owner-native" --no-others \
 --guitar-model electric "$R/app_in/Black Sabbath - Paranoid.wav"
```

For the branch-start control, use the same cached-export invocation with `GVA_EVAL_GUITAR_MODEL=branch-control`, `GVA_GUITAR_MODEL=$HOME/.local/share/guitar_virtual_amp/tools/models/guitar_gaps_crnn.onnx` and a fresh output directory. This test-only mode rejects other model bytes. `$S/{run_branch_control.py,branch_report.py}` published and scored all 45; `$D/control-corrected-{dev,test,suspect}.json` and `$D/control-to-{gaps,electric}-{dev,test,suspect}.json` hold the paired comparisons.

Prefill/provenance: `$S/stereo-sep-v1/{start.sh,produce.py,identity.json}`, `$S/verified-posts/v1/_producer/{start.sh,validation-gaps.json,validation-electric.json}`, `$S/beat-cache/{start-worker.sh,worker.py,validate_grids.py}`. The final two launchers have **session deadline guards**; old caches do not require starting those jobs. Use the normal native CLI without the wrapper for new audio. GAPS ONNX SHA-256 starts `8b3b3dbe3758`, electric `c9fb6c4aca45` (`runs/spark_tf32/model.onnx`). No changes were made to the user's installed models, app config, original datasets or other branches.

Additional exact commands (scratch scripts and `.log`/`.json` outputs live next to their inputs):

```sh
GVA_GUITARSET="$HOME/.cache/gva_test/guitarset" GVA_EVAL_PLAYERS=03,04,05 GVA_EVAL_LIMIT=12 \
 GVA_EVAL_FINGERING=learned GVA_EVAL_CACHE="$S/solo-cache-final" cargo test --release --workspace \
 --exclude guitar_android eval_guitarset -- --ignored --nocapture --test-threads=1
for c in baseline tuning rhythm-only chords-only final-gaps electric-stock electric15 final-electric; do
  bash "$S/saved-tabs/replay.sh" dev "$c"
  "$AL" -B scripts/train/score_real_tabs.py --repo "$S/saved-tabs/runs/$c/repo" --names "$R/app_in" \
    --manifest "$S/frozen-refs/corrected/dev.tsv" --out "$S/saved-tabs/$c-dev.json"
done
"$AL" -B scripts/train/score_tab_stages.py --run "$S/saved-tabs/runs/baseline" \
 --manifest "$S/frozen-refs/corrected/dev.tsv" --out "$S/stages-dev.json"
PYTHONPATH=scripts/train "$AL" -B "$S/raw_dev.py" "$S/frozen-refs/corrected/dev.tsv" "$R" "$S" gaps electric --report raw-recheck
PYTHONPATH=scripts/train "$AL" -B "$S/probe_support.py"
PYTHONPATH=scripts/train "$AL" -B "$S/repeat_study.py"
for f in inputs study controls octaves; do PYTHONPATH=scripts/train "$BENCH" -B "$S/finger_position_$f.py"; done
"$AL" -B "$S/whole-stem-control/build_and_score.py"
"$AL" -B "$S/tuning_examples.py"
"$AL" -B "$S/stock_tuning_ablation.py"
"$BENCH" -B "$S/verify_dev_model.py"
python3 -B "$S/beat-cache/build_validate_grid.py" && "$AL" -B "$S/beat-cache/validate_grids.py"
python3 -B "$S/check_native_parity.py"
```

Merge notes: use the full `agent/tab` history from `319ac4c`; in particular `98060bf` (thresholds) without `94168a4` (rhythm attacks) and `d255785` (successful-split guard) is not the evaluated shipping policy. No other worktree or shared roadmap needs a matching patch. The local and Spark prefill jobs and native controls finished; the read-only source data and intentional output/cache artifacts are separate.

Next: verify the six suspect alignments manually before adding any training labels; collect independent distorted recordings with known strings/tunings to test audio-conditioned positions. Open tunings, shared tuning between guitars and capo inference remain unsolved. Preserve the native CLI controls and the frozen real-song test: do not use it for another threshold search.
