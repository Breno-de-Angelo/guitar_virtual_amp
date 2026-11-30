# Bass, drums and microphone practice — `agent/bassdrums`

Local branch based on `319ac4c`; no push, external models, new dependencies or committed media.

## What to try

Open a tab, choose the track in **Show**, enable **Practice** and start playback. The card is directly under the transport, above the tracks mixer. Options are also in **Settings → Latency and analysis → Practice input**. They are saved independently; an existing user's latency, strictness and tolerance are preserved.

- Bass: **Check bass octaves** is on by default for non-percussion GM programs 32–39 (including bass inferred by the existing importer). It checks the written register as well as pitch class. Turn it off for the previous guitar matcher. Other pitched tracks still use the original matcher.
- Drums: **Judge drum hits** is on by default for percussion tracks. Play a pad into the audio input, tap near the mic, press **J**, or touch **Tap hit**. Read the next kit group, latest hit in early/late milliseconds, recent kick/snare/hi-hat/other lanes, and the colored marks on the score. One attack can play simultaneous lanes, not two different beats. Lanes are what the GP score asks for; a mono mic is *not* being used to identify a drum by timbre. A missed hit says “Miss” instead of relying on color. The track is silenced in the synth unless you choose to hear it. Turning drum judging off releases the practice mute.
- Speakers + mic: turn on **Reduce speaker bleed** and let the tab play briefly so the app can hear the room. This uses the dry, gained mic even if the analyzer's wet tap is selected. The status indicates when a path has been learned. It only changes practice scoring, not the speakers, recorder, tuner, calibration or analyzer. It is off by default; leave it off for DI/headphones. If the card offers a measured mic round trip, choose **Use ±N ms extra** to calibrate subsequent mic hits against the tab clock. J and touch stay on their own clock; latency calibration via the existing pulse or manual control remains available.

## How it works / merge notes

- `frontend/lib/practice_bass.rs`: 8 periods of the lowest expected pitch, clamped to 50–200 ms, cut short at the next onset. Open E1 gets ~194 ms instead of 64 ms. Averaged decimation, harmonic/neighbor checks, and a waveform-period comparison at the expected and adjacent octaves for single notes. For double stops, look for exclusive odd harmonics. Windows follow actual sample anchors during speed changes and across loop tails.
- `frontend/lib/practice_drums.rs`: expand GP percussion fret keys in timeline order, merge simultaneous voices/repeat occurrences; GM 35/36 kick, 37/38/40 snare, 42/44/46 hi-hat, otherwise Other. A broadband/high-passed energy-rise detector with hysteresis and 30 ms hold detects mic attacks. Mic latency is removed; key/touch timestamps do not include mic latency. Adjacent target windows split at their midpoints; matched attacks are consumed once. Results report **real** milliseconds even when the score is slowed down. Existing note marks, history and loop trainer are reused. Drum accuracy in the panel, run history, bar heat map and loop pass mark counts onsets, not how many GM keys are in a group; the score still colors every individual kit note.
- `backend/practice_tap.rs`: lazily allocated bounded queue of fixed-size blocks (128 frames, max 256 queued blocks). `capture.rs` copies gained pre-pedal samples alongside the very same `SongPlayer` output supplied to the mixer, including effective master/mute, in both CPAL and `OfflineOutput`. No callback-side filter, allocation, wait or second per-sample send. A generation invalidates discontinuous audio on overrun, toggle or output rebuild. No changes to the public visualizer channel or playback/recording sample format.
- `frontend/lib/practice_bleed.rs`: a prewhitened correlation search over 0–200 ms requires agreement in two windows, so it does not model an unrelated player or guess a lag from a single sustained pitch. Around that lag, selected-coordinate block NLMS fits a ~20 ms early-reflection FIR (max 1,536 taps); a proposed update must improve error on fresh audio. Incomplete ~10 ms blocks are carried between repaints; `practice_inputs::PracticeMic` compensates their time before feeding the existing scorer, and discards partial history on a discontinuity. No offline room training, model, repository audio, or new crate.
- Shared edits for merge: small hooks for the two scorers in `frontend/lib/practice.rs` (coordinate with **timing**); practice session/controls in `frontend/ui/tab_player.rs`; one settings subsection in `frontend/ui/settings_page.rs` that syncs via `frontend/gui.rs`; a serde-defaulted substructure in `shared/settings.rs`; one playback tap in `backend/{capture,song_player}.rs`. Most new behavior/UI and tests are in new files. No changes to transcription, GP import or other agents' worktrees.

