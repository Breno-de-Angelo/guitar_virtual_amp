# Looper / DI recording handoff — 2026-11-30

Branch `agent/looper`, base `319ac4c74f`. No new dependencies, downloads, model files or audio assets. Measurements are on the Linux laptop; raw logs and screenshots are in `../looper-out/`, not in git.

## What a player can do

- Add **Looper** on the pedalboard. Record a free phrase or choose 1, 2 or 4 metronome bars. Free and unsynchronized punches start when pressed. For a fixed take, enable **Start on next bar** and choose **Arm loop** (or press `L`). The existing loop keeps playing until beat one; Cancel arm or `L` cancels without replacing it. With the metronome stopped, the looper waits for it to start. Fixed length uses the output rate, BPM and beats/bar and automatically enters Play. A changed clock while armed is reported instead of recording at the wrong length. Free takes end on Finish or at the selected time limit. Stop cancels an unfinished fixed take. The base never exceeds 60 seconds.
- Play along to the base and punch up to three overdubs. Each punch is a layer, including multiple laps within a punch. Undo/Redo traverse the layers without subtracting clipped audio. Check/uncheck any layer to remove/restore it independently; its 0–200% level survives. Half-speed and reverse work together. Overdubbing requires forward, normal-speed playback. New loop and Clear ask before discarding layers. The `L`/MIDI cycle follows the audio engine's actual state, including automatic punch-out, and resumes a stopped loop rather than erasing it.
- Export WAV saves one pass in Settings > Recordings, excluding live input. The exported duration doubles at half-speed. Select mono PCM16 or PCM24; PCM24 preserves fractional mix/fade/interpolation values rather than padding a 16-bit render. The source guitar is still PCM16. Export depth is an app preference; meter length, maximum free time, layer levels/mutes and direction/speed are preset parameters. Audio, transport edges and undo history are session-only: **export before quitting to keep the loop**.
- The existing recorder button / Ctrl+R in **Guitar** mode captures `<name>.gvatake/di.wav` (after input trim, before pedals) and `processed.wav` (after pedals). Each frame contains both samples; neither stem includes metronome, song, speaker gain or mute. **Mix** remains a single pre-master WAV with guitar, click and song. Right-click the recorder or use the phone menu for the source and the take library.
- In **Settings > Recordings**, audition either stem or an existing standalone WAV, re-amp a DI through a snapshot of the *current board*, rename, delete with named confirmation, or open the folder on desktop. Re-amping runs on a worker with progress/cancel and makes a new, numbered WAV. The originals remain untouched. Playback is revoked on leaving; a stale decoder cannot autoplay the wrong take. Re-amping and organizing still work without an audio device.

## How it works and limits

- Live loop banks are per pedal, not a global audio device. Record prepares and touches sufficient memory off the audio thread. Four separate signed accumulators per frame allow independent layer levels and undo after clipping. At 48 kHz: **3.07 MB** for one 4/4 bar at 120 BPM, **46.08 MB** for a 30 s free take, **92.16 MB** at 60 s (decimal; sample cells only). Browsing presets or adding an unarmed pedal allocates no sample bank. Punch spans avoid whole-loop clearing. Playback sums before clipping; 4 ms edge ramps preserve the exact period. Sub-eight-frame diagnostic loops retain their literal sample order. Export reads a sealed generation on a worker; a concurrent edit during snapshotting is rejected rather than publishing mixed generations.
- The live mono chain preserves loop identity across chain edits and reorders; a duplicated pedal gets its own bank. Unchanged neighboring effects are not rebuilt just because of a transport edit. The GUI reclaims old control-message vectors through a bounded return queue, rather than freeing them on the callback. The optional, separate multichannel helper retains isolated per-channel DSP and prepares replacement chains off-callback; the interactive layer controls/export target the app's mono board.
- Paired capture pushes one **four-byte** frame into a preallocated bounded `ArrayQueue`. A generation and in-flight producer count separate consecutive takes. The writer drains accepted callbacks before publishing. On queue overflow no later frames are spliced across the gap: the app stops, reports it, and saves the contiguous prefix when one exists. Disk/worker errors are reported; partial output is not listed. Devices cannot be manually switched while recording.
- Re-amp streams 256-frame blocks through the same PCM DSP used by `offline::render_at(..., RenderLevel::Recorded)` at the original DI drive, native rate and frame count. No second input-gain application, RMS normalization, live looper audio or effect tails from a previous run. Traditional RMS-target `render_at` callers keep their behavior. The file-backed pedals use the selected model/IR; missing selected resources report a render error. A re-amp is not expected to reproduce edits made mid-take or a delay already ringing at Record.
- Disk outputs use exclusive staging/names. Old root WAVs remain standalone takes (no invented DI). Pair mutations validate both native stems and refuse unrelated contents, symlinks, unsafe names and collisions; delete doesn't recurse. Standalone publication and library link-based mutations require a local filesystem with hard-link support; unsupported operations return an error. Desktop open-folder uses the host file manager; Android has no desktop folder launcher. Preview decodes the selected clip to memory; re-amping streams it.

