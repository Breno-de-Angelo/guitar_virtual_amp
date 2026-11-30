# RSE — tone from the tab file

Branch `agent/rse`. On Tabs, select a track and choose **Apply file amp settings**. This replaces the live guitar board as an undoable edit, not the tab synth; merely opening a file, playing it, or switching tracks doesn't change the board. Matching song/artist presets come first (track tags respected); the file rig is also available; the GM/factory guess is offered only if neither fits. **Rig details** shows the opening sound, original slot names, mapped pedals, bypass state and unsupported names, including when there's no usable file rig. Save As starts with the song, artist and track metadata. Ctrl+S never overwrites the previously loaded preset on a file-tone apply.

## Implementation / merge surface

`guitarpro` 0.5.0 exposes notes, track tunings and master-track automation, but its typed GPIF track drops `RSE`, `Sounds` and track `Automations`. `shared/tab/gpif_archive.rs` unpacks the XML once in memory (GP6 literal or back-referenced BCFZ, plain BCFS; GP7/8 ZIP, preserving GP8 embedded MP3 and sync). The existing `guitarpro` note reader and the small `shared/tab/rse/gpif.rs` Serde view consume the same XML. The latter selects the first GP6 variation/FirstRail, or the GP7/8 opening `Type=Sound` reference (`Path;Name;Role`, bar 0/position 0, first sound when absent). Unresolved references do not select an unrelated sound. The opening sound's explicit MIDI program takes precedence over guessing one.

`shared/tab/rse.rs` maps model IDs/aliases (e.g. British stack/JCM, American Clean/Twin, Recti/Mesa, Screamer, chorus, delay, studio reverbs, graphic EQ) in file order. Knobs are finite/clamped, invalid tokens leave the subsequent indices intact, and centered tone knobs are neutral. An explicit supported cabinet size becomes Low Pass speaker roll-off, clearly marked as an approximation, not an empty Cabinet pedal or a claimed IR. No file paths from the tab are opened as IRs or models. An enabled mapped slot qualifies a board for the primary file suggestion. A separate, explicit action in Rig details can load an entirely bypassed template; both paths preserve footswitch states and list unsupported names. This works for explicit effects on bass or other instruments too; non-guitars don't get a fabricated GM guitar guess.

Shared edits: `tab/import.rs`, `model.rs`, `mod.rs`, small `tone.rs` fallback hook; `frontend/ui/tab_player.rs` delegates to new `tab_player/file_tone.rs`; `gui.rs` applies the draft through the normal chain/undo path and `ui/presets.rs` prefills Save As. Cargo manifests/lockfiles expose the same already-transitive MIT libraries (`quick-xml` 0.42.0, `zip` 9.8.2), including the two standalone tool lockfiles. `tools/ui_snapshots` gets a `file_tone` scenario using `guitar_core/tests/fixtures/rse_opening.gpif`, an original one-bar exercise. No third-party scores, audio, IRs or datasets committed. No settings migration or automatic preset creation.

## Measured results

Same files, old importer versus new, through the Rust app model. Baseline file-based boards: **zero in every set**. “Board” requires at least one enabled, mapped opening slot. “Mapped slots” includes bypassed slots. Partial boards have an unsupported slot. All 193 files loaded.

| Read-only collection | Files / tracks | New boards (partial) | Guitar+bass boards / tracks | Mapped opening slots | Bypassed slots | Identical playback events | Old / new load, ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| `~/gva_real/tabs`, GP6 originals | 9 / 46 | 44 (1) | 28/29 | 114/115 | 1 | 110,968 | 203.6 / 143.0 |
| `~/.cache/gva_test/egset12`, GP8.1.1 | 12 / 12 | 12 (2) | 12/12 | 23/26 | 0 | 3,138 | 34.6 / 22.3 |
| `~/.cache/gva_test/goat`, GP7.6 | 172 / 172 | 0 (0) | 0/172 | 344/344 | 344 | 310,945 | 1,517.6 / 1,088.6 |

