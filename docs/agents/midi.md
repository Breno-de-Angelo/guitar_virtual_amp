# MIDI foot controller — merge handoff

Branch: `agent/midi`, based on `319ac4c`. Ready for merge. No new crates, external data, checkpoints or audio. No push or shared roadmap/changelog edits. Verification evidence lives in `~/gva_agents/midi-out/`, not in git.

## Try it

1. Open **Settings → MIDI controller** and choose the input. The list refreshes automatically. The monitor shows the latest message, the last played control/value (not overwritten by clock ticks), the most recent bank/program, and measured BPM. Each selected port has its own profile; **None** edits the default inherited by new ports. Saved devices can be edited while unplugged.
2. In **Controls**, pick Global or a pedal position, then the destination. Choose **Learn control** and send a message, or use **Map manually**. Learn is cancellable and does not perform the teaching gesture. An existing row can be edited, relearned or removed, even if the pedal has since been removed. Duplicate sources are allowed for intentional fan-out and flagged in the editor.
3. Bind CC to any of the **59 rotary controls on 18 pedal kinds**, master dB, input dB, or BPM. Set endpoints in native units, reverse them if needed, choose linear/log and a 0–1,000 ms ramp. A knob targets both the chain position *and* the pedal kind. A switch can use rising edge (CC crosses 64), every CC value (latching 127/0), or momentary (explicit held state for pedal on/off, mute and click). Any nonzero note-on velocity is down; note-off and velocity-zero both release. Next/previous preset, Looper cycle and tap remain available.
4. In **Program map**, select a slot and learn the next PC or enter its channel, bank MSB/LSB and program. CC 0/32 latch the bank independently on each channel. An exact address wins over channel-wide PC bindings; without either, optional direct mode selects displayed slot `1 + PC + 128 × LSB + 16384 × MSB`. Slots use the top-bar preset order: setlist first; if empty, own then factory. A nonexistent slot reports an error, never wraps to a different sound.
5. **Clock & sync** optionally follows external 24-PPQN tempo and Start/Continue/Stop for the metronome. Clock alone never starts the click. Select quarter, eighth, dotted eighth or triplet eighth to apply MIDI tempo to Delay and Tremolo; Off leaves effects alone. Note/CC tap and tempo CC also work without external clock. **JSON** exports just the active profile; import previews a versioned, validated profile (256 KiB limit) before replacement. Desktop has file and clipboard transfer. Mappings/config edits are written immediately, with failures surfaced; continuous level/tempo changes are debounced. Original settings still read, including the old master-volume taper.

## MIDI cable-loss follow-up

Controllers that send the MIDI Active Sensing byte (`FE`) now get cable-loss protection even if their USB interface remains connected. Any nonempty packet refreshes the 300 ms deadline, including clock, pressure and SysEx. At the first UI poll after timeout, the app releases momentaries, stops externally started transport, clears the bank and pending ramps, and shows a bilingual cable warning. The next valid control works without selecting the port again. Ordinary controllers that never send `FE` still hold a switch through arbitrary silence. This is not a general silence detector or a promise of sample-accurate timing.

The scripted deadline test checks no warning at 299,999 µs, a single generation change at 300,000 µs, recovery without stale running status, re-arming with a fresh `FE`, and a timeout that occurs while the UI is asleep. The audible comparison and private ALSA measurements use the shipping decoder and router; no physical DIN cable was required.

- Offline A/B: same MIDI Start and CC 51 momentary pedal press, no release, then 330 ms without input. One rig also received `FE`; the other reproduced the old ignored-heartbeat behavior. In a 48 kHz one-second `OfflineOutput` render without guitar or song, the old/non-sensing rig kept the pedal engaged and produced **2,584** click samples above 0.001 full scale. The supervised rig released the pedal and produced **0** such samples. A fresh CC worked on the same input without restarting the metronome. Reproduce: `cargo test --release --workspace --exclude guitar_android midi_active_sensing -- --nocapture --test-threads=1` (`sensing-audio.log`).
- Real midir/ALSA test: keep the virtual source and subscription alive, send `FE`, Start and a held note, then no more data (no Stop or note-off). With 10 ms polling all **5/5** independent runs detected the loss, median **292.4 ms** (291.6–292.7 ms) after consuming the last control. This interval starts at the consumer's poll, not at the driver callback. The exact deadline from last packet receipt is 300 ms. The router released the gate and stopped transport, the port remained open, and PC 3 resumed normally. Reproduce by repeating the ignored ALSA test command below five times (`sensing-alsa-repeated.log`).

- The cable-warning fixture rendered eight additional desktop/phone screenshots in both languages and themes: `~/gva_agents/midi-out/snapshots/midi_cable_{en,pt}_{dark,light}_{wide,narrow}.png` (`cable-overview.jpg`, `sensing-snapshot.log`). Use the `midi_cable` snapshot filter to reproduce. The fixture sends a raw heartbeat, keeps the port open, waits 330 ms and asserts the localized warning appears.

