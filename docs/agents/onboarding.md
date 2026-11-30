# Sound check · onboarding handoff

Branch `agent/onboarding`, based on `319ac4c`. No push, new dependencies, bundled audio, models or preset files. Evidence is outside git in `../onboarding-out/`.

## Continuation · 20:01–20:35 BRT: find the guitar on input 2

A multi-input interface could open successfully while the guitar stayed silent: both normal input constructors took `frame.first()`. Sound check now offers the physical input channel and, if the selected jack is quiet and exactly one surveyed alternative is clearly stronger, an explicit **Use input N**. Selection takes effect on the next capture block without renegotiating streams or disturbing the pedal chain/Looper. Only the selected jack is forwarded to the guitar, pedals, tuner, recorder and practice path. Settings > Audio has the same manual choice, and Finish names the channel. `AppSettings::input_channels` remembers choices per input device name; missing settings and devices with fewer channels safely start on jack 1.

No channel is ever selected automatically. The optional survey on the Devices step keeps raw peak magnitudes only, not audio from other inputs. It looks at the first 16 channels; manual selection covers **all** channels returned by the driver. The selected signal must peak at ≤64 PCM and the alternative at ≥256 PCM, more than four times every other peak (signed 16-bit). A brief 900 ms peak hold keeps a picked note visible; simultaneous, weak or stale peaks don't give a misleading suggestion. These are conservative level rules, not instrument recognition. The host must actually expose the input pair; the app cannot split an already mixed mono input. Raw capture runs in `backend/capture/input_route.rs` with one selected-channel read per block; when not surveying it converts only that channel, allocates nothing and adds no per-sample atomics. Separate route handles keep old stream callbacks from updating the new interface's survey.

**Measured before/after on the same samples:** 48,000 stereo frames at 48 kHz; a 220 Hz sine at peak 8192 PCM on one jack, exact zero on the other. 256-frame blocks, unity input/master, empty pedalboard, real `OfflineOutput` speaker mix and dry analysis tap. First-jack baseline: guitar on jack 1 = 5792.168 PCM RMS, guitar on jack 2 = **0.000**. Choosing jack 2 restores **5792.168 PCM RMS / 8192 peak** at the speakers; all **48,000/48,000** samples at the tuner/analysis tap match the original. The jack-1 control gives the same output as before. Tests also cover per-device restoration, invalid channels/mono fallback, channel 24 beyond survey bounds, crosstalk/ambiguous peaks, and no channel averaging. Reproduce with `cargo test --release --locked --workspace --exclude guitar_android onboarding_jack_selection -- --nocapture`. Entire Linux suite: **465 passed, 0 failed, 15 ignored**; `../onboarding-out/channel-suite.log`. This is simulated signal-path evidence, not a physical hardware test.

Current UI evidence: `../onboarding-out/channel-shots/`, **56 PNGs** (the first 48-photo protocol below plus the 8 post-click `01_routed` captures). The tool clicks the translated recovery button and checks that the suggestion is gone and selected-input feedback is positive. All before/after layouts fit at phone and desktop sizes in both themes/languages. Build and interaction logs are prefixed `channel-` in the output directory. Use the renderer command below with `out="$HOME/gva_agents/onboarding-out/channel-shots"`. The original `ui-snapshots/` and manifests remain the previous checkpoint for comparison.

Additional CHANGELOG: “Choose and remember a guitar input channel per interface. When another jack has the signal, Sound check offers to switch to it without rebuilding the pedalboard.” Promo: plug the demo guitar into jack 2, show the silent input and one-click recovery, then the moving meter and starter tone.

## What the player can do