The GP6 sample has two empty opening rails. The GP7 files share an all-bypassed template; the fallback is intentional, not 172 failed reads. On GP8 and GP7, 4 and 145 opening MIDI programs respectively replaced guesses (0 on GP6). All 425,051 scheduled events, bar occurrences, tunings, capos, percussion flags, sync points and embedded bytes compared equal to the previous reader. The median times are indicative, not latency guarantees: each is the total parse/conversion time across the collection, median of three runs; each input was read once into memory and old/new order alternated by sorted file index. No I/O or timeline building timed. The 9 copies/rewrites in `~/gva_real/check` were excluded. The GP6 inventory informed the vocabulary; mapping was frozen before scoring the separate GP8 set. No DSP parameters were fitted to these tracks. The GP7 set is a negative control, not 172 independent rig designs.

Top 20 unmapped, all opening slots across these sets (only three distinct names, four occurrences):

1. `M07_DynamicClassicDynamic` — 2 (GP8).
2. `A12_SpeakerRotary` — 1 (GP6).
3. `M04_StudioReverbRoomAmbience` — 1 (GP8).

Independent XML inventory: `python3 -B ~/gva_agents/rse-out/rse_sample_inventory.py` (aggregate TSV kept beside it). GP6 has 122 named slots / 29 IDs across *all four* variations, versus 115 slots / 28 IDs in the opening variation; GP8 has 4 distinct opening IDs and GP7 has 2.

Synthetic offline render: same GM 27 track, same 1 s 110 Hz sine, 48 kHz, −20 dBFS RMS through `backend::offline::render`. The old GM choice (Pop Clean) was the same for both. Third harmonic at 330 Hz relative to the fundamental over the last 0.5 s: GM **−77.46 dBc**, authored Twin **−80.59 dBc**, authored Mesa **−13.57 dBc**. This demonstrates an audible nonlinear difference, **not** fidelity to the proprietary RSE DSP.

## Reproduce

From the worktree root, using the shared Cargo wrapper:

```sh
export CARGO_BUILD_JOBS=6 CARGO_NET_OFFLINE=true
cargo check --locked --release --workspace --exclude guitar_android
cargo test --locked --release --workspace --exclude guitar_android rse -- --nocapture --test-threads=2
```

The check passed; focused suite: 30 passed, 0 failed, 2 ignored. The seven additional `gpif_archive` tests passed. For the exact measurements, `TEST` was the `guitar_core` executable printed by the focused command, run under the same shared `flock` with scratch XDG config/data directories:

```sh
"$TEST" shared::tab::gpif_archive::tests:: --test-threads=1
for dir in "$HOME/gva_real/tabs" "$HOME/.cache/gva_test/egset12" "$HOME/.cache/gva_test/goat"; do
  for rep in 1 2 3; do
    GVA_RSE_SAMPLE="$dir" "$TEST" shared::tab::rse::tests::rse_local_coverage --exact --ignored --nocapture
  done
done
```

For offscreen evidence and the full suite:

```sh
out="$HOME/gva_agents/rse-out"
for lang in en pt; do
  GVA_SNAPSHOT_LANG="$lang" CARGO_TARGET_DIR="$PWD/target" cargo run --locked --release \
    --manifest-path tools/ui_snapshots/Cargo.toml -- "$out/shots/$lang" file_tone
done
cargo test --locked --release --workspace --exclude guitar_android -- --test-threads=2
```