## Implementation and merge notes

- `shared/midi/wire.rs`: streaming byte decoder and timestamped clock estimator. No buffering of SysEx payloads. `shared/midi/router.rs`: deterministic `MidiEvent → Command`, bank latches, edge/hold state, tap timestamps, monitor and precedence. `shared/midi.rs`: profiles/configuration/validation, not session state. Old `midi.bindings` remains at its original JSON location. `knob.rs` lists native-value targets; delay taps are rounded to integers.
- `backend/midi.rs`: one lazy desktop worker for enumeration/open/close; bounded 1,024-event, nonblocking callback inbox. Detect loss, overflow and connection replacement by generation; retire old events, release held controls, discard ramps and clear stale bank/clock state. Exact port names take priority; on Linux a uniquely matching ALSA endpoint can regain its profile after client renumbering. Ambiguous lookalikes are not guessed. Scans run about every 2 s while an input is requested or Settings is visible.
- UI lives in new `frontend/ui/midi_settings.rs` and `frontend/gui/midi_control.rs`; hooks in `settings_page.rs`, `gui.rs` and `ui/mod.rs`. Normal end-of-frame dispatch sends one final chain to audio. Preset loads retire patch-specific holds and motion, without releasing a global momentary mute. `ui/metronome.rs` accepts fractional MIDI BPM without rounding it every time Tuner draws. `shared/settings.rs` exposes the existing atomic write path with a fallible entry point for discrete profile edits.
- Necessary DSP changes outside the MIDI/editor files: chain snapshots skip unchanged slots; each existing pedal accepts live numeric edits without rebuilding. Updates retain histories, envelopes, filter memories, LFO/grain phases and the loaded cabinet IR/NAM model. A new IR/model or a chain-length change can still require a new processor. The delay ring now covers the actual eight taps × 2,000 ms range: 768,000 f32 values (2.93 MiB at 48 kHz) instead of 65,536 (0.25 MiB). Allocated once, not while sweeping Time/Taps. The old ring could not produce even the first 30 BPM quarter-note echo.
- When merging the separate new-pedals branch, add its rotary targets to the `pedal_knobs!` catalog and implement its pedals’ in-place numeric updates. The exhaustive match and coverage tests intentionally expose omissions. No new enum variants or preset fields were added to `shared/pedals.rs` here.

## Measurements