## Evidence and reproduction

Use the supplied `cargo` wrapper, six jobs, and the local ALSA development pkg-config path. No live GUI, guitar interface, audio server, external model or copyrighted recording is needed.

```bash
cd ~/gva_agents/looper
export CARGO_BUILD_JOBS=6
export PKG_CONFIG_PATH="$HOME/.local/alsa-dev/usr/lib/x86_64-linux-gnu/pkgconfig"
export CARGO_TARGET_DIR="$PWD/target"
OUT="$(realpath ../looper-out)"
mkdir -p "$OUT/verify"/{config,data,tmp}
export TMPDIR="$OUT/verify/tmp" XDG_CONFIG_HOME="$OUT/verify/config" XDG_DATA_HOME="$OUT/verify/data"
cargo check --release --locked --offline --workspace --exclude guitar_android
cargo build --release --locked --offline --workspace --exclude guitar_android
cargo test --release --locked --offline --workspace --exclude guitar_android
```

Final Linux release `check` and `build` passed. Before the next-bar follow-up the full workspace run passed **464 tests, 0 failures, 15 ignored** (the existing optional benchmarks); see `shipped-{check,build,tests}.log`. The follow-up run below passed **467 tests, 0 failures, 15 ignored**. The Android check was attempted with `cargo check --release --locked --offline -p guitar_android --target aarch64-linux-android`; `cc-rs` could not find `aarch64-linux-android-clang` (no Android NDK available). No APK or handset run is claimed. `rustc --print cfg --target` confirms native 8/16/32/64-bit and pointer atomics on all three configured Android targets; desktop-only folder opening stays `cfg`-gated.

Synthetic assertions (filter with `looper`, `recorder` or `recording_library` in the workspace test command):

| Check | Result |
|---|---|
| 1,000-frame ±30,000 fixture at 10 kHz; wrap between two complete passes | Original boundary jump **60,000**, new **0** PCM16 counts; adjacent step in the 4 ms seam ramps ≤750; period still 1,000 |
| Two bars, 7 beats/bar, 137 BPM, native 44.1 kHz | **270,394 frames**, ending on the audible downbeat; fractional beat clocks do not accumulate integer truncation |
| Keyboard/renderer, two 3/4 bars at 150 BPM, 48 kHz | **115,200 frames**; next L enters layer 2 rather than re-recording |
| Overdub through saturation, punch across wrap, undo/redo, per-layer level/mute, branch after undo | Exact PCM fixtures restored, including after opposite-polarity layers exceed the output rails |
| 16/24-bit WAV, reversed half-speed four-sample loop | Eight output frames; both signed rails correct; a half-PCM16-unit interpolated value retains `0x80` in PCM24's low byte |
| Paired DI/processed, 2× input gain, muted speakers, active song/click and **wet** analyzer | Both stems byte-exact, frame aligned, `-32768` preserved; analysis still wet |
| 789-frame 44.1 kHz DI, two PCM rails across block boundary, two-tap delay | Re-amp vs direct `render_at` **max error 0**; bypass WAV byte-identical to DI. Cancel at start, midway or before publication leaves no output |

### DSP budget and callback audit

For a like-for-like baseline, extract the base revision into an **empty scratch directory**, build its original benchmark with the same compiler/profile/dependencies, copy the executable aside, then build this branch. On the laptop the unpinned, pre-seeded executable first measured **206.3 ns/frame** for the full chain at 18:07 BRT (five-run median). That is not the comparator below: CPU load varies substantially on this shared host.