Final result: the full release workspace suite passed: **446 passed, 0 failed, 16 ignored**, plus successful desktop test binaries and doc-tests. Both renderer runs passed after fixing creation of the fixture's scratch directory. Eighteen PNGs (`$out/shots/{en,pt}`) cover the opening controls and expanded mapping report in dark/light at 1280×820 and 390×844, plus the applied pedalboard in each language. Inspected both review sheets and the full-size Portuguese phone detail: the user preset precedes the file action, the skipped name and bounded controls are visible, and the board shows the Screamer bypassed ahead of Amp, Low Pass and Delay. The harness clicked through the report and Apply and checked the localized success message. Rendering used software Vulkan (`VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json`, `LP_NUM_THREADS=2`); no physical audio device or proprietary RSE engine was used. Linux validation only; Android dependency graphs resolved with `cargo tree --locked --offline --target aarch64-linux-android -p guitar_android -i quick-xml@0.42.0` and `-i zip@9.8.2`, but no APK/device test was run (no configured SDK/NDK).

Host notes: stable rustup advanced from 1.100.0 to 1.100.1 during an isolated parser check. No project data was uploaded. To reuse seeded artifacts without changing the shared default again, subsequent runs used a private 1.100.0 toolchain (`RUSTUP_HOME=$out/rustup`, `RUSTUP_TOOLCHAIN=1.100.0-x86_64-unknown-linux-gnu`; recreate with `RUSTUP_HOME="$out/rustup" rustup toolchain install 1.100.0 --profile minimal --no-self-update` if needed). The initial workspace check stopped in `alsa-sys`: ALSA runtime present but no development metadata. In scratch only: `apt-get download 'libasound2-dev:amd64=1.2.15.3-1ubuntu1.2'`, `dpkg-deb -x` to `$out/native`, link the package's `libasound.so` target to the installed system runtime, then `PKG_CONFIG_PATH=$out/native/usr/lib/x86_64-linux-gnu/pkgconfig` and `LIBRARY_PATH=$out/native/usr/lib/x86_64-linux-gnu`. No system package installed. A link probe returned ALSA 1.2.15.3. The temporary compiler, native dependency extraction and probe were removed after verification. Logs, snapshots/review sheets and the aggregate inventory remain in `$out`, not Git.

## Follow-up: load the author's bypassed pedals without colouring the signal

The earlier pass left fully bypassed rigs inspectable but not loadable. **Rig details → Use bypassed board** now explicitly replaces the current board with the file's mapped pedals still switched off, retaining their order and knob values. The original GM or song-preset suggestion remains first, and neither opening the tab nor inspecting its rig changes any sound. Empty/unknown-only rigs, parse failures, and rigs with an enabled unknown effect do **not** qualify as dry. Switching a pedal on later and saving are normal pedalboard operations. No additional settings or dependencies.

Measurement on the **same files**: **0/172 → 172/172** GP7 GOAT tracks with a loadable dry template (344 stored bypassed slots). All 172 still prefer the normal GM fallback when there is no matching saved preset; the sample uses a common template, not 172 distinct rig designs. The GP6 originals remained **44 active boards + 0 dry** out of 46; GP8 validation remained **12 active + 0 dry** out of 12. No additional unknown IDs. The 425,051 playback events still matched the old reader. Reproduction: same `rse_local_coverage` commands above, now reporting `dry_templates` separately; raw output in `$out/dry-verify.log`.

`rse_bypassed_board_is_bit_identical_to_dry_until_its_footswitch_is_on` sends every possible signed 16-bit value through `PedalChain::process_block` in blocks of 127. Against the identical unprocessed input **0/65,536 samples changed** with both imported pedals bypassed, versus **65,533/65,536** after enabling just the amp. The active-unknown, unknown-only and empty-rig cases cannot produce a dry template. The follow-up release check passed, and `cargo test --locked --release --workspace --exclude guitar_android -- --test-threads=2 --nocapture` passed **447 tests, 0 failed, 16 ignored** (`$out/dry-full.log`). The `file_tone` render also switched to track two, verified the factory fallback, and clicked the dry-board action successfully in all **8** combinations of English/Portuguese, dark/light, and desktop/phone. Inspected the eight bypassed-menu PNGs in `$out/dry-shots-review.jpg` (`$out/dry-shots/{en,pt}` for originals, 26 shots total including the previous active-rig steps). Reproduce using the snapshot command above with output `$out/dry-shots/$lang`. Log: `$out/dry-shots-2.log`, both languages OK. CHANGELOG addition: load the bypassed pedals from a tab as an editable dry board, without switching any effect on.