Clock test: `midi_router_clock_ui_accuracy_against_single_intertick_jitter`. MIDI bytes `F8`, 24 per quarter; deterministic xorshift seed `0x4d494449`, independent timestamp jitter uniformly drawn in integer microseconds from −1,500 to +1,500. For each scripted tempo, measure 480 capture timestamps after warm-up at pulse 28. Compare a naïve last-interval estimator with the BPM **actually held by the UI between publications** on exactly the same timestamps, both limited to 30–300 BPM. Baseline is a comparator, not the previous app (which didn't follow clock). No song data or fitted thresholds.

| Sent BPM | Single interval MAE (BPM) | Routed MAE (BPM) | Routed max error (BPM) |
|---:|---:|---:|---:|
| 30 | 0.180 | 0.006 | 0.031 |
| 60 | 1.418 | 0.050 | 0.123 |
| 90 | 3.196 | 0.112 | 0.276 |
| 120 | 5.696 | 0.199 | 0.491 |
| 180 | 12.910 | 0.448 | 1.108 |
| 240 | 22.736 | 0.796 | 1.974 |
| 300 | 15.094 | 0.641 | 2.239 |

- `midi_rendered_expression_limits_gain_steps_and_reaches_the_same_endpoint`: same 48 kHz `OfflineOutput`, 480-frame callbacks and UI updates every 10 ms, held input 2,048 PCM, one CC moving clean Amp Gain 1 → 3. Largest adjacent output step: **4,096 PCM immediate vs 410 PCM over 100 ms**; final output 6,144 vs 6,143 PCM (one count apart). No more CCs are needed to finish the ramp. Mid-ramp retarget, duplicate targets and wrong pedal kinds have separate tests.
- `midi_expression_sweep_preserves_tail_against_legacy_rebuild`: 8,192 samples, one 16,000 PCM impulse, fully wet reverb followed by a bypassed amp, one gain edit every 256 samples. Replaying the former rebuild behavior: **0** nonzero output samples; live update: **1,999**, bit-for-bit equal to the uninterrupted reference. `midi_every_knob_updates_live_without_rebuilding_the_processor` checked all **59** numeric edits. `midi_slowest_clock_and_maximum_taps_are_audible` checks eight 2,000 PCM echoes exactly 96,000 samples apart at 30 BPM, for the 2,000 ms × 8 setting.
- `midi_alsa_virtual_footboard_survives_unplug_and_reconnect`: real midir/ALSA I/O through a private virtual source, not injected UI events. **11/11** scripted messages in order (Start, bank CCs, PC, clock, four latching presses, note-on and Stop); **4/4** presses fire (the former high-only rule would fire twice). Unplug with no note-off releases mute; reconnect PC selects a bank-zero slot. Rechecked separately on the final release test binary. Renumbering and ambiguity, late packets, overflow, running status, SysEx and interleaved real-time bytes are also covered without hardware.

## Verification and reproduction

From the worktree, the release workspace check, build and full suite passed. Full suite: **476 passed, 0 failed**, 15 opt-in core benchmarks plus the opt-in ALSA test skipped by default; the latter passed when explicitly run. The default suite does not need MIDI hardware. Logs: `sensing-check.log`, `sensing-build.log`, `sensing-tests.log`, `sensing-audio.log`, `sensing-alsa.log`, `measurements.log` and `audio-ramp.log`.

```bash
cargo check --release --locked --offline --workspace --exclude guitar_android
cargo build --release --locked --offline --workspace --exclude guitar_android
cargo test --release --locked --offline --workspace --exclude guitar_android -- --test-threads=2
cargo test --release --locked --offline --workspace --exclude guitar_android midi -- --nocapture --test-threads=1
cargo test --release --locked --offline --workspace --exclude guitar_android midi_alsa_virtual_footboard -- --ignored --nocapture
```

The tables/logs were collected from the release test executables printed by Cargo, using the individual test names above with `--nocapture --test-threads=1` (to avoid interleaved output). The private virtual ALSA test command uses `--ignored --exact midi_alsa_virtual_footboard_survives_unplug_and_reconnect --nocapture` on the `midi_loopback` executable.

Eight actual Settings screenshots were rendered and inspected: EN/PT × dark/light × 1280×820/390×844. The fixture clicks the MIDI section, cancels and repeats Learn, verifies the learned mapping reloads from scratch settings, checks a shared-CC warning, learns a banked PC and checks the monitor still shows CC 11 while receiving 120 BPM clock. `~/gva_agents/midi-out/snapshots/midi_{en,pt}_{dark,light}_{wide,narrow}.png`; `overview.jpg` shows all eight. `snapshot-run.log` records the successful run.

```bash
cd tools/ui_snapshots
cargo build --locked --offline
"${CARGO_TARGET_DIR:-target}/debug/ui_snapshots" "$HOME/gva_agents/midi-out/snapshots" midi
```

Host details if resuming: use the provided Cargo wrapper. The workspace check used Rust 1.100.1. The seed release deps and a private copy of `~/.cache/tuner_snap_target` for the snapshot build matched 1.100.0. The laptop had the ALSA runtime but not linker metadata; the run unpacked `libasound2-dev` **and** `libasound2t64` version `1.2.15.3-1ubuntu1.2` locally, set `PKG_CONFIG_PATH` to the extracted pkgconfig dir and `LIBRARY_PATH` to its parent. A normal install with ALSA development files needs no workaround. The snapshot tool has its own workspace/target. No live desktop GUI, system package or other worktree was changed.

## Limits and release notes

- Verified Linux, synthetic musical timing, offline audio and the real Linux virtual MIDI driver. Not tested on a physical foot controller, Windows, macOS or an Android device. Desktop-only midir/native file dialogs remain cfg-gated; Android has manual mapping editing, not hardware Learn. No Android SDK/NDK was configured for an APK build.
- This is tempo following, **not** a sample-accurate phase-locked MIDI sequencer. Capture timestamps feed tempo estimation (first four valid intervals, then publish once per quarter); transport and expression delivery run at UI-frame cadence. Smoothing shorter than one UI frame may not produce an intermediate value. The optional division applies to all current delays/tremolos; file selectors, voicing switches and model-loading controls are not rotary targets. Bindings are positional, not pedal-instance UUIDs.
- Suggested CHANGELOG: “Learn a MIDI footboard per device: banked setlist changes, latching or momentary switches, ranged expression on pedal knobs/levels/tempo, and clock-synced metronome, delay and tremolo. Monitor messages, recover held controls after MIDI heartbeat loss, and transfer profiles as JSON.”
- ROADMAP status: desktop live MIDI control implemented and measured; physical hardware and other OS smoke tests remain.
- Promo scene to add: select **Clean Jazz**, show banked PC selecting **Rock Lead**, sweep Amp Gain with one expression CC over a held DI chord, then start a 120 BPM clock with dotted-eighth delay (375 ms). Cut to Settings showing the last CC alongside the clock. Use `AudioApp::inject_midi` + `OfflineOutput` for a reproducible take.