```bash
mkdir "$OUT/base-319ac4c"
git archive 319ac4c | tar -x -C "$OUT/base-319ac4c"
cargo build --release --locked --offline --manifest-path "$OUT/base-319ac4c/Cargo.toml" -p guitar_desktop --bin bench_pedal_chain
cp target/release/bench_pedal_chain "$OUT/bench-base"
cargo build --release --locked --offline --workspace --exclude guitar_android
for i in {1..9}; do
  if (( i % 2 )); then bins=("$OUT/bench-base" target/release/bench_pedal_chain); else bins=(target/release/bench_pedal_chain "$OUT/bench-base"); fi
  for bin in "${bins[@]}"; do taskset -c 2 "$bin"; done
done
for i in {1..5}; do GVA_BENCH_TAKES=1 taskset -c 2 target/release/bench_pedal_chain; done
```

Same 128-frame blocks, 48 kHz, one audio-second warmup and five audio-seconds timed. Nine alternating AB/BA pairs pinned to CPU 2; medians in ns/mono frame (`shipped-bench.csv`):

| Chain | Base `319ac4c` | This branch |
|---|---:|---:|
| Empty | 0.0 | 0.0 |
| Single Amp | 23.0 | 22.7 |
| All 17, idle Looper | 253.5 | 240.5 |
| Delay + four audible layers, reverse + interpolated half speed | Not available | 30.3 |

The full-chain ranges overlap (174.6–295.3 vs 207.9–282.1). This is budget evidence, **not a speedup claim**: the new full-chain median used about 1.15% of 20,833 ns/frame. The counted allocator observed **zero allocations and zero frees** in 12 live looper edits, during record/overdub/playback, and during 48,000 paired capture frames after warmup. `OfflineOutput` and CPAL share the same mix/record routine. The guitar-only path uses fixed scratch and does not take the song-player lock. Structural changes (including adding/removing a pedal) and rebuilding a changed non-looper DSP can still allocate, and an *active* tab/preview uses the player's nonblocking `try_lock`; this is not a hard-real-time certification of the entire app or driver.

Disk-inclusive re-amp benchmark: 30 s, 1,440,000 frames of generated 110 Hz PCM16 through factory **Blues Crunch**, including opening, reading and publishing the WAV. Median **105.9 ms / 283.3× realtime**, five runs; `shipped-reamp-five.txt`. Each run verifies frame count and WAV format and removes its fixture. Development-window measurements are retained separately: `baseline-bench.txt` (five unpinned seeded runs), `bench-interleaved-first.txt` (five unpinned seeded/development pairs), `bench-paired.csv` / `bench-final-paired.csv` (earlier iterations of the nine-pair protocol), and `reamp-five.txt` (earlier five re-amps). Use the `shipped-*` measurements above for the final revision.

### UI evidence

```bash
cargo build --release --locked --offline --manifest-path tools/ui_snapshots/Cargo.toml
for lang in en pt; do GVA_SNAPSHOT_LANG="$lang" target/release/ui_snapshots "$OUT/shots-$lang" looper; done
```

`shots-{en,pt}/looper_{layers,takes}_{dark,light}_{wide,phone}.png`: **16 images** at 1280×820 and 390×844, rendered and visually inspected. The harness records a 2.00 s base from the card, punches a 65% overdub via L, checks the live layer count, clicks export and checks the actual library WAV. It checks that Export/Re-amp are inside the viewport in both layouts. It also exercises the library's real re-amp/rename/keep/confirmed-delete buttons and checks the new PCM against the DI. On Linux a process-local `xdg-open` stand-in checks that Open folder passes the correct scratch directory as one argument without opening a graphical window (`opener-{en,pt}.log`). Playback buttons in these no-device screenshots are intentionally disabled; worker/playback tests verify the stems using the shared song renderer instead of claiming a speaker test.

## Follow-up: start on beat one (20:08–20:35 BRT)

Previously, choosing a fixed length solved the period but not the phase: pressing Record mid-bar kept the whole loop offset from the click. The optional **Start on next bar** setting now gates the first recorded sample on the metronome's actual beat-one event. It is saved in the pedal preset; existing presets and free recording still start immediately. The start is driven by the audio callback, not the UI or a wall-clock timer. Beat-one can occur within a host callback; samples before it are never in the new loop. Click volume can be zero. Changing the tempo/meter between arming and the downbeat rejects the stale request and leaves the previous take intact. A longer replacement can reserve a second bank on the UI thread and swap at the boundary; temporarily both banks can be resident. The period is fixed once recorded and is not time-stretched on later tempo edits.