- On first launch, Sound check opens instead of dropping the player onto a silent pedalboard. Switch English/Português in place. Choose the guitar input and listening output; saved devices win, otherwise the OS defaults are preselected (even a default not in the enumerated list). Watch the live IN meter and peak in dBFS, get distinct guidance for missing, silent, weak, playing and clipping input, and adjust input gain or master volume. The quiet speaker check also works with just an output. No audio? Inspect the diagnostic, reconnect, Retry, or continue offline.
- Test five requested buffer sizes with the current pedals. Hear/see the real changes, compare delivered block periods and callback load, then apply the shortest stable result or keep the existing setting. Requests are temporary; failed opens, cancellation, a stalled stream, no stable result or a failed revalidation never save an unverified candidate.
- Optionally prepare a return path and measure practice timing with the existing six-pulse detector. Prepare silences guitar monitoring **before** the player connects a microphone/loopback; only pulses go to the speakers. The analysis input stays dry. Completion, failure, cancellation or leaving an armed test mutes the output until the player disconnects the return and unmutes. “Use for practice” sends the measured-minus-configured adjustment to the actual tab practice engine.
- Play the same phrase on A (the current board, including unsaved edits) and B (the selected factory preset). Five choices: clean / Pop Clean, crunch / Blues Crunch, lead / Rock Lead, bass / Clean Jazz, acoustic-ish / Acoustic Simulation. For bass this is the existing clean amp/compressor with a bass boost, not a new bass model. Preview changes no preset file, history or setting. Leaving B restores A; explicit Use is an undoable normal factory load. An empty board gets “Use tone & continue” or a real Skip. A board with a live Looper, or a running recording, is protected against destructive audition/rebuilds. Optional My Guitar reuses the dry DI recording/calibration worker; leaving cancels an unfinished take/job. File import remains available in Transcribe.
- Finish summarizes the actual device status, requested buffer, practice adjustment and loaded preset. Finish to the pedalboard, or go directly to Tuner, Presets or Tabs. Every step is optional. Closing the app mid-guide resumes the bookmarked step on next launch. Later suppresses future automatic prompts and keeps that bookmark; Settings or F1 resumes it. Finishing clears the bookmark and those entry points start a fresh guide. Transient auditions and old hardware measurements deliberately are **not** resumed across a process restart.

## Integration and merge seams

- New wizard screens/state: `guitar_core/src/frontend/ui/onboarding.rs` and `onboarding/{devices,buffer,latency,tone,tests}.rs`. Shell glue is in `frontend/gui/setup.rs`, with small entry/update hooks in `frontend/gui.rs`, `ui/mod.rs` and `ui/settings_page.rs`.
- `AppSettings::{onboarding_done,onboarding_step}` have explicit serde defaults. Existing JSON loads without losing audio/preset preferences. `shared/settings/setup_save.rs` coalesces saves requested by reused controls in one wizard frame and writes the final settings on a worker. Its monotonic write order prevents a late async write undoing a newer synchronous/exit save. Writes still use the existing temporary JSON + rename. A failure is visible; changes still work in-session. Normal pages retain synchronous save behavior.
- The desktop and Android launcher changes are intentional: `AudioApp::new_live(settings)` shares one background startup path, **after** the UI can draw. Android no longer ignores the saved input/output/buffer. Live setup starts with the normal channels/controls; `DeviceManager` polls discovery/open results, including partial success. The configured input and output periods give the practice baseline on reconnect/restart. Explicit `AudioSetup::without_audio` and `AudioApp::new` do not auto-open streams; headless callers stay headless.
- `backend/capture/output_probe.rs` and `backend/capture.rs`: per-output-stream one-shot speaker check and non-consuming atomic counters. `AudioSetup::output_stream` now holds `OutputStream`, which derefs to the CPAL stream. The real and offline speaker/recorder mix share `render_mix`; preserve other audio agents’ additions there when merging. `OutputRenderer::render` returns the number of input frames replaced with silence. `backend/controls.rs` adds the wizard's loopback monitor gate. No new locks/allocations in the callback's speaker-check or telemetry path. `frontend/devices.rs` owns teardown/reopening on workers, including temporary buffer trials and restoration. `frontend/lib/latency.rs` additionally times out if an acknowledged pulse never has enough returning samples.
- Runtime disconnect recovery (`backend/capture/stream_issues.rs`): real GUI input and output error callbacks hand diagnostics to the UI without formatting/logging. CPAL may keep a handle after the device is gone: `DeviceNotAvailable`, `HostUnavailable`, `PermissionDenied` and `StreamInvalidated` now put that side in the unavailable state until rebuilt. An xrun or automatic route change alone does not. A fatal diagnostic takes precedence over an unread warning, and late errors from an old stream cannot poison the replacement. The Devices step offers Retry; a lost input can be reopened by itself if an output owns a Looper. Synthetic tests use CPAL error notifications, not a claimed physical unplug.
- Existing snapshots and `tools/promo_video/src/scene.rs` explicitly mark ordinary scenes as returning-user sessions so the wizard cannot obscure them. The opt-in setup renderer uses the same UI; illustrative device readings are labelled, and the disconnected shot uses real stopped state with no fabricated signal.