## Measurements — synthetic, same inputs on/off

Run from this worktree (the laptop has its ALSA development files here):

```bash
export PKG_CONFIG_PATH="$HOME/.local/alsa-dev/usr/lib/x86_64-linux-gnu/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
export CARGO_BUILD_JOBS=4
cargo test --release --locked --offline --workspace --exclude guitar_android practice -- --nocapture --test-threads=2
```

The command includes each measured test below; replace `practice` with its test name for just one. No ignored test or external dataset is required.

| Bass (`bass_held_out_paired_fret_grid`) | 64 ms guitar scorer | Bass scorer |
|---|---:|---:|
| Clean, correct decisions | 167/260 | 260/260 |
| Distorted, correct decisions | 171/260 | 260/260 |
| Correct notes accepted, pooled | 104/104 | 104/104 |
| Neighboring frets rejected, pooled | 208/208 | 208/208 |
| Octave below / octave above rejected | 25/104 · 1/104 | 104/104 · 104/104 |

4 strings × frets 0–12 × performed offsets `[0,-1,+1,-12,+12]`, at 48 kHz. Deterministic seven-partial plucks with varied phases, strength, ±16 cents of detuning, pick attack, noise and ±18 ms onset jitter. Driven arm uses `0.55*tanh(9*x)` of the exact clean take. Holdout base seed `0x8f2519dc`. Identical PCM fed in batches to two actual sessions; balanced comparisons by case, not a claim about real instruments.

Drums (`generated_noisy_jittered_train_onset_f1_and_timing_error`): 48 targets, 120 BPM eighths at 1.25×; 73 ms input latency, ±25 ms jitter, varying kick/snare/hat gain, noise + 60 Hz hum, 6 intentional omissions and 4 extras 90 ms off-grid. Compare the detected stream to **all physical attacks** (one-to-one 10 ms collar), and separately compare to the chart (45 ms tolerance). On both seeds: onset TP/FP/FN **46/0/0**, F1 **1.000**; chart **42/4/6**, F1 **0.894**. The former pitch-only scorer did not judge percussion. Held-out seeds `0x243f6a88`, `0x85a308d3`: onset mean/max absolute error **0.168/0.938 ms**; reported signed delta MAE **0.181 ms**. Synthetic performance annotated to the sample; not a keyboard/display/hardware latency specification.

Bleed (`musical_room_a_improves_practice_marks`, `musical_room_b_held_out`): the actual scorer receives the same continuous mix of generated melody/bass/percussion + six-tap speaker path + independent guitar and mic noise. 12 correct, 6 wrong, 6 deliberately unplayed targets. Both scorers get the same actual round-trip latency and ±40 ms tolerance; the canceller is not given the lag. Bypass ERLE = 0 dB. ERLE = 10 log10(mic power / residual power) in 250 ms windows of *unplayed* notes; no isolated-echo retraining or resetting mid-take. Also measure error relative to the known live guitar during played notes so simply muting the mic cannot win.

| Room | Correct decisions, off → on | TP/FP/TN/FN off → on | ERLE after 1.92 s intro (incl. intro) | Played guitar SNR, off → on |
|---|---:|---|---:|---:|
| A: 48 kHz, 2,267-sample delay, quiet intro, `0x2dd092f3` | 10/24 → 22/24 | 6/8/4/6 → 12/2/10/0 | 32.69 dB (10.62) | −6.49 → 28.38 dB |
| B: held out; 44.1 kHz, 6,049-sample delay, inverted path, 3× noise, player present in half the intro, `0x98bcd607` | 11/24 → 20/24 | 7/8/4/5 → 12/4/8/0 | 33.76 dB (11.24) | −5.99 → 12.19 dB |

Played-guitar projection gain: 0.9992 and 0.9646. In the filtered release measurement, DSP alone took 28.5 ms (A) and 26.6 ms (B) per 10.24 s take; the full-suite run on the shared laptop took 48.4 and 32.7 ms respectively. These are elapsed times, not callback deadlines. In B, all six wrong notes are now rejected, but four of six skipped notes still receive credit from weak pitched residue. Not presented as isolation.