Measurement protocol: `cargo test --release --locked --offline --workspace --exclude guitar_android next_bar -- --nocapture`. Same synthesized signal, 48 kHz / 137 BPM / 3 beats per bar, press frames `[0,1,127,128,1199,12345,32767,63065]`, repeated with the option off and on. Render callbacks cycle through 257, 31, 1024, 63 and 113 frames, so the boundary isn't aligned to the test's buffer edges. Against the next downbeat, the immediate mode's maximum error was **63,065 frames (1,313.85 ms)**; the armed mode's was **0 frames**. This comparison measures launch alignment, not input-device latency. In playback against zero live input, all **8/8** queued takes returned the injected PCM marker exactly 300 frames after the captured downbeat. The first bar lasts 63,066 frames and the following one 63,065: carrying the click clock's fractional remainder into the punch-out makes the first playback frame land on the next actual beat one in both cases. Cancelling a queued replacement (including one needing a larger bank) or rejecting stale clock settings retains the original PCM and layer count. The counter measured **0 allocations and 0 frees** inside the callback when a larger prepared bank swaps at the downbeat. The complete Linux release workspace suite passed **467 tests**, 0 failed, 15 ignored. See `phase-final.txt`, `full-tests.log` and the allocation audit in `../looper-out/continuation/`.

Offscreen: repeat the `looper` snapshot command above with `$OUT/continuation/shots-$lang` as output. The harness clicks the option and arms **12,345 samples into a bar**, saves the real waiting state, and checks the transition into recording, automatic Play, a second layer and a WAV export. In the dark-theme runs it also cancels with `L` on desktop and the visible Cancel arm button on a phone, verifies Empty, and re-arms before the same upcoming downbeat. Both final runs passed (`continuation/final-{en,pt}.log`). The follow-up matrix contains **24 PNGs**: `looper_{armed,layers,takes}_{dark,light}_{wide,phone}.png` for both English and Portuguese. `continuation/armed-matrix.jpg` is a contact sheet of the eight new waiting-state shots.

Follow-up budget check: same warmup, 128-frame block, 48 kHz signal and CPU 2 affinity as above, seven alternating AB/BA pairs against the executable from `dd25217`. Medians in ns/frame: empty 0.0→0.0, Amp 16.5→16.6, all 17 pedals 185.2→174.5 (ranges 169.2–195.7 vs 170.7–197.7), active four-layer reverse/half-speed + delay 21.9→21.6. `continuation/before-after.csv` contains every pair. These are timing-budget observations on a shared host, not a throughput improvement claim; the new audible result is exact downbeat alignment. Reproduce by retaining the `dd25217` release `bench_pedal_chain` binary before building this revision and running the same alternating pinned protocol with seven pairs.

## Integration notes

- Shared-file hooks: `shared/pedals.rs` (compatible Looper prefs + skipped runtime handles), `shared/settings.rs` (`UiPrefs::loop_pcm24`, default false), `frontend/gui.rs`, `frontend/devices.rs`, `frontend/ui/{mod,pedals,pedalboard,settings_page}.rs`. The MIDI action remains `LooperCycle`; no binding schema change. Merge the `Page::Pedalboard`, recorder and `DeviceManager` hooks alongside neighboring UI/MIDI work. New modules keep the feature-specific controls, file handling and DSP separate. No changes to the shared roadmaps, papers or changelog.
- Suggested CHANGELOG: “Build four-layer guitar loops with per-layer mix and undo/redo, metronome-length takes, reverse/half-speed playback and 16/24-bit WAV export.” “Record paired DI and processed takes, audition them and render a new tone through the current pedalboard without replacing the original.”
- ROADMAP status: live layered mono looper and local DI re-amping implemented. Not included: saving/restoring a multitrack loop project, multichannel take files or DAW-style tail extension.
- Promo scene to add: at 120 BPM start a one-bar phrase, punch a higher part with L, pull down Dub 1, flip Half-speed + Reverse, export; cut to Recordings, re-amp a DI with a changed amp and audition the two tones.
- Resume: run the commands above, then smoke-test Ctrl+R, latency and file-manager opening with actual audio hardware on a target OS. No physical audio device or graphical file manager was opened in this session.