## Reproduce and measure

From the worktree root on this laptop (the Cargo wrapper controls admission; do not run two heavy builds at once):

```bash
export CARGO_BUILD_JOBS=6 TMPDIR=/tmp
export LIBRARY_PATH="$HOME/.local/alsa-dev/usr/lib/x86_64-linux-gnu"
export PKG_CONFIG_PATH="$LIBRARY_PATH/pkgconfig"
cargo check --release --locked --workspace --exclude guitar_android
cargo build --release --locked --workspace --exclude guitar_android
cargo test --release --locked --workspace --exclude guitar_android onboarding -- --nocapture
```

- First native check stopped in `alsa-sys` because `alsa.pc` wasn't on `PKG_CONFIG_PATH`. The existing prefix above fixed it; no system install. Check passed (23.46 s on resumed build). The final desktop release binaries built after the disconnect recovery change (40.38 s). The initial focused checkpoint passed 28/28 (9m20s cold release build), before the additional launcher, contrast, disconnect and end-to-end latency tests.
- Full final Linux suite: **461 passed, 0 failed, 15 ignored** (34 passing tests had `onboarding` in their names). Command: `RUST_TEST_THREADS=4 cargo test --release --locked --workspace --exclude guitar_android -- --nocapture`, with `XDG_CONFIG_HOME` and `XDG_DATA_HOME` under an empty, temporary verification directory. 39.83 s compilation; core tests 2.16 s. No ignored dataset benchmarks were run. Exact output: `../onboarding-out/suite-final.log`.
- Speaker check: at 44.1 and 48 kHz a request renders 220 cycles of 440 Hz over 500 ms with 50 ms smoothstep edges. At 4× master, peak is in [0.031, 0.03125] FS (at most −30.1 dBFS); the first and last 10 ms peak below 0.0035 FS. No request, mute or the end of the burst yields zero. Cannot queue onto a missing/future stream. In the offline mixer, analysis input and both recorder sources remain zero for an otherwise silent speaker check. Focused filter: `onboarding_test_tone`.
- Buffer protocol: 500 ms warm-up, then at least 1.2 s of continuous delivered audio and 12 actual callbacks. Stability requires ≤80% weighted callback **wall time / playback time** and zero reported output xruns, over-budget callbacks, input starvation or other driver errors **during** the window. Driver xruns, callbacks over their own frame budget, and queue starvation are distinct; never add them together as a glitch count. Sort by observed period, breaking clamped aliases by the request closest to the delivered size. Apply opens and verifies again. Reproduce: same test command with `synthetic_trial_restores_then_saves_only_a_revalidated_explicit_apply -- --nocapture`.

| Request | Delivered frames | Callbacks | Period | Load | Reported xruns |
|---:|---:|---:|---:|---:|---:|
| 64 | 128 | 480 | 2.667 ms | 62% | 1 |
| 128 | 256 | 240 | 5.333 ms | 48% | 0 |
| 256 | 256 | 240 | 5.333 ms | 36% | 0 |
| 512 | 512 | 120 | 10.667 ms | 25% | 0 |
| 1024 | 512 | 120 | 10.667 ms | 22% | 0 |

On this **synthetic 48 kHz host**, keeping the existing default request (1024) gives 10.667 ms; the revalidated 256 request gives 5.333 ms, half the output period with zero observed events. This is not a hardware benchmark or round-trip latency claim. A short check with light pedals cannot guarantee glitch-free performance with a heavier board; many hosts do not report every xrun.

- Starter tone: `live_ab_changes_a_synthetic_pluck_without_audio_devices -- --nocapture` through the real offline pedal renderer. Same half-second input on each side: 110 Hz with a 0.35× third harmonic, decaying 250 ms then 250 ms silence, normalized to −20 dBFS by `offline::render`. RMS(B − dry A), full scale: Pop Clean **0.0443**, Blues Crunch **0.1518**, Rock Lead **0.2352**, Clean Jazz **0.0197**, Acoustic Simulation **0.0198**. This tests a real signal change, not a listening-quality score.
- Latency fixture: `onboarding_measures_the_real_mixer_through_a_delayed_offline_return -- --nocapture` feeds the speaker mix back to the analysis input through a 1,776-sample delay and 0.6 gain, 128-frame callbacks at 48 kHz. Only the wall-clock gaps between pulses are fast-forwarded. Actual delay **37.000 ms**; measured **37.042 ms** (two samples above the onset threshold), **6/6 pulses** heard, exactly six sounding blocks, peak **0.12500 FS** with the master boosted to 4×. No physical loopback was involved.

