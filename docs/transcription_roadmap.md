# Automatic tablature: evaluation and model roadmap

Research plan for the `transcribe/` pipeline. The goal is the best tab we can get from a
commercial recording, using any model or dataset whose license allows non-commercial use.
Status and measured numbers of the current pipeline are in `ROADMAP.md` ("Automatic
tablature"); this file covers what to measure next, where each candidate method is expected to
fail, and which models are worth training.

Ground rules:
- **Measure before switching.** Every change goes through the same benchmark matrix (Phase 0) and
  is kept only if it wins on the sets it targets without losing on the others.
- **Downstream metrics decide.** A separator is judged by the note F1 of the tab made from its
  stem, not by SDR alone; a note model by the final tab, not only by its raw F1.
- **Hardware:** training and data generation on several DGX Sparks (see "Compute plan");
  the RTX 4070 Laptop (8 GB, 14 GB RAM) stays the development and **inference target**: any model
  the app uses must run there (or on CPU), whatever size it was trained at.
- **Runtime:** Python sidecars are acceptable (as Demucs is today). Porting to tract/ONNX comes
  after a model has won.
- **"Known"** failure modes below are measured here or reported by the authors; **"expected"**
  ones are hypotheses that the benchmark has to confirm.

---

## Phase 0: benchmark that matches the literature

The current numbers (`ROADMAP.md`) are note F1 at 80 ms on the final quantized tab. Papers report
other metrics, and there is no real band-recording test set yet. Both block every later decision.

### 0.1 Metrics (add to `transcribe/eval.rs`)

| Metric | Definition | Compares with |
|---|---|---|
| Note F50 | mir_eval onset F1, 50 ms, pitch, on raw notes before quantization | MT3, YourMT3+, MuScriptor, GAPS, TART stage 1 |
| Note F50 + offset | mir_eval with offset tolerance max(50 ms, 20% of duration) | MuScriptor, Kong et al. |
| Tab F1 | Note F50 match that also has the same string and fret | TART (71.8% string-fret, 54.08% end-to-end), Noise2Fret |
| String accuracy | Share of matched notes on the reference string (exists: `eval_fingering`) | MIDI-to-Tab, Fretting-Transformer |
| Final-tab F1 | Current metric (80 ms, after quantization) | Our history |
| Octave errors | Share of reference notes found only an octave or two away (exists) | Distortion diagnosis |
| Technique P/R/F1 | Per class: bend, release, vibrato, slide, hammer/pull, palm mute, harmonic, dead note | TART stage 2, IDMT papers |
| Track count | Right number of guitar tracks (exists: `eval_guitar_pairs`) | None published |
| Cost | Wall time and peak RAM for a 4-minute song, CPU and GPU | Feasibility |

### 0.2 Test-set matrix

Splits must stay fixed: any set used for training (Phase 2) keeps its test part out.

| Set | Audio | Labels | On disk | Tests |
|---|---|---|---|---|
| GuitarSet players 03-05 | Solo acoustic, mic | Notes + strings | Yes | Clean baseline, fingering |
| GuitarSet x presets (`GVA_EVAL_TONE`) | Same, through the app's chains | Same | Yes | Tone robustness |
| EGDB test (`eval_manifest`, `eval_egdb.tsv`) | Electric DI, Marshall, Mesa, Plexi, 5 real recordings | Notes + strings | Yes (48 per tone) | Amp tones, fingering on electric |
| EGSet12 | Real solo electric, Telecaster into a miked amp (12 items) | Notes + strings (JAMS) | Yes | Real electric, fingering, aligner validation |
| Guitar-TECHS P3 + techniques | Electric DI and miked amp | Notes (hexaphonic MIDI), techniques | Yes (12 + 12) | Real electric, techniques |
| IDMT-SMT-Guitar | DI, isolated notes and licks | Notes + expression style | Yes (657, 86 tech) | Techniques |
| GOAT test | DI + 5 amp renders | Guitar Pro tabs with techniques | Yes (7 x 6 tones) | Tab F1, techniques. Small: report per item |
| Mixes (`make_mixes.py`) | Labelled guitar over MUSDB drums/bass/vocals | Notes | Yes (77) | Separation, full mix |
| MoisesDB (`prepare_moisesdb.py`) | 222 real multitrack songs, 60 s each, mix + isolated guitars | None (references from the isolated guitars) | Yes | Separation and mix robustness on real productions |
| RWC-P (`fetch_rwc.py`, `prepare_rwc.py`) | 100 real band recordings (RWC 2.0, CC BY-NC 4.0), 89 with guitar | Guitar notes from the community-aligned MIDI (checked by hand), no strings | Labels prepared | Guitar notes in real mixes: F50 and octave errors, not Tab F1 |
| MulTTiPop (`prepare_multtipop.py`) | 572 segments of commercial songs, audio on YouTube (CC BY 4.0, evaluation only) | Guitar notes from fan MIDI, beat-aligned, no strings | Labels prepared (406 segments); audio not downloaded | Guitar notes in varied real songs, weaker reference |
| GP SoundFont renders (`eval_transcription`) | User's Guitar Pro files, synthesized | Tabs | Yes | Whole pipeline, multi-track |
| **Real songs (new, 0.3)** | Commercial recordings | User's GP tabs aligned to the audio | One song ("So Far Away") | The actual use case |

### 0.3 New: real-song benchmark by tab-to-audio alignment

MuScriptor built its 11k-hour real dataset by aligning symbolic scores to recordings: bar-line
interpolation where bar positions are known, otherwise DTW on chroma + onset features with the
Sync Toolbox (Müller et al. 2021), and rejection of pairs with a high warping cost. The same
works here:
1. Pick 30-50 songs from the user's tab library that have an official or high-quality GP tab.
2. Render the tab (synth already exists), align render to recording with `synctoolbox`, reject
   bad warps.
3. Hand-check 20-30 of them in the tab player (`SyncMap` already exists) and keep only those.
4. Score with the Phase 0.1 metrics. Tab errors (wrong positions, simplified parts) limit the
   ceiling: report it as "agreement with a human tab", not ground truth.

The aligned set doubles as **training data** for Phase 2 (keep the hand-checked songs for test).

**Status (tooling done; one real song, "So Far Away", has an aligned reference tab).** `scripts/train/align_tabs.py` aligns a user's GP tab
(GP3-8) to their recording with synctoolbox MrMsDTW (quantized chroma + DLNCO from the tab's notes,
all pitched tracks; best chroma transposition on 1 Hz CENS, ±2 semitones applied to the labels).
It writes per-guitar-track notes in recording time (`onset offset pitch velocity technique string
fret`), a hand-check copy of the tab (repeats written out) with a `.gvtab.json` sidecar so the Tabs
page plays the recording in sync, a checklist, and the manifests `eval_real.tsv` (hand-checked
pairs only), `eval_real_tracks.tsv` and `train_real_unchecked.tsv`.
The copy and sidecar are checked by playing them on the Tabs page (`guitar_core/examples/tab_sync_check.rs`,
which loaded them through the app's own code, was removed).
Validation on recordings with known note times (`validate_tab_align.py`): note F1 at 50 ms between
aligned tab and labels is 0.92 on EGSet12 (median onset error 12 ms) and 0.80 on the GOAT test
split (18 ms), 0.84 / 0.73 with per-bar tempo drift plus an intro, and 0.48-0.54 over unrelated
MUSDB backing. The tab's own timing on these click-tracked sets gives 0.95 / 0.92, the ceiling.
Rejection (`cost_ratio` > 0.70 or `stall` > 0.10) kept 121/128 correct pairs and rejected all 168
wrong-tab pairs and all 28 tabs with 15-25% of their bars removed; the margin to the closest wrong
pair is thin (cost 0.56, stall 0.103). Known gaps: no local handling of tab-recording structure
differences (rejection only), per-song offsets of 30-40 ms on some items, per-bar cursor sync.
Next: collect 30-50 pairs, hand-check 20-30, record the current pipeline's row.

**Exit criterion for Phase 0:** one command produces the full matrix (sets x metrics) for a
pipeline configuration, and the current pipeline's row is recorded as the baseline.

---

## Phase 1: evaluate existing methods, stage by stage

Each stage swaps one component and keeps the rest. Candidates are listed by expected payoff.

### 1.1 Source separation

| Candidate | Notes | Known / expected failures |
|---|---|---|
| Demucs `htdemucs_6s` (app fallback) | MIT | Known: weak guitar stem (MSST lists no guitar SDR for it). Expected: guitar leaking into `other`/`piano`, synth pads and organ into `guitar`, transient smearing that creates false onsets |
| [BS-RoFormer SW 6-stem](https://huggingface.co/FractalSurfer/BS-RoFormer-SW-6stem) (app default when installed, since 2026-11-25) | Community checkpoint run in MSST; original author account deleted, license unclear | Expected: better isolation, slower (transformer on full STFT), same one-stem-for-all-guitars limit |
| [Banquet](https://arxiv.org/abs/2406.18747) (query-based) | Beat `htdemucs_6s` on guitar on MoisesDB with 24.9M parameters; can query narrow classes (clean acoustic guitar) | Expected: query by class, not by part: two electric guitars still come out together |
| [MVSep guitar](https://mvsep.com/algorithms/17) (MDX23C/RoFormer ensemble) | Web service; check whether weights are downloadable | Online only, ToS for uploads |
| No separation, MuScriptor on the mix (1.2) | Tests whether separation is needed at all | See 1.2 |

How to measure: final-tab F1 on the Mixes set and the real-song set, per separator; SDR on
MoisesDB guitar stems only as a diagnostic. Also check that the pan split (`stereo.rs`) still
works on each separator's stereo output (`eval_guitar_pairs`).

**Status (2026-11-30):** every downloadable guitar checkpoint ranked in the top of MVSep's guitar
leaderboard was run on the 55 held-out MoisesDB songs, scored by SDR and by note F50 ("Separator
comparison" under Results). BS-RoFormer SW stays: nothing downloadable beats it, and SDR and
note F50 rank the candidates the same way. Not run yet: Banquet (its paper puts it ~0.9 dB above
`htdemucs_6s` on MoisesDB guitar, far below SW), SAM Audio (generative, so SDR is unfair to it;
needs the note score only), MVSep's online-only ensembles, and alternatives for the second stage
(drypaint's lead/rhythm HTDemucs, other karaoke models).

### 1.2 Note transcription (guitar)

| Candidate | Notes | Known / expected failures |
|---|---|---|
| GAPS CRNN (app default) | Kong et al. architecture, classical guitar weights | Known: 0.24 on "Metal High Gain", octave errors mostly an octave low, 0.02 on a low 8-string riff; trained on solo guitar, so a stem with bleed confuses it |
| Fine-tuned electric CRNN (`runs/electric_v1`, `electric_gs_v2`) | Done (results below); `electric_gs_v2` is a local option in the app (`guitar_electric_crnn.onnx`), not the default because of EGDB's license | Expected: improves amp tones; still sees only clean, isolated guitar during training, so separation artifacts remain unseen (see T1) |
| Basic Pitch (current fallback) | Small, generic | Known: reports string harmonics as notes; 0.32 on high gain |
| [MuScriptor](https://github.com/muscriptor/muscriptor) small / medium / large | Decoder-only transformer, 100M / 300M / 1.3B, trained on 11k hours of real aligned music. "Distorted E-Guitar" is its 2nd most frequent class (in ~47% of tracks), "Clean E-Guitar" and "Acoustic Guitar" are separate classes; instrument conditioning. CC-BY-NC weights | Known: cannot represent two notes of the same pitch on the same instrument (onset F1 drops from 60.4 to 51.8 on its test set when such notes are kept); no velocity; offsets weaker than onsets; 5 s segments. Expected: all guitars in one class merged into one part; clean vs distorted class confusion splitting one guitar into two; slow autoregressive decoding on CPU |
| [YourMT3+](https://github.com/mimbres/YourMT3) (YPTF.MoE) | Multi-instrument, open | Known (MuScriptor paper): poor on real-world mixes; MuScriptor beats it by a wide margin |
| MuScriptor on the separated stem vs on the mix | Its instrument conditioning may be enough without Demucs | Expected: stem input removes confusion with keys/synths, but MuScriptor was trained on mixes, so stems are out of its distribution |
| TIT ([EGDB-PG](https://arxiv.org/abs/2504.07406), 2025) | Tone-embedding transcriber trained on many amp/cab configurations | Check whether weights are released |
| [EG-VAE](https://arxiv.org/pdf/2608.05513) tone removal as a preprocessor | Turns amped guitar back into something like DI before transcription | Check weights. Expected: helps the CRNN on distortion, may invent or smear notes on dense chords |

How to measure: Note F50 and octave errors on every set of the matrix; MuScriptor once with
conditioning `{distorted_electric_guitar}`, once with the song's full instrument set, once without.

### 1.3 Beats, bars, meter

Current: Beat This! `final0` (since 2026-11-25; `small0` when final0 isn't installed) +
bar-pointer Viterbi. With small0: tempo right 59/60, bar lines 57/60 on the GuitarSet set in
`ROADMAP.md`; final0 results are under "Results so far". Low priority, but cheap to check.

| Candidate | Known / expected failures |
|---|---|
| Beat This! `final0` (bigger checkpoint of the same model) | Measured and adopted: beat CMLt 0.80 -> 0.92 on GuitarSet comp (see results) |
| [AlignBeat](https://arxiv.org/abs/2510.14391) | Reports +3.6 points downbeat CMLt over Beat This! |
| [Explore This!](https://arxiv.org/abs/2610.14817) (learned tatum grid, 2026) | New; checks whether a tatum grid helps our 16th/triplet quantizer |
| All neural trackers | Known ([SMC blind spot](https://arxiv.org/abs/2605.12287)): confident-but-wrong on slow, rubato and expressive music, double-tempo on slow songs. Ours: compound meters written as 2/4 or 6/4 with triplets instead of 6/8 |

How to measure: bar-line alignment and Final-tab F1 on the GP renders and the real-song set
(GuitarSet has almost no meter variety).

### 1.4 Techniques

Current: rules on Basic Pitch's pitch contour, single-note lines only, checked on synthetic tones
only. Labelled data is already on disk (IDMT, Guitar-TECHS techniques, GOAT tabs), so this is the
cheapest stage to measure.

| Candidate | Known / expected failures |
|---|---|
| Current rules | Known: no palm mute, harmonics, dead notes, tapping; chords skipped. Expected: Basic Pitch's contour gets noisy under distortion, so bends/vibrato are missed exactly where they are most common; hammer-on rule (no pick attack) breaks with compression and high gain |
| TART stage 2 (MLP technique classifier) | Check whether code/weights are released; trained on clean data |
| Per-note classifier we train (T3) | See Phase 2 |

How to measure: technique P/R/F1 per class on IDMT tech, Guitar-TECHS techniques and GOAT test,
clean and through presets.

### 1.5 Fingering (string and fret)

Current: the learned tagger (T2 step 1, `transcribe/fingering_net.rs`) when its local model is
installed, else the Viterbi over hand positions with a GuitarSet string prior (75.4% string
accuracy on GuitarSet 03-05, 65.4% on 10 human GP tabs).

| Candidate | Known / expected failures |
|---|---|
| Viterbi (fallback) | Known: weights fitted on few tabs; no long-range context (riff repeated in another position, idiomatic shapes, open-string pedal tones) |
| [MIDI-to-Tab](https://arxiv.org/abs/2408.05024) (BART, DadaGP pre-training) | Check weights. Expected: copies tab-site conventions (DadaGP is user tabs); blind to audio |
| [Fretting-Transformer](https://arxiv.org/abs/2506.14223) (T5) / [open-fret](https://github.com/Sidmaz666/open-fret) reimplementation | Check weights; same expectations |
| [Note-event tokenization + pitch-valid decoding](https://arxiv.org/html/2607.26440) (2026) | Beats Fretting-Transformer, much better on small data; constrained decoding removes impossible string/pitch pairs |
| TART stage 3 (audio-conditioned T5) | Uses timbre to tell strings apart (the same note sounds different on the B string and the G string); check weights |

How to measure: string accuracy and Tab F1 with true notes (`eval_fingering`) and with
transcribed notes, on GuitarSet 03-05, EGDB test, GOAT test, user tabs, real-song set.

### 1.6 Tab assembly

Not model-dependent, but visible to the user. Evaluate on the GP renders and real-song set:
tuning detection (drop D, half step down, 7/8 strings), capo, quantization (16th triplets, 32nds,
6/8), repeated sections written consistently.

### 1.7 Bass

Current: Basic Pitch. Compare with MuScriptor ("E-Bass" is its 3rd most frequent class) on the
real-song set. Bass fingering uses the same Viterbi.

**Exit criterion for Phase 1:** one winning configuration per stage, with the matrix row recorded.
That configuration is the baseline for Phase 2.

---

## Phase 2: models to train

Ordered by payoff per effort. Each lists data, compute, and the specific failure it targets.
Compute assumes the DGX Sparks ("Compute plan"); times are estimates until the throughput probe
there is done.

### T1. Electric guitar CRNN, separation-aware (extends the run in progress)

Targets: distortion octave errors, notes lost to separation artifacts.
- Keep the current recipe (EGDB, Guitar-TECHS, GOAT, GuitarSet; many tones per performance).
- **Train on what inference sees:** mix labelled guitar over backing (`make_mixes.py`, MUSDB and
  MoisesDB), run the chosen separator from 1.1, and train on the separated stem with the original
  labels. The model then learns the separator's bleed and artifacts.
- More tones: the app's presets (`render_tones`), NAM captures the user owns. TONE3000 terms
  forbid bulk download, so no scraping their catalog for training.
- Optional pseudo-labels: MuScriptor-large guitar notes on real songs, kept only where they agree
  with the aligned GP tab (0.3).
- Compute: hours per run (laptop runs: ~1-2.5 s/step, 5-8k steps). On the Sparks: one
  configuration per node (tone sets, with/without separated stems, learning rates) instead of one
  run at a time; larger batches also allow unfreezing BatchNorm, which the laptop recipe keeps
  frozen because of batch size 4. Stays a CRNN of the same size, so tract inference is unchanged.
- Measure: Note F50 on EGDB/Guitar-TECHS/GOAT tests per tone, Mixes set through the separator.

### T2. Fingering model

Targets: the 65-75% string accuracy ceiling of the Viterbi.

Step 1 done: an encoder tagger (results under "Learned fingering" below) beats the Viterbi on every
set with true notes, most on EGDB and solos. Next:
- Integrated (2026-11-25): `transcribe/fingering_net.rs` runs the "ship" tagger (seed 3, best
  validation) in tract with the Viterbi as fallback; see "Learned fingering" below for the
  in-app numbers. Retrain without EGDB if its authors don't allow redistribution.
- Data for player diversity: DadaGP (research access on request) for pre-training, then fine-tune
  on the current sets.
- The T5-style seq2seq below only after DadaGP pre-training: without it, larger models don't help.

Original plan:
- Model: T5-small-sized encoder-decoder (~60M), note-event tokens, pitch-valid constrained
  decoding (2607.26440), tuning as a prefix token.
- Data: DadaGP (26k GP songs, research access on request), then fine-tune on GuitarSet 00-02,
  EGDB train, GOAT train. Train augmented with transcription noise (dropped, extra and shifted
  notes from our own CRNN outputs) so it tolerates real input.
- Step 2: condition on audio. Add the CRNN's frame embeddings at each note onset to the encoder
  (as TART's audio-conditioned T5); GuitarSet, EGDB and GOAT give string labels with audio.
- Compute: one Spark, well under a day for DadaGP pre-training at this size; run seeds and
  tokenization variants on separate nodes. ~60M parameters still runs on CPU in the app.
- Measure: 1.5 metrics; must beat the Viterbi on held-out GuitarSet 03-05 and real-song set.

### T3. Per-note technique classifier

Targets: missing palm mute, harmonics, dead notes; rules failing under distortion.
- Input: CQT patch and Basic Pitch contour around each detected note (or the CRNN's embeddings).
- Output: multi-label technique set per note, plus bend height.
- Data: GOAT (techniques from the tabs), IDMT-SMT-Guitar (expression styles), Guitar-TECHS
  techniques, all through tone augmentation; SynthTab (DadaGP synthesized with plugins, includes
  a subset of techniques) for volume.
- Alternative: add technique heads to the T1 CRNN (multi-task), one model instead of two.
- Compute: small CNN, an hour-scale run on one node.
- Measure: technique P/R/F1; keep the rules for any class where the model is worse.

### T4. Guitar tab transformer on full mixes (MuScriptor fine-tune)

The proposal to go beyond the published state of the art: one model that reads the mix and
writes guitar notes **with string and fret**, conditioned on guitar type.
- Why it could win: MuScriptor already handles real mixes and distorted guitar; tab tokens add
  fingering from timbre (the TART stage 3 idea) in the same pass, and adding the string to each
  note token fixes MuScriptor's same-pitch limitation (a unison on two strings becomes two
  different tokens).
- Model: full fine-tunes of all three sizes fit on one Spark. 1.3B parameters with bf16 weights,
  fp32 master copy and AdamW take ~21 GB before activations, against 128 GB of unified memory.
  Plan: small (100M) first to validate the tokens and data, then large (1.3B) with DDP across
  the Sparks for throughput.
- Deployment: large runs on the laptop for inference (~2.6 GB of bf16 weights in 8 GB) but
  slowly; if it is too slow, **distill** it into small or medium on the Sparks (large labels
  SynthTab-scale audio and real songs, small learns from those labels).
- Tokens: keep MT3 note tokens, add `string`, `fret` (and later technique) tokens per note.
- Data:
  - Isolated guitar with strings: GuitarSet, EGDB, GOAT, Guitar-TECHS.
  - Synthetic at scale: SynthTab, or DadaGP tabs rendered through our synth + amp chains;
    [GuitarFlow](https://arxiv.org/pdf/2510.21872) (tab to realistic electric guitar audio) is a
    candidate renderer if weights exist.
  - Mixed over MUSDB/MoisesDB backing, at varied levels and pans.
  - Real songs aligned to GP tabs (0.3), hand-checked ones kept for test.
- Risks: slow autoregressive inference (CPU); 5 s segments make bars inconsistent across
  boundaries (keep our beat/arrange stages for layout); one class for several guitars (keep the
  pan split, or condition on side).
- Gate: only start after T1/T2 baselines exist, so the gain is measurable.
- Measure: Tab F1 and Note F50 on the Mixes and real-song sets, against the best Phase 1
  pipeline.

### T5. Separating two guitars in the same spot of the mix (research, lowest priority)

Status (2026-11-28): lead vs rhythm is done with a community checkpoint (listra92's lead/rhythm
Mel-Band RoFormer, `scripts/install_lead_rhythm.sh`, no stated license: local use only); results
under "Several guitars: lead/rhythm model" below. Still open: two rhythm guitars playing different
parts in the same spot, counting the guitars (fixed rules get the count right in 57% of the 222
MoisesDB songs and add a false solo track to about half of the songs with one guitar; see "How many
guitars" below), acoustic vs electric
(MDX "acoustic/electric guitar" models exist, unmeasured), and a checkpoint with a license that
allows shipping. The plan below now targets those.

Original target: rhythm and lead panned together stayed one track.
- Data: pairs of different labelled performances (EGDB, Guitar-TECHS, GOAT DI) rendered through
  different tones and summed at the same pan, plus MoisesDB guitar sub-stems.
- Model: Banquet-style query separator queried by "rhythm"/"lead" or by tone embedding, or a
  BS-/Mel-RoFormer fine-tuned in MSST from the 6-stem checkpoint. RoFormer training is
  memory-hungry, which the Sparks handle; inference on the laptop needs checking.
- Expected to fail when both guitars share tone and register (doubled parts), which is also when
  merging them is acceptable.

---

## Compute plan (DGX Spark)

What a DGX Spark is good and bad at, for this work:
- **Memory:** 128 GB unified CPU/GPU memory per node, 16x the laptop's GPU. This is the main
  gain: full fine-tunes up to MuScriptor-large, big batches, whole datasets cached in RAM.
- **Bandwidth:** 273 GB/s, about the same as the laptop GPU. Memory-bound work (autoregressive
  decoding, small-batch training) gets little faster per node; compute-bound work (convolutions,
  large-batch transformer training) gains more. The "1 PFLOP" figure is sparse FP4, not the BF16
  used for training.
- **CPU:** ARM64 (Grace). Use NVIDIA's PyTorch containers (NGC) rather than pip wheels; check
  that Demucs, MSST, MuScriptor and `synctoolbox` install there. `render_tones` and the Rust eval
  build for aarch64 as is.
- **Several nodes:** NVIDIA's NCCL playbooks cover 2-4 node clusters over the 200 Gb/s ConnectX-7
  links. Use DDP only for T4-large; everything else runs one independent job per node.

Job layout, assuming N nodes:

| Work | Parallelism | Notes |
|---|---|---|
| Phase 0/1 evaluation matrix | One configuration per node | MuScriptor small/medium/large, separators, CRNN checkpoints all evaluated at once |
| Data generation | Split the song list across nodes | Tone renders of DI recordings and DadaGP tabs, separated stems of synthetic mixes, MuScriptor-large pseudo-labels, tab-to-audio alignment (0.3) |
| T1, T2, T3 | One run per node | Sweeps instead of single runs |
| T4 small | One node | Validate tokens and data |
| T4 large | DDP over all nodes | Only after T4 small beats the Phase 1 baseline |

**Throughput probe** (`scripts/train/probe_throughput.py`, CRNN fine-tune recipe, 4 s crops,
real data loader, 2026-11-24, first Spark `spark-ef6b`):

| Setup | Precision | Clips/s | Peak GPU memory | vs laptop |
|---|---|---|---|---|
| Laptop 4070, batch 4 x accum 2 (`electric_gs_v2` log, 1.0 s/step) | TF32 | ~8 | <8 GB | 1x |
| Spark, batch 4 x accum 2 (same recipe) | TF32 | 12.5 | 4.3 GB | 1.6x |
| Spark, batch 32 | TF32 | 16.9 | 28 GB | 2.1x |
| Spark, batch 32 | bf16 autocast | 26.7 | 15 GB | 3.3x |

- Per node the Spark is 1.6-3.3x the laptop, not more: throughput flattens above batch 8 (TF32
  15.2 clips/s at batch 8, 16.7 at batch 64 with 56 GB). The gain is memory and node count.
- Data loading on the ARM cores is not a bottleneck (synthetic and real batches give the same
  speed).
- bf16 is untested for accuracy: the recipe keeps fp32 because fp16 overflowed in the power
  spectrum. bf16 has fp32's range, but validation F1 must match a TF32 run before adopting it.
- A run like `electric_gs_v2` (8000 steps x 8 clips) takes ~1 h in TF32 or ~40 min in bf16 on
  one Spark, against ~2.2 h on the laptop.
- Not yet measured: MuScriptor training and inference (needs its package and weights on the
  Spark).

Spark setup notes: DNS was broken by Tailscale overwriting `/etc/resolv.conf` with MagicDNS
(100.100.100.100) while the tailnet has no global nameservers. Fixed on `spark-ef6b` with
`sudo tailscale set --accept-dns=false` and `/etc/resolv.conf` linked back to
`../run/systemd/resolve/stub-resolv.conf` (old file kept as `/etc/resolv.conf.tailscale-old`);
the other Sparks likely need the same. Internet downloads measured ~9 MB/s, about the same as
copying from the laptop. The training venv is `~/gva/venv`, built on miniforge's base Python 3.13, which already has
PyTorch 2.13 + CUDA 13.0 for the GB10 (compute capability 12.1). Data is under the same absolute
paths as on the laptop (`~/.cache/gva_test`), so `train.jsonl` and the 16 kHz caches work
unchanged; the raw audio is not copied (only `prepared/`, `prepared_gs/`, `guitar-gaps.pth`).

Data: `~/.cache/gva_test` is ~60 GB today (plus GOAT, DadaGP and SynthTab later). Put it on shared
storage or copy it to each node once; the 16 kHz caches (`cache16k`) avoid decoding audio on the
ARM cores at every epoch.

## Results so far

### Note benchmark, CRNN baselines (2026-11-24)

`scripts/train/bench_notes.py`, mir_eval onset F1 at 50 ms (F50), up to 12 items per group spread
evenly, mean per item; raw model notes, no quantization; band mixes go to the model **without**
separation. Same note-reading rules as `guitar_crnn.rs`. `electric_v1` = GAPS fine-tuned on EGDB
train + Guitar-TECHS P1/P2 with tone renders (no GOAT, no GuitarSet).

| Group | n | GAPS | electric_v1 |
|---|---|---|---|
| EGDB test DI / Marshall / Mesa / Plexi | 12 each | 0.80 / 0.75 / 0.77 / 0.66 | 0.86 / 0.83 / 0.84 / 0.80 |
| EGDB real recordings | 5 | 0.89 | 0.88 |
| GOAT test DI | 7 | 0.82 | 0.84 |
| GOAT test, 5 amp renders (mean) | 7 each | 0.56 | 0.71 |
| Guitar-TECHS P3, DI / mic'd amp | 12 each | 0.82 / 0.81 | 0.78 / 0.78 |
| GuitarSet 03-05 comp / solo | 12 each | 0.87 / 0.91 | 0.84 / 0.91 |
| Mixes, no separation (EGDB Marshall / real / TECHS DI / TECHS amp) | 12 / 5 / 12 / 12 | 0.52 / 0.66 / 0.49 / 0.39 | 0.53 / 0.64 / 0.45 / 0.37 |

- The fine-tune wins on amp tones: +0.15 F50 on GOAT amp renders, which it never saw, and
  octave-low errors halve there (8% to 5% of notes). Offsets improve everywhere
  (F50+offset on GOAT amps 0.33 to 0.52).
- It loses a little on clean recordings outside its training data (GuitarSet comp -0.03,
  Guitar-TECHS P3 -0.03). `electric_gs_v2` adds GuitarSet 00-02 to address the first.
- On full mixes without separation both CRNNs sit at 0.37-0.66, so separation (or MuScriptor)
  is where the large gains are.
- Speed on the Spark GPU: ~29x real time for either CRNN.

### electric_gs_v2 (adds GuitarSet players 00-02 to the training data)

Two runs of the same recipe: the laptop run stopped at step ~4900 (best checkpoint step 4000,
validation 0.8052); the Spark TF32 run (`runs/spark_tf32`, copied back to the laptop) ran all 8000
steps, best checkpoint step 5000, validation 0.8123. Benchmark as above (GuitarSet 03-05 is held
out from both):

| Set | GAPS | electric_v1 | v2 laptop (s4000) | v2 Spark (s5000) |
|---|---|---|---|---|
| EGDB test DI | 0.80 | 0.86 | 0.85 | 0.86 |
| EGDB test amps (Marshall, Mesa, Plexi) | 0.72 | 0.82 | 0.83 | 0.83 |
| EGDB real | 0.89 | 0.88 | 0.89 | 0.90 |
| GOAT DI | 0.82 | 0.84 | 0.84 | 0.84 |
| GOAT amps (5) | 0.56 | 0.71 | 0.71 | 0.71 |
| Guitar-TECHS P3 (DI, amp) | **0.81** | 0.78 | 0.77 | 0.78 |
| GuitarSet comp | 0.87 | 0.84 | 0.88 | **0.89** |
| GuitarSet solo | 0.91 | 0.91 | 0.92 | 0.92 |
| Mixes, no separation (4) | 0.51 | 0.50 | 0.51 | 0.50 |
| F50+offset, GuitarSet comp / solo | 0.28 / 0.56 | 0.47 / 0.60 | 0.42 / 0.59 | **0.59 / 0.76** |

- v2 fixes v1's GuitarSet regression (comp 0.84 to 0.89, above GAPS) and keeps the amp-tone gains.
- The full 8000-step run has much better offsets (GuitarSet solo 0.76 vs 0.59-0.60), which matter
  for note lengths in the tab.
- Still behind GAPS on Guitar-TECHS P3 (-0.03), the only set where the fine-tunes lose.
- EGDB scores of the fine-tunes are slightly optimistic: EGDB DI/Plexi/real is the validation set
  used to pick the checkpoint.
- Candidate for the app's default model: `runs/spark_tf32/model.onnx`. Confirm with the Rust
  final-tab benchmarks (`eval_guitarset`, `GVA_EVAL_TONE`) before switching.

### bf16 vs TF32 training

bf16 autocast (Spark copy of `finetune_crnn.py` only) crashed at step ~1100: predictions outside
[0, 1] (NaN) reached the BCE loss, then a cuDNN error. Up to then it tracked TF32 (0.7793 vs 0.7827
validation at step 1000). Not worth pursuing: the full TF32 run takes ~1 h alone on a Spark
(this one took ~1 h 50 min sharing the GPU with the bf16 run). Use TF32.

### Phase 1 runs: one model per stage and approach (2026-11-24, `spark-ef6b`)

Scripts: `bench_notes.py` (notes), `bench_separation.py` (separators, scored by the transcription
of their stem), `bench_beats.py` (beats), `bench_tab.py` (fingering, modular vs end-to-end tab;
ran the app's Viterbi through `cargo run --release --example fingering`; that example was later
removed, so `bench_tab.py` needs a replacement binary for `--fingering-bin` before it runs again). Up to 12 items per
group, mean per item, mir_eval F50 (onset 50 ms + pitch). Mixes: labelled guitar over MUSDB18
drums/bass/vocals (`make_mixes.py`), 41 mixes.

**Separation** (F50 of the transcription of the guitar stem, mean of the four mix groups):

| Note model | No separation | htdemucs_6s (app today) | BS-RoFormer SW (MSST) |
|---|---|---|---|
| GAPS CRNN | 0.51 | 0.72 | **0.81** |
| v2 CRNN (Spark s5000) | 0.50 | 0.74 | **0.81** |
| Basic Pitch | 0.36 | 0.58 | 0.64 |
| YourMT3+ (guitar classes) | 0.51 | 0.45 | 0.52 |

- BS-RoFormer SW gives +0.07-0.09 F50 over htdemucs_6s for both CRNNs, and the gain is largest on
  the Guitar-TECHS mixes (0.64-0.68 to 0.75-0.81). Speed: 4.8x real time vs 39x for htdemucs_6s on the
  Spark GPU.
- With BS-RoFormer, transcription of separated mixes (0.81) is close to isolated EGDB amp tones
  (0.83 for v2). Separation is no longer the main loss once the better separator is used.
- BS-RoFormer SW's checkpoint has no stated license (community mirror); fine for local,
  non-commercial use, but check before redistributing.

**Note transcription** (F50; offset F1 in brackets where it differs in ranking):

| Set | GAPS | v2 | Basic Pitch | YourMT3+ |
|---|---|---|---|---|
| EGDB test, 4 tones | 0.74 | **0.84** | 0.67 | 0.71 |
| GOAT amp renders (5) | 0.56 | **0.71** | 0.56 | 0.39 |
| Guitar-TECHS P3 | **0.81** | 0.78 | 0.61 | 0.70 (offset **0.54** vs v2 0.39) |
| GuitarSet comp / solo | 0.87 / 0.91 | 0.89 / 0.92 | 0.75 / 0.81 | **0.92 / 0.93** (offset **0.83 / 0.85**) |
| Mixes, no separation | **0.51** | 0.50 | 0.36 | **0.51** |
| Mixes, BS-RoFormer stem | **0.81** | **0.81** | 0.64 | 0.52 |
| Speed on the Spark GPU | 34x | 90x | 167x (CPU ONNX) | 14x |

- YourMT3+ is the best model on clean acoustic guitar and has by far the best note ends, but it
  fails on amplified electric guitar (GOAT amps 0.39) and gains nothing from separation (mix
  0.51, htdemucs_6s stem 0.45, BS-RoFormer stem 0.52), so it cannot use the separator's gain.
- YourMT3+ "any instrument" notes on the Guitar-TECHS sets score higher than its guitar-class
  notes (0.75 vs 0.70): it labels part of the electric guitar as another instrument.
- MuScriptor: see the MuScriptor section below.

**Beats and downbeats** (GuitarSet 03-05, all 180 excerpts, mir_eval):

| Tracker | comp: beat F / CMLt / downbeat F | solo: beat F / CMLt / downbeat F |
|---|---|---|
| Beat This! small0 (app today) | 0.92 / 0.80 / 0.92 | 0.51 / 0.36 / 0.33 |
| Beat This! final0 | **0.97 / 0.92 / 0.94** | **0.55** / 0.35 / **0.36** |
| librosa DP (Ellis 2007) | 0.54 / 0.42 / - | 0.39 / 0.26 / - |

- final0 is a clear gain on accompaniment (beat CMLt 0.80 to 0.92) for 8 MB more weights.
- Every tracker fails on solo lines (beat F about 0.5): single-note solos without accompaniment
  carry little beat information. In a full song the tracker runs on the mix, so this matters
  mainly for solo-guitar recordings.

**Fingering and tablature** (true notes: share on the reference string; audio: Tab F1 = F50
match on the same string):

| Method | EGDB test (DI / amps) | GuitarSet comp | GuitarSet solo | EGDB in mix: raw / BS-RoFormer stem |
|---|---|---|---|---|
| Viterbi (app), true notes: string accuracy | 0.74 | 0.80 | 0.56 | - |
| Lowest fret, true notes: string accuracy | 0.65 | 0.33 | 0.25 | - |
| Modular: v2 + Viterbi, Tab F1 | **0.60 / 0.55** | 0.73 | 0.53 | 0.33 / **0.59** |
| Modular: YourMT3+ + Viterbi, Tab F1 | 0.59 / 0.48 | **0.76** | 0.54 | **0.43** / 0.46 |
| End-to-end: TabCNN, Tab F1 | 0.40 / 0.32 | 0.71 | 0.76 | 0.18 / 0.34 |
| End-to-end: TabCNN-GPFX, Tab F1 | 0.43 / 0.37 | 0.74 | **0.81** | 0.20 / 0.37 |

- On electric guitar and on mixes the modular pipeline wins by a wide margin (EGDB amps 0.55 vs
  0.37; separated mix 0.59 vs 0.37). TabCNN's note detection is the weak part (F50 0.36-0.50 on
  EGDB), not its string choice.
- On GuitarSet solo lines TabCNN beats the modular pipeline (0.81 vs 0.53). The Viterbi puts only
  56% of true solo notes on the human's string, against 80% for comp: it prefers low positions,
  while solos move up the neck. This is the clearest case for a learned or audio-conditioned
  fingering model (T2). Caveat: both TabCNN models were trained on GuitarSet, probably including
  players 03-05, so their GuitarSet numbers may be optimistic.
- Learned symbolic fingering (MIDI-to-Tab, Fretting-Transformer) could not be run: no released
  weights (open-fret has code only). TART: no code found.

**Noise2Fret** (diffusion, ISMIR 2026; CC BY 4.0 weights on Zenodo 23361924), run with its own
code and protocol (GuitarSet player 00 held out, 100 ms windows): pitch F 0.924 / 0.926, Tab F
0.921 / 0.922, without / with the auxiliary losses. Not comparable with the table above: its
test windows are only those that contain a note onset (`drop_empty=True`), so silent passages
cannot produce false notes, and timing is scored per 100 ms window instead of with a 50 ms onset
window. Running it on our sets needs its windowing applied to whole recordings plus an onset
detector to place the events; its event-based follow-up (`Noise2Fret_and_Onsets`, under review)
targets that.

**EGSet12** (Pedroza et al., DAFx 2024, Zenodo 11406378, CC BY 4.0): 12 real solo electric
guitar performances (380 s), Telecaster into a miked Yamaha amp, JAMS labels with strings. The
first real electric recordings with string labels in the benchmark; none of the models trained
on it. All 12 items:

| Method | F50 | Offset F1 | Tab F1 |
|---|---|---|---|
| GAPS CRNN (+ Viterbi for Tab) | **0.89** | 0.41 | 0.57 |
| v2 CRNN (+ Viterbi) | 0.88 | **0.57** | 0.57 |
| MuScriptor large, guitar classes (+ Viterbi) | **0.89** | 0.56 | **0.63** |
| MuScriptor medium / small | 0.88 / 0.85 | 0.53 / 0.53 | - |
| Basic Pitch (+ Viterbi) | 0.76 | 0.56 | 0.40 |
| YourMT3+, guitar classes / any instrument (+ Viterbi) | 0.54 / 0.63 | 0.45 / 0.50 | 0.30 |
| TabCNN / TabCNN-GPFX (end-to-end) | 0.48 / 0.56 | - | 0.31 / 0.40 |
| Viterbi on true notes: string accuracy | - | - | 0.69 (lowest fret: 0.43) |

- On this clean-amp electric set GAPS, v2 and MuScriptor large tie on onsets (0.88-0.89); v2 and
  MuScriptor have the better note ends.
- MuScriptor large's notes give the best tablature (0.63 Tab F1 with the same Viterbi): fewer
  stray notes inside chords, so the fingering stage gets cleaner chord shapes.
- TabCNN-GPFX reports 0.585 frame-level tab F1 on EGSet12 in its paper; at note level here it
  reaches 0.40 Tab F1, well below the modular pipeline.
- YourMT3+ labels much of this guitar as other instruments (any-instrument F50 0.63 vs 0.54).

**Not run, and why**: TART (no public code), MIDI-to-Tab and
Fretting-Transformer (no weights), FretNet (code, no weights), Banquet (weights on Zenodo; next
separator to try), All-In-One beats (needs NATTEN on ARM).

**What changes in the plan** (item 1 done and item 3 started on 2026-11-25, see below):
1. Switch the app's separator to BS-RoFormer (or another band-split model) and Beat This! to
   final0. Both are drop-in changes with measured gains.
2. Separation-aware CRNN training (T1) is now lower priority: with BS-RoFormer, stems cost only
   ~0.02 F50 against isolated guitar.
3. Fingering (T2) becomes the priority: the Viterbi is the weakest stage on solo lines.
4. YourMT3+'s note ends suggest using it (or MuScriptor) for durations on clean guitar, but not
   for amplified electric guitar.

### MuScriptor

Access granted 2026-11-24; all three sizes run on the Spark (`~/gva/run_muscriptor.sh`). F50,
conditioned on the guitar classes (plus bass, drums and voice on the mixes), guitar-class notes:

| Set | v2 CRNN | MS small | MS medium | MS large | MS large, no conditioning |
|---|---|---|---|---|---|
| EGDB test, 4 tones | **0.84** | 0.73 | 0.74 | 0.76 | 0.76 |
| EGSet12 (real, miked amp) | 0.88 | 0.85 | 0.88 | **0.89** | - |
| GOAT amp renders (5) | 0.71 | 0.66 | 0.76 | **0.77** | **0.77** |
| Guitar-TECHS P3 | **0.78** | 0.66 | 0.73 | 0.71 | 0.69 |
| GuitarSet comp / solo | **0.89 / 0.92** | 0.77 / 0.86 | 0.77 / 0.89 | 0.77 / 0.86 | 0.79 / 0.87 |
| Mixes: raw / htdemucs_6s / BS-RoFormer | 0.50 / 0.74 / **0.81** | 0.36 / 0.61 / 0.71 | 0.45 / 0.63 / 0.74 | 0.44 / 0.64 / 0.75 | 0.36 / 0.57 / 0.73 |
| Speed on the GB10 (x real time) | 89 | 6.4 | 4.0 | 1.3 | 1.3 |

- MuScriptor large is the best model on amplified guitar it did not see (GOAT amps 0.77, offset F1
  0.68, octave-low errors 2.1% vs 8.0% for GAPS) and gives the best tablature on EGSet12 (Tab F1
  0.63 with the app's Viterbi, vs 0.57 for the CRNNs at the same F50).
- It is worse than the CRNNs on our band mixes, raw or separated. The mixes put a guitar part
  over an unrelated song (different key and tempo), which may penalise a model that uses musical
  context; a real-song benchmark (0.3) is needed to settle this.
- Instrument conditioning helps on mixes (raw 0.36 to 0.44), not on solo guitar.
- At 1.3x real time on the GPU, large is too slow for the app's CPU path; medium (4x) is close
  to large on electric guitar.

### In the app: BS-RoFormer, final0, electric CRNN option (2026-11-25, laptop RTX 4070 8 GB)

- BS-RoFormer SW is the default separator when installed (`scripts/install_bs_roformer.sh`, MSST
  1523206, torch 2.13 cu126). On a 261 s song: separation 34 s on the GPU (Demucs 10 s), about
  3.5 GB of VRAM and 3.7 GB of RAM in the runner, fp16 autocast from the MSST config, default chunk
  size. With the GPU full it falls back to the CPU at about 5.4x real time.
- Beat This! final0 replaces small0 when installed. `eval_guitarset` players 03-05 (60 excerpts,
  clean, GAPS): tempo right 51 vs 49 of 60, bar lines aligned 41 vs 35 (solo 11 vs 6, comp 30 vs
  29). Beat stage on 261 s: 13.5 s vs 8.3 s.
- electric_gs_v2 (`spark_tf32`) against GAPS, `eval_guitarset` players 03-05, final-tab F1 median /
  raw F1 / octave errors:

  | Tone | GAPS | electric |
  |---|---|---|
  | Clean | 0.84 / 0.89 / 1.2% | **0.86 / 0.90 / 0.8%** |
  | Blues Crunch | 0.76 / 0.81 / 1.5% | **0.81 / 0.85 / 1.0%** |
  | Metal High Gain | 0.43 / 0.49 / 4.5% | **0.69 / 0.75 / 2.3%** |

  It is a user option (local file `guitar_electric_crnn.onnx`), not the default, because of the
  EGDB license.

### Learned fingering (T2, step 1: encoder tagger, 2026-11-25)

`scripts/train/fingering/`. A 4-layer Transformer tagger (0.57 M parameters; per note: the fret on
each string, timing, chord and interval features) predicts the string, then a decoder places each
chord on distinct strings, adds a stretch cost and runs a hand-position Viterbi. Trained on
GuitarSet 00-02, EGDB train and Guitar-TECHS P1/P2 ("ship", 70k notes), plus GOAT train at 0.1
weight for "full". Settings were chosen with GuitarSet player 02 held out. String accuracy on true
notes, all test items, mean of 3 seeds:

| Method | GuitarSet comp | GuitarSet solo | EGDB test | EGSet12 | GOAT test |
|---|---|---|---|---|---|
| Viterbi (app) | 0.807 | 0.549 | 0.677 | 0.688 | 0.648 |
| Tagger, ship | **0.853** | **0.616** | **0.806** | 0.698 | 0.667 |
| Tagger, full (GOAT, non-commercial) | 0.845 | 0.613 | 0.783 | **0.722** | **0.674** |

- With v2 CRNN notes, Tab F1 goes from 0.53-0.60 to 0.64-0.68 on the EGDB tones, from 0.53 to 0.63
  on GuitarSet solo, from 0.59 / 0.54 to 0.65 / 0.64 on the BS-RoFormer / htdemucs stems, and from
  0.27 to 0.32 on the GOAT amps. It is even on EGSet12 (0.56) and lower on the 12 cached GuitarSet
  comp items (0.68 vs 0.73), where its true-note accuracy is also lower.
- Chords stay playable (< 0.5% impossible stretches, except 6.5% on EGSet12).
- Transposing the training passages (frets shifted by k) hurts: solo 0.43. Positions depend on the
  key.
- Near-perfect on training players (0.95+), 0.57-0.69 on new ones: too few players is now the
  limit, not model size (3.3 M parameters did no better).
- The ONNX (2.3 MB, standard ops) runs in tract 0.23 with a dynamic note count, ~6-10 ms per
  128-note window on the CPU. Checkpoints: `~/.cache/gva_test/runs/fingering_runs/`.
- In the app (`transcribe/fingering_net.rs`, ship_s3 as `fingering_tagger.onnx`): the Rust port
  puts 99.94% of 41,293 true test notes on the same string as the Python model (checked once,
  with `guitar_core/examples/fingering.rs --learned`, since removed: there is no in-repo parity
  check now) (string accuracy
  0.844 / 0.621 / 0.805 / 0.698 / 0.658 on comp / solo / EGDB / EGSet12 / GOAT). It needs each
  note's own onset: giving every chord note the chord's onset costs 0.02 on comp and EGDB.
  `eval_guitarset` players 03-05, final-tab string/fret median, Viterbi -> tagger: GAPS clean 68% ->
  78%; electric clean 72% -> 75%, Blues Crunch 72% -> 75%, Metal High Gain 67% -> 76% (note F1
  unchanged). A 4.4-minute song takes the same 70 s and ~2.4 GB.

### Real mixes: MoisesDB (2026-11-25, `spark-ef6b`)

`prepare_moisesdb.py` cuts, from each of the 222 MoisesDB songs with guitar, the 60 s with the most
guitar, as the full mix and as the sum of its guitar tracks (113 songs with distorted guitar, 66
clean electric, 43 acoustic only). There are no note labels, so `bench_moisesdb.py` scores a model's
notes on the mix or on a separator's guitar stem against notes from the isolated guitars: either
the same model's (`self`: what the mix costs that model) or notes on which several models agree
(`consensus`). F50, mean per song:

All 222 songs, CRNNs (consensus = v2 & GAPS on the isolated guitars; `self` in brackets):

| Input | GAPS | v2 |
|---|---|---|
| Raw mix | 0.42 (0.45) | 0.41 (0.45) |
| htdemucs_6s guitar stem | 0.58 (0.63) | 0.58 (0.65) |
| BS-RoFormer SW guitar stem | **0.71 (0.76)** | **0.70 (0.78)** |

The 24 songs MuScriptor-large ran on (8 per guitar kind; consensus = v2 & MuScriptor-large):

| Model | Isolated guitars | Raw mix | BS-RoFormer stem | Mix, `self` | Stem, `self` |
|---|---|---|---|---|---|
| GAPS CRNN | 0.68 | 0.40 | 0.64 | 0.45 | 0.72 |
| v2 CRNN | 0.85 | 0.41 | **0.71** | 0.43 | 0.76 |
| MuScriptor large | 0.71 | 0.42 | 0.64 | **0.54** | 0.74 |

- Separation decides on real songs: BS-RoFormer's stem beats the raw mix by ~0.3 F50 for every
  model and htdemucs_6s by ~0.12 (0.07 on our synthetic mixes). This confirms the switch to
  BS-RoFormer.
- MuScriptor's mix training doesn't make up for separation: on the raw mix it loses less than
  the CRNNs (`self` 0.54 vs 0.43-0.45) but still scores 0.42, against 0.71 for v2 on the
  BS-RoFormer stem. On the stem it is no better than the CRNNs. This settles the question the
  synthetic mixes left open: keep separator + CRNN, and MuScriptor is not worth its 1.3x
  real-time cost on mixes.
- Distorted guitar is where real songs lose most: v2 on the BS-RoFormer stem 0.56 (distorted),
  0.75 (clean), 0.83 (acoustic) on the 24 songs. Separation-aware training (T1) should target
  it, with MoisesDB itself as the data: pseudo-labels from the isolated guitars, training input
  from the separated stem.
- Model rankings on the isolated guitars follow the reference (each model scores best against a
  consensus that includes it: v2 0.71 vs GAPS 0.75 when GAPS is in the reference too), so this
  benchmark ranks separators and mix robustness, not note accuracy. The labelled sets
  (EGSet12, GOAT, EGDB) still rank the note models.
- Cost: BS-RoFormer ~5.5x real time on the GB10. MuScriptor large ran at 0.2-0.7x real time on
  these dense mixes (decoding time grows with note count: 1,000-2,000 notes per minute when
  bass and voice are transcribed too); medium was stopped after 80 of 180 items.
- Reports: `~/.cache/gva_test/bench_moises/report*.{md,json}`; notes cache on the Spark in
  `~/gva/bench_moises`.

### T1 on MoisesDB pseudo-labels (2026-11-26, `spark-ef6b`)

`pseudo_label_moisesdb.py` splits the 222 songs by guitar kind into train 150 / val 17 / test 55
(the 24 MuScriptor songs always in test) and writes training items whose audio is the
BS-RoFormer stem, the htdemucs_6s stem or the isolated guitars of a 60 s window, with the notes
the v2 CRNN transcribed from the isolated guitars as labels (no velocity). `finetune_crnn.py
--extra-train/--extra-weight/--extra-val` mixes them into the usual training data and picks the
checkpoint by the mean of the EGDB and MoisesDB-val onset F1. Two runs from v2 (`spark_tf32`),
4000 steps, lr 5e-5, 30% (`moises_w03`) and 50% (`moises_w05`) of the crops from MoisesDB, ~1.7 h
each with both on the GPU.

| Set (F50) | v2 | w03 | w05 |
|---|---|---|---|
| MoisesDB test, BS-RoFormer stem vs teacher on isolated guitars (55 songs) | 0.761 | 0.764 | 0.766 |
| same, distorted songs only (28) | 0.701 | 0.709 | 0.710 |
| MoisesDB test, raw mix | 0.438 | 0.461 | 0.459 |
| 24 MuScriptor songs, BS-RoFormer stem, consensus v2 & MuScriptor-large | 0.711 | 0.710 | 0.716 |
| EGDB Marshall / Mesa / Plexi | 0.834 / 0.845 / 0.804 | 0.847 / 0.846 / 0.817 | 0.857 / 0.857 / 0.827 |
| Synthetic mix, BS-RoFormer stem, EGDB Marshall | 0.823 | 0.836 | 0.843 |
| GOAT amps (mean of 5) | 0.714 | 0.716 | 0.714 |
| EGSet12 | 0.880 | 0.885 | 0.884 |
| GuitarSet comp / solo | 0.886 / 0.921 | 0.888 / 0.921 | 0.884 / 0.920 |
| Guitar-TECHS P3 mic'd amp, BS-RoFormer stem | 0.748 | 0.748 | 0.747 |
| F50+offset, EGSet12 / GuitarSet comp | 0.566 / 0.586 | 0.573 / 0.583 | 0.502 / 0.522 |
| F50+offset, GOAT amps (mean) | 0.517 | 0.498 | 0.475 |

- Onsets gain little: +0.01-0.02 on the EGDB amp tones and separated EGDB mixes, +0.009 on
  distorted MoisesDB songs, nothing on GOAT, GuitarSet or Guitar-TECHS.
- Note ends get worse, the more MoisesDB crops the run sees (w05: -0.04 to -0.06 F50+offset on
  EGSet12, GuitarSet and GOAT). The teacher's offsets on dense, multi-guitar stems are poor
  labels.
- Not worth switching: v2 stays the electric option. A labels-from-self teacher mostly teaches
  the student what it already does; the separator is not where the remaining loss is.
- If T1 is retried: onset-only loss on the pseudo-labelled crops (mask frame and offset), whole
  songs instead of 60 s (4x the data), and a better teacher on distorted guitar (notes where v2
  and MuScriptor-large agree, at the cost of recall).

### Several guitars: lead/rhythm model (2026-11-28)

A second separation stage (`separation::LeadRhythm`, `split_lead`) runs listra92's lead/rhythm
guitar Mel-Band RoFormer on the separator's guitar stem; the rhythm stem is the guitar stem minus
the lead stem. `transcribe_guitars` makes the rhythm stem one part and adds the lead stem as
"Guitarra solo (IA)" when it has `MIN_LEAD_SHARE` (3%) of the guitar power, `MIN_LEAD_NOTES` (20)
notes starting in 0.5 s windows where it is within `LEAD_GATE_DB` (12 dB) of the rhythm stem, and
its notes don't agree with the rhythm part (note F1 < 0.5). The pan split is the fallback without
the model (or with `GVA_LEAD_RHYTHM=0`).

Per-note timbre features first (pan, harmonics, inharmonic floor, decay on the mixed stem): an
unsupervised GMM could not tell MoisesDB's guitars apart (below the majority guess), which is why
this is a model.

`eval_guitar_split` (MoisesDB songs with 2+ guitars at >= 15% of the guitar energy, 111 songs;
each isolated guitar transcribed as its reference, one-to-one assignment of guitars to tracks)
on the held-out half of the songs, Python mirror of the guitar stage:

| Guitar parts from | F1 per guitar | Right number of tracks |
|---|---|---|
| Pan split alone | 0.337 | 35% |
| Lead/rhythm model, rhythm stem as one part (default) | 0.417 | **69%** |
| Lead/rhythm model + rhythm stem pan split | **0.426** | 48% |

- The model is the gain: +0.08 F1 per guitar and twice as many songs with the right track count.
- Pan-splitting the rhythm stem adds a wrong extra track to a third of the songs for +0.009 F1.
  It was an opt-in ("Split doubled parts", removed 2026-11-29); the app never does it now.
- The vocals always go through aufr33/viperx's karaoke Mel-Band RoFormer when it is installed
  (`scripts/install_lead_backing_vocals.sh`, local use only): Voz 1 (lead) and Voz 2 (backing,
  kept at 6% of the vocal power); its target is the lead vocal (0.95 correlation with the vocal
  stem on So Far Away's mix).
- "So Far Away" against an aligned 6-guitar reference tab: solo F1 0.09 -> 0.40, all guitars
  0.32 -> 0.56.
- `eval_guitar_pairs` now runs the model when it is installed and has a both-centred layout; its
  recorded numbers (10/11 and 11/11 tracks, lead F1 0.85 / 0.88) are with the pan split only.
- Still open: two rhythm guitars playing different parts in the same spot (see T5).

### How many guitars and voices (2026-11-29, laptop)
Python mirror of the guitar stage on all 222 MoisesDB windows (scripts and data in
`~/.cache/gva_test/split_work/auto/`): 111 with one guitar part, 91 with two, 20 with three
(double-tracked guitars counted as one). Right number of guitar tracks:

| Guitar tracks from | 1 part | 2 parts | 3 parts | All |
| --- | --- | --- | --- | --- |
| Rhythm stem only | **99%** | 0% | 0% | 50% |
| Rhythm stem + gated lead stem (app) | 45% | **85%** | 0% | **57%** |
| Rhythm stem pan-split + lead stem (removed) | 20% | 45% | **50%** | 33% |

- No signal tried tells when to pan-split the rhythm stem (pan-part pairs: note agreement, onset
  and spectral correlation, AUC 0.56-0.72 for "same guitar"; thresholds on share 0.12-0.3 and
  agreement 0.1-0.5 stay below the app's choice).
- No signal tells a real solo from one guitarist's fills split off by the lead/rhythm model: lead
  share is the same with one guitar or several (0.205 / 0.211), best single feature AUC 0.61,
  logistic regression and gradient boosting over 24 stem and note features don't beat the fixed
  rule, nor do other lead-gate thresholds on held-out halves. Needs a model trained to count guitars.
- Backing vocals (218 windows with vocals; truth = background tracks >= 10% of the isolated vocal
  power, 90 songs): the share of the vocal power left after the karaoke model's lead vocal has AUC
  0.85; threshold 0.06 picked on each half gets 83% / 82% of the other half right (0.03: 77-78%,
  never splitting: 59%); on all songs 34 false backing tracks and 5 missed. Sultans of Swing: 0.047.

### Real songs with aligned tabs (2026-11-29, first run)

Data (`~/gva_real`, personal research use, never committed): 50 well-known songs (distorted,
clean, acoustic); up to 3 Guitar Pro tabs each from gprotab.net (its download disclaimer allows
private study and research), 120 files for 46 songs; studio recordings from YouTube Music
(official audio, not the video). `align_tabs.py`: 91 of 121 pairs accepted; the best version per
song (lowest `cost_ratio`) gives 45 songs (19 distorted, 15 clean, 11 acoustic). Not hand-checked.

Check of the tabs against the recordings (BS-RoFormer stem, F50 of the tab's notes against each
model's notes; the tab shifted by 0.5 s as a wrong-alignment baseline):

| Kind | tab vs GAPS | tab shifted | GAPS vs v2 | onset-only F |
|---|---|---|---|---|
| acoustic (11) | 0.39 | 0.12 | 0.70 | 0.64 |
| clean (15) | 0.41 | 0.15 | 0.65 | 0.65 |
| distorted (19) | 0.28 | 0.10 | 0.43 | 0.53 |

Alignment is real for almost every song (0.35 -> 0.12 when shifted). Highway to Hell (0.03) and
Walk (0.05) fail even on rhythm: drop them. Creep, Every Breath You Take, Paranoid, Purple Haze,
Smells Like Teen Spirit and The Boxer sit at 0.09-0.17: suspect. MuScriptor large on the 45
stems (an independent model, as for RWC-P) is running to tell tab errors from model errors.

The app end to end (`transcribe` CLI at 7734deb, GAPS + learned fingering, `--no-others`;
`scripts/train/score_real_tabs.py`, all guitar tracks pooled on both sides):

| Kind | note F50 | Tab F1 | string acc. (matched notes) | precision | recall |
|---|---|---|---|---|---|
| acoustic (11) | 0.42 | 0.26 | 0.60 | 0.45 | 0.43 |
| clean (15) | 0.43 | 0.27 | 0.59 | 0.46 | 0.42 |
| distorted (19) | 0.31 | 0.16 | 0.50 | 0.43 | 0.26 |
| all (45) | 0.37 | 0.22 | 0.55 | 0.45 | 0.35 |

- The first measurement of the actual use case. Far below the solo-guitar sets (final-tab F1
  0.84-0.86 on GuitarSet, string/fret 78%). Even allowing for tab errors (tab vs GAPS on the raw
  stem is 0.35, close to the app's 0.37), notes are the larger loss and strings halve what is left.
- Distorted guitar loses most on recall (0.26): notes missing, not wrong notes.
- String accuracy on matched notes is 0.55, against 0.62-0.85 for the tagger on true notes of
  solo sets. Two causes seen so far: positions (Paranoid's riff is on the low E at fret 12 in the
  tab, on the D string at fret 2 in the app: 347 of its matched notes), and tuning guesses (the
  app wrote Drop D for Paranoid and Sunshine of Your Love, both in E standard).
- Label gaps: some GP3-5 tabs have guitar tracks named in Cyrillic (cp1251 read as Latin-1) that
  `gp_tabs` classes as "other", so those notes are missing from `all_guitars.txt` (Paranoid has two).

`~/gva_real/app_head_scores.json` has the per-song scores.

### Separator comparison (2026-11-30, `spark-ef6b`)

Question: is there a better guitar separator than BS-RoFormer SW before more work goes into the
tab stages? Candidates: the downloadable checkpoints from MVSep's guitar leaderboard (30 hidden
songs, SDR; [leaderboard](https://mvsep.com/quality_checker/leaderboard/guitar), read
2026-11-30), plus SW's inference options. Scripts: `bench_separation.py` (any MSST checkpoint,
`--overlap`, `--tta`, `--ensemble`, `--songs`; settings saved per run), `bench_sep_signal.py`
(new: SDR, SI-SDR, MVSep's bleedless/fullness, with MSST's own metric code, paired bootstrap
95% intervals and Wilcoxon tests against SW), `bench_notes.py` + `bench_moisesdb.py` (note F50).
Same 55 held-out MoisesDB songs (`test_songs.txt`, 60 s windows) for every row; the reference is
the sum of the isolated guitar tracks, which the mix contains exactly. SDR is the SDX23/MVSep
whole-window SDR, so its scale matches the leaderboard (not museval's cSDR).

| Separator | MVSep guitar SDR | MoisesDB SDR | vs SW (95% CI) | bleedless | F50 GAPS | F50 v2 | Speed (GB10) |
|---|---|---|---|---|---|---|---|
| Isolated guitars (ceiling) | - | - | - | - | 0.825 | 0.771 | - |
| BS-RoFormer SW (app) | 9.01 | **7.86** | - | 29.0 | **0.695** | 0.668 | 5.7x RT |
| SW, overlap 4 | 9.09 (MLX port; O2: 8.97) | **7.95** | +0.09 [+0.07, +0.13] | 30.1 | **0.695** | **0.674** | 2.6x RT |
| SW, TTA x3 | 9.12 (with O4) | 7.89 | +0.04 [+0.02, +0.05] | 30.1 | **0.695** | 0.668 | 1.9x RT |
| bs_gtr_xlancer | 8.60 | 7.86 | identical output to SW | 29.0 | 0.695 | 0.668 | 5.9x RT |
| SW + mega53 ensemble (avg) | - | 7.92 | +0.07 [-0.09, +0.25] | 27.9 | 0.689 | 0.672 | sum of both |
| MVSep Mega 53-stem, guitar | 8.25 | 7.48 | -0.37 [-0.69, -0.01] | 27.7 | 0.680 | 0.665 | 5.4x RT |
| becruily Mel-RoFormer guitar | 5.05-5.63 | 4.42 | -3.44 [-3.94, -2.95] | 20.3 | 0.586 | 0.565 | 14x RT |
| `htdemucs_6s` | 5.25 | 4.45 | -3.41 [-4.01, -2.83] | 17.4 | 0.559 | 0.555 | 41x RT |
| Raw mix | - | - | - | - | 0.411 | 0.397 | - |

F50: mean per song against the consensus of v2 and GAPS on the isolated guitars. On all 222 songs:
SW 8.59 dB, `htdemucs_6s` 4.96 dB (-3.63 [-3.88, -3.38]).

- SW stays. No downloadable checkpoint beats it; the entries above it on MVSep are SW itself
  under other inference settings or ports, or closed models (MLSLABS, +0.06 dB). The leaderboard
  ranks the candidates in the same order as MoisesDB SDR and note F50, which also argues against
  a large MoisesDB-training advantage for any of them (SW scores lower on MoisesDB than on
  MVSep's hidden set).
- `bs_gtr_xlancer` gives bit-identical audio to SW's guitar stem: it is SW's guitar output alone,
  not a separate model. Its ensemble with SW is SW.
- Inference settings barely matter for notes: overlap 4 gains 0.09 dB and +0.006 F50 (v2; GAPS
  unchanged) at 2.2x the time; TTA gains 0.04 dB and no F50. Not worth changing the app.
- What separation still costs: 0.13 F50 (GAPS 0.695 on the SW stem against 0.825 on the isolated
  guitars), 0.17 on distorted guitar (0.60 against 0.77), 0.07 on acoustic. Beating that needs a
  trained model (fine-tuning SW's guitar output), not another download.
- SDR, bleedless and note F50 agree on the ranking here; fullness does not (it rates `htdemucs_6s`
  close to SW). Listening tests on MUSDB18 (Jaffe & Burgoyne 2025, arXiv 2507.06917) found no
  single metric that tracks perception for every stem, and none covered guitar, so note F50 stays
  the deciding metric and SDR the diagnostic.
- Caveats: the training data of these community checkpoints is unknown, MoisesDB may be in it;
  55 songs; some MoisesDB guitar tracks carry bleed; the F50 reference comes from two CRNNs, the
  same for every separator.
- Reports on the Spark: `~/gva/bench_sep/signal{,_test}/report.md`, `~/gva/bench_sep/notes_test.md`;
  run scripts `~/gva/run_sep_candidates.sh`, `run_sep_scores.sh`, `run_sep_ens.sh`; checkpoints in
  `~/gva/models/sep_candidates/` (noblebarkrr/mvsepless_resources at e3963f3,
  noblebarkrr/BS-Roformer-MVSep-Mega-53-stems at 0677941; no stated licenses, local use only).

### RWC-P real songs, first run (2026-11-27, `spark-ef6b`)

`~/gva/run_rwc.sh`: BS-RoFormer SW stems of all 89 songs with guitar (`bench_separation.py`), then
`bench_notes.py` with GAPS (v2 stopped after 10 items). Labels from `prepare_rwc.py`; F50 mean
per song, notes cached in `~/gva/bench_rwc/notes/`.

| Kind (songs) | GAPS, mix | GAPS, BS-RoFormer stem | F50+offset, stem | octave low, stem |
|---|---|---|---|---|
| acoustic (27) | 0.34 | 0.46 | 0.19 | 0.08 |
| clean (34) | 0.21 | 0.32 | 0.08 | 0.04 |
| distorted (28) | 0.23 | 0.28 | 0.08 | 0.07 |

Far below MoisesDB (0.71 on stems against model notes from the isolated guitars) and labelled solo
guitar (0.88-0.92). Diagnosis (`~/gva/rwc_diag*.py`, stem results):
- Not timing: F at 200 ms 0.42 vs 0.35 at 50 ms; best global shift -20 ms (+0.02); best shift
  per 20 s window has a 47 ms SD.
- Not mainly octaves: pitch-class F 0.40.
- Rhythm agrees, pitches don't: onset-only F (chords merged) 0.75 / 0.62 / 0.59 (acoustic /
  clean / distorted); recall of isolated single notes 0.49 / 0.33 / 0.41, of chord notes
  0.42 / 0.26 / 0.24.
- Separation is part of it: 31% of reference notes (47% on clean songs) start where the stem is
  > 20 dB below the mix; recall there 0.22-0.34, but only 0.28-0.40 where the stem is loud, and
  the raw mix does no better.
- Labels or pipeline? `~/gva/run_rwc2.sh`: MuScriptor large on 4 stems per kind, v2 on all items;
  `~/gva/rwc_ms.py` compares them. On those 12 songs, F50 against the labels: MuScriptor 0.40, GAPS
  0.38, v2 0.37; between models: MuScriptor-GAPS 0.61, MuScriptor-v2 0.58, GAPS-v2 0.75. On P002 and
  P042 the models agree at 0.67-0.90 and score 0.18-0.25 against the labels. The RWC-P guitar MIDI
  follows the recording's rhythm but not its notes: keep RWC-P for rhythm and coarse model
  rankings, not as the real-song note reference. That is the job of the aligned-tab set (0.3).

## Order of work

Two tracks can run at once now: evaluation and data generation on the Sparks, benchmark code and
the real-song set on the laptop.

1. Phase 0.1 metrics and the matrix runner (unblocks everything). In parallel: Spark setup and
   throughput probe.
2. Phase 1.2 MuScriptor (all sizes) and 1.4 techniques on the matrix, on the Sparks. MuScriptor
   on real mixes: done (MoisesDB), it doesn't replace separator + CRNN.
3. Phase 0.3 real-song set: aligner done; collect and hand-check song + tab pairs.
4. Data generation on the Sparks: tone renders, separated mixes, DadaGP renders, pseudo-labels.
5. T1 sweep with separation-aware data (MoisesDB pseudo-labels tried: +0.01 onsets, worse
   offsets, not adopted); Phase 1.1 separators and 1.5 fingering candidates.
6. T2: tagger integrated; request DadaGP, then audio conditioning. T3 in parallel.
7. T4 small, then T4 large if small wins. With the Sparks this no longer waits on a rented GPU,
   so it moves up from "only if needed" to the main bet for full mixes.
8. T5: lead vs rhythm done with a community checkpoint (2026-11-28); two rhythm guitars in the
   same spot only if multi-guitar songs remain the main error source.

## Licenses (non-commercial use)

| Resource | License / terms | Note |
|---|---|---|
| MuScriptor weights | CC-BY-NC | Attribution required; fine-tuned weights inherit NC |
| GOAT | Non-commercial | Training allowed for this app |
| MUSDB18 | Non-commercial research | Backing for mixes |
| MoisesDB | Check terms before use | Guitar sub-stems |
| DadaGP | Research access on request | Fingering pre-training |
| IDMT-SMT-Guitar | CC BY-NC-ND | Test only (no derivatives) |
| GuitarSet, Guitar-TECHS | CC BY 4.0 | |
| GAPS weights, Beat This!, Demucs | MIT | |
| BS-RoFormer SW checkpoint | Unclear (mirror of a deleted account) | Use locally only |
| Lead/rhythm guitar Mel-Band RoFormer (listra92), karaoke Mel-Band RoFormer (aufr33, viperx) | None stated (noblebarkrr/mvsepless_resources) | Use locally only, never bundle |
| RWC 2.0 audio and aligned MIDI | CC BY-NC 4.0 | Real-song note benchmark |
| MulTTiPop | CC BY 4.0; authors ask for evaluation only and only the labelled audio segments | Audio on YouTube |
| YouTube audio | YouTube ToS forbid downloading | Unchanged from `ROADMAP.md`: personal use only |
| TONE3000 captures | API terms: no bulk download or caching of the catalog | Use only captures the user downloaded for playing |

## Sources

- DGX Spark: [NVIDIA, performance overview](https://developer.nvidia.com/blog/how-nvidia-dgx-sparks-performance-enables-intensive-ai-tasks/)
  (128 GB unified memory, 273 GB/s, 1 PFLOP FP4);
  [NCCL multi-node playbook](https://github.com/NVIDIA/dgx-spark-playbooks/blob/main/nvidia/nccl/README.md).

- MuScriptor: Rouard et al., 2026, [arXiv 2607.08168](https://arxiv.org/abs/2607.08168).
- YourMT3+: Chang et al., MLSP 2024, [arXiv 2407.04822](https://arxiv.org/abs/2407.04822).
- MT3: Gardner et al., ICLR 2022, [arXiv 2111.03017](https://arxiv.org/abs/2111.03017).
- TART: Gupta et al., ISMIR 2026, [arXiv 2609.11904](https://arxiv.org/abs/2609.11904).
- Noise2Fret: ISMIR 2026, [arXiv 2608.30854](https://arxiv.org/abs/2608.30854).
- MIDI-to-Tab: Edwards et al., ISMIR 2024, [arXiv 2408.05024](https://arxiv.org/abs/2408.05024).
- Fretting-Transformer: 2025, [arXiv 2506.14223](https://arxiv.org/abs/2506.14223).
- Note-event tokenization for MIDI-to-tab: 2026, [arXiv 2607.26440](https://arxiv.org/abs/2607.26440).
- SynthTab: Zang et al., ICASSP 2024, [arXiv 2309.09085](https://arxiv.org/abs/2309.09085).
- GOAT: Loth et al., ISMIR 2025, [arXiv 2509.22655](https://arxiv.org/abs/2509.22655).
- EGDB-PG / TIT: Chen et al., 2025, [arXiv 2504.07406](https://arxiv.org/abs/2504.07406).
- Real tones for GTT robustness: Pedroza et al., 2024, [arXiv 2405.14679](https://arxiv.org/abs/2405.14679).
- EG-VAE tone transfer and removal: 2026, [arXiv 2608.05513](https://arxiv.org/abs/2608.05513).
- GuitarFlow: CMMR 2025, [arXiv 2510.21872](https://arxiv.org/abs/2510.21872).
- Banquet: Watcharasupat & Lerch, ISMIR 2024, [arXiv 2406.18747](https://arxiv.org/abs/2406.18747).
- MoisesDB: Pereira et al., ISMIR 2023, [arXiv 2307.15913](https://arxiv.org/abs/2307.15913).
- RWC Music Database: Goto et al., ISMIR 2002; RWC 2.0 and the aligned annotations: Balke et al.,
  TISMIR 2026, [doi 10.5334/tismir.326](https://doi.org/10.5334/tismir.326).
- MulTTiPop: Pruyne et al., 2026, [arXiv 2607.08756](https://arxiv.org/abs/2607.08756),
  [dataset](https://huggingface.co/datasets/gclef-cmu/multtipop).
- MSST: 2026, [arXiv 2607.23395](https://arxiv.org/abs/2607.23395).
- Beat This!: Foscarin et al., ISMIR 2024, [arXiv 2407.21658](https://arxiv.org/abs/2407.21658);
  AlignBeat [arXiv 2510.14391](https://arxiv.org/abs/2510.14391);
  Explore This! [arXiv 2610.14817](https://arxiv.org/abs/2610.14817);
  SMC blind spot [arXiv 2605.12287](https://arxiv.org/abs/2605.12287).