## Follow-up: calibrate practice timing from the playing tab

The original mic benchmark used the true input/output delay in the scorer. In a real room, with only the driver estimate, even a detected hit could be scored late or missed. With **Reduce speaker bleed** active, the Practice card now shows the recently measured **Mic round trip** and an explicit **Use ±N ms extra** button. It needs no calibration pulse or new setting. Nothing changes until clicked. Confirmation replaces the existing practice extra latency with `round(measured_ms − driver_ms)` (negative is valid); it neither adds the delay twice nor changes the synth speed, reference audio, previous marks, or J/touch timing. No suggestion without a recent signal at the output, a verified path and a representable correction. If the mic is removed, timing confidence expires after about 1.5 s; a different dominant path has to agree across two windows before it becomes a new offer. The delay search is not based on how early/late the player performed. A strong reflected path, or a significantly different distance between player, mic and speaker, can still bias the estimate; use the manual control for fine adjustment.

**Paired end-to-end measurement** (`practice_calibration_recovers_mic_timing_without_moving_key_taps`): 48 kHz, actual `SongPlayer` / `OfflineOutput` / `TabPlayerPanel`, two fixed seeds/rooms with three-tap room responses and background noise, independent generated backing music, 1.6 s intro, 24 chart targets 300 ms apart, ±30 ms acceptance. 20 microphone strokes with known −18…+12 ms timing offsets plus 4 timestamped key taps per room. Both arms get precisely the same input and have bleed cancellation **on**; only the accepted extra timing differs. No fixture-based retuning of the filter or attack threshold.

| Driver / actual room delay | Offered extra | Mic hits, driver only → applied | Mean absolute error of matched mic timing | Key taps |
|---|---:|---:|---|---|
| 10 / 48.479 ms, seed `0x0aeb3` | +38 ms | 4/20 → 20/20 | 38.479 ms (4 matches) → 0.497 ms (20) | 4/4 → 4/4 |
| 12 / 137.021 ms, seed `0x9d181ce3`, inverted path | +125 ms | 0/20 → 20/20 | undefined (no matches) → 0.287 ms (20) | 4/4 → 4/4 |

Keyboard signed offsets stayed within 0.01 ms of the supplied event timestamps in both arms; that is not a claim about keyboard hardware latency. Reproduce just this comparison with the same env/command as above, replacing `practice` with `practice_calibration`. The printed metrics are in `~/gva_agents/bassdrums-out/calibration-tests.log`. Supplementary tests cover a negative correction when the driver overestimates, range rejection, stale measurements and reacquiring a changed room. Snapshot fixture: acoustic delay 4,337/48,000 s (90.35 ms), nominal driver 42.67 ms, therefore **+48 ms**, not +90 ms; it clicks the real button, reloads the saved value, and checks the 4/5 bass result. The 8 new `practice_calibration_*` screenshots show the actual offer before accepting it.

## Follow-up: count extra drum strokes, not just missed targets

A performer could get 100% of the chart hits while also hitting the pad in every rest. Drum practice now shows **Extra strokes: N** in the Practice card (only when nonzero). A stroke is counted once, only after the existing one-to-one matcher can no longer assign it to a target. A simultaneous kick+hat group is still one target, not two. The displayed hit rate, streak, earlier scores, history and speed trainer still measure the written targets. Extras accumulate over loops and pauses; Reset clears them. Pending/unsettled inputs are discarded at a pause or seek instead of inventing errors. This is feedback on detected attacks, not a judgment of whether an intentional fill was musically wrong. No extra work in the audio callback and no new setting.