```bash
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release --locked --manifest-path tools/ui_snapshots/Cargo.toml
out="$HOME/gva_agents/onboarding-out/ui-snapshots"
export VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json WGPU_BACKEND=vulkan LP_NUM_THREADS=2
for lang in en pt; do
  for scenario in onboarding onboarding_walkthrough onboarding_save_error; do
    GVA_SNAPSHOT_LANG="$lang" target/release/ui_snapshots "$out" "$scenario" || break 2
  done
done
```

Final matrix rendered and inspected: **48 PNGs**, 12 per language/theme pair, 24 at 390×844 and 24 at 1280×820. Six views × English/Português × dark/light × phone/desktop: all five steps plus real no-audio recovery. The renderer checked both the primary action and Later were fully inside the viewport in every image (96 control bounds). The walkthrough drives the UI without preview hooks: change language in place and back, pause, restart, F1 resume, skip unavailable measurements, apply Blues Crunch offline, finish to Tuner, reopen from Settings. The save-error check uses a regular file in place of the scratch config directory (no permission changes); the error and exit remain visible. All six final locale/scenario invocations passed. After the runtime-disconnect change, a fresh build of the renderer and an independent run in a new scratch directory reproduced **48/48 identical PNG SHA-256s**, and both walkthrough/error scenarios passed again in each language (`../onboarding-out/final-pass.log`). The actual PNG dimensions and SHA-256s are in `../onboarding-out/evidence/manifest.json`; review sheets are alongside it.

Inspection of the first pass led to solid selected-control colors, darker light-theme status text, a full-size My Guitar setup button and a footer aligned with the form (first amber pixel x=215 at 1280 wide). Selected-text color-pair contrast on the wide Devices rail went from 2.43:1 to **9.42:1** in dark, 2.66:1 to **5.09:1** in light. Protocol: WCAG sRGB relative luminance `(Llighter + .05)/(Ldarker + .05)`; previous measured fills `#9a6c30` / `#d3b794` with theme accent text, new pairs dark `#1e160a` on `#ffaa3c` and light white on `#a85a00`. The `onboarding_selections_and_status_text_keep_readable_contrast_in_both_themes` test checks selections, stable and warning labels against 4.5:1. On the smallest screen long details can scroll; the footer does not.

## Limits and handoff

The snapshot tool’s own tests also passed (2/2): `CARGO_TARGET_DIR="$PWD/target" cargo test --release --locked --manifest-path tools/ui_snapshots/Cargo.toml onboarding::tests`.

Android: the locked Android dependency tree resolves, but `cargo check --release --locked --offline --target aarch64-linux-android -p guitar_android` stopped in `tract-linalg` before checking the app. The Rust target is installed; the Android NDK compiler `aarch64-linux-android-clang` is not. No NDK or SDK was installed into the shared machine. Resume on an NDK-equipped runner with `CC_aarch64_linux_android` set to the NDK's `aarch64-linux-android26-clang` and `AR_aarch64_linux_android` to its `llvm-ar`, or use the project's normal `cargo apk build -p guitar_android`.

No physical interface, hearing test, Android phone or APK has been verified. The test tone's **digital contribution** is capped, not the physical headphone level. Start with the hardware volume low. A stuck native open cannot safely be preempted: the UI remains navigable and an outstanding rollback is handled when the driver returns. After merging the other audio branches, run the release suite and snapshot commands above and try unplug/replug, mute, buffer rollback, and a low-volume isolated round trip on a real interface. Keep the snapshot PNGs/logs out of git.

Suggested CHANGELOG: “First-run Sound check guides you through language, guitar input, safe speaker testing, measured buffer choice, optional practice latency calibration and five starter tones. Pause and resume from Settings or F1; setup also works offline.”

ROADMAP status: first-five-minutes onboarding implemented; physical interface and mobile listening checks remain release QA.

Promo scene to add: start at Devices on a phone with a strummed IN meter, show the short ramped speaker check, jump to the buffer recommendation, then play one identical DI phrase on A and Blues Crunch on B. Choose Use and finish directly to Tuner. Label demo buffer readings as illustrative, not guaranteed latency.