## Follow-up: GP8 studio effects

Users whose tabs specify `M07_DynamicClassicDynamic` or `M04_StudioReverbRoomAmbience` now get an editable Compressor or Reverb instead of a skipped slot. Values are approximations, not proprietary model settings: the 3-knob Classic Dynamics uses bounded threshold/ratio/output trim and the app’s envelope defaults; the 5-knob room uses the same normalized studio-reverb layout as Studio A. Order and bypass survive as before. The original baseline reported above is frozen. With the same twelve GP8 files, a direct comparison of opening `<Effect id>` values against the mapping table at `5940642` versus `ac368b7` found **23/26 → 26/26** mapped slots and **10/12 → 12/12** completely mapped tracks. The prior inventory identified these names; comparing the same files is a compatibility regression check, **not a new held-out score**. A new independent generated fixture tests the audible behavior of both mappings, unaffected quiet input, tail versus no tail, preserved order/bypass and rejection of a fictional studio model. Reproduction: run `rse_studio_processors_compress_peaks_and_leave_a_room_tail -- --nocapture` and `rse_local_coverage` as above. CHANGELOG: Classic Dynamics and Room Ambience from GP8 tracks are no longer dropped. The rotary speaker remains unsupported; it is not a compressor, chorus or cabinet roll-off.

## Studio effects: verified results (20:32 BRT)

Full live-chain compatibility census, same files and protocol: GP8 **26/26 slots, zero partial boards instead of two**; neither GP6 (44 active / 46, 114/115 slots) nor GP7 (172 dry boards, 344/344 bypassed slots) changed. All **425,051** scheduled events still compare equal. Current top-20 unmapped list across the 193 files: **`A12_SpeakerRotary` × 1**; there is no second entry. GP8 counts are descriptive for known troublesome files; no proprietary audio was used as ground truth.

Measured on independent synthetic GPIF through `PedalChain::process_block` at 48 kHz: with the old missing-slot (dry) baseline and identical i16 samples, a steady quiet input remained **2,000 → 2,000** while a loud one became **24,000 → 10,060** (−7.55 dB). Each segment used 12,000 samples and the final steady-state sample. For a single 16,000-amplitude impulse then 23,999 zeros, peak post-impulse magnitude increased from **0 → 562**. These show compression without a blanket level cut, and a real reverb tail; they do not claim bit parity with RSE. The fixture also checked bypass, order and unknown-name fallback. Run `cargo test --locked --release --workspace --exclude guitar_android rse_studio_processors_compress_peaks_and_leave_a_room_tail -- --nocapture`. The release workspace check passed; the full workspace suite passed **448 tests, 0 failed, 16 ignored**. Logs: `$out/studio-full.log`, `$out/studio-verify.log` (`STUDIO_OK`). No UI layout or new strings were needed for this mapping extension.

## Limits / next steps / release copy

- This is the opening sound only, not automatic switching while playing. No master-bus/channel-strip mix, later automation, other GP6 variations, parallel routing, pickups or proprietary RSE/IR emulation. Numeric `ForcedSound` is not treated as an index without a verified convention. New mappings can be added in `rse.rs` and tested with generated GPIF; validate newly supported families on a fresh set, not the reported GP8 set.
- CHANGELOG: On Tabs, apply a GP6–8 track’s amp and effect settings to the live pedalboard. Inspect mapped and skipped effects and save your own song preset; opening the tab never replaces the board automatically.
- ROADMAP: “Tone from the tab file” shipped for opening rigs in GP6–8, with GM fallback. Later sound changes and exact cabinet models remain open.
- Promo: open **Soundcheck**, inspect Stage amp (bypassed Screamer and skipped CustomEcho), apply, cut to the four editable pedals, then Undo or Save As. Use the `file_tone` shots for framing.