Paired check `practice_extra_strokes_distinguish_perfect_coverage_from_overplaying`: 4 scheduled pad impulses at 48 kHz, 250 ms apart, ±30 ms tolerance, 613-sample input batches. Compare them with the same four strokes plus one 100 ms after each target: both have 4/4 chart hits, and the additional feedback distinguishes 0 from 4 extras. For noise/jitter use `generated_noisy_jittered_train_onset_f1_and_timing_error` above: check settled excess mic attacks against the independently annotated four off-grid attacks in each seed, and compare with keyboard input at identical performed times. An overlapping-window test also verifies that a second tap near the same target counts once. Snapshot fixtures deliberately add two mic strokes halfway between eighths (125 ms away, outside the ±120 ms window), then assert the real bilingual card still shows 7/8 target hits **and** two extra strokes. Metrics and release gates: `~/gva_agents/bassdrums-out/extra-strokes.log` (run the same full-suite command below, or filter by either test name).

## Verification / resume

Linux release check, desktop build and strict Clippy (`-D warnings`) passed. The final workspace suite passed **461 tests, 0 failed; 15 ignored benchmarks**, including all **50 practice tests**. Coverage includes panel selection, J-down vs auto-repeat, same-frame touch down/up vs a held finger, and `OfflineOutput` proving the option removes a backing-only bass mark while retaining the live bass. The first workspace check needed the local `alsa.pc` path above. The Android SDK/NDK wasn't configured here, so no APK or live-hardware run was performed; the new runtime code uses no desktop-only dependency.

Visual/interaction evidence: **32 PNGs** = bass, drums, calibration offer and settings × English/Portuguese × dark/light × 1280×820/390×844. All were generated from the real app and inspected, including the final render after making read-only drum rows compact on phones and increasing light-theme text contrast. The snapshot driver clicks the bleed checkbox, checks its value reloaded from scratch settings, and asserts a learned speaker path and **4/5** bass notes (one played an octave high). It supplies mic hits, a physical J event and a press held past the target's window on the on-screen pad, and checks **7/8** drum onsets (one deliberate miss). The score and backing are generated locally; an already installed SoundFont is optional, never bundled. Browse `~/gva_agents/bassdrums-out/shots-{en,pt}/` or the eight contact sheets in `evidence/`. `practice-tests.log` and `verified.log` retain the original three-feature baseline. `calibration-tests.log` contains the paired follow-up measurement; `calibration-gate.log` records the 32 delivered screenshots, full test run, desktop build and lint. No media committed.

```bash
# After tests; render an original GP5 study, real app, real OfflineOutput:
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release --locked --offline --manifest-path tools/ui_snapshots/Cargo.toml
for lang in en pt; do GVA_SNAPSHOT_LANG="$lang" "$CARGO_TARGET_DIR/release/ui_snapshots" \
  "$HOME/gva_agents/bassdrums-out/shots-$lang" practice_inputs; done
# Release gates (from the worktree root):
cargo check --release --locked --offline --workspace --exclude guitar_android
cargo build --release --locked --offline --workspace --exclude guitar_android
cargo test --release --locked --offline --workspace --exclude guitar_android -- --nocapture --test-threads=2
cargo clippy --release --locked --offline --workspace --exclude guitar_android -- -D warnings
```

Limits / next step: try a physical bass and a pad through a calibrated interface, especially muted low notes and fast rolls (<30 ms spacing can merge). Keyboard/touch marks are sampled on UI frames while the tab plays. The reference is the app's tab playback only: external music, live monitored guitar, the standalone metronome, nonlinear speaker clipping and very long room tails are not modeled. A written octave pair can make its upper pitch acoustically ambiguous. If mic spill is still high, use headphones or mute the practiced track. No live-hardware validation claimed.

Suggested CHANGELOG lines: “Practice bass in the written octave, or follow a drum track with a pad, microphone, J key or touch. See early/late timing and kick/snare/hi-hat lanes. Microphone users can reduce tab playback leaking from speakers without changing what they hear or record, and use the measured speaker-to-mic delay to correct practice timing.”

ROADMAP status: bass-register and percussion timing practice, experimental speaker-bleed reduction, and one-click practice timing from the backing/mic measurement implemented. Follow up with measured hardware sessions and more acoustic rooms, not a threshold change on these held-out synthetic cases.

Suggested promo scene: open the original *Pocket Study* drum tab; hit kick+hat, play snare slightly late, leave one beat empty; show the signed lane grid and tab marks. Cut to the bass part, play one line an octave high, then correctly; turn on speaker-bleed reduction, then show the 90 ms round trip, click “Use +48 ms extra”, and show the saved correction in Settings.
