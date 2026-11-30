# Six new pedals — `agent/pedals`

## What a player can do

Open Pedals → Add pedal, or load one of the five new Factory presets. No downloads, captures, external IRs or new dependencies. The cards use the existing family colors, gear labels, bypass, undo and knob reset; the menu descriptions are in English and Brazilian Portuguese.

| Pedal (family) | How to play it |
| --- | --- |
| Fuzz (Drive) | Sustain drives two clipping stages; Bias makes the second clip asymmetrically. Tone blends low-pass and high-pass branches around a mid scoop. Level sets output. Turn down Sustain or the guitar for a cleaner attack. |
| Envelope Filter (Filter & EQ) | Pick harder to open the wah, ease off to close it. Sens, Base (100–1000 Hz), Q, Release (30–600 ms) and Mix. Unlike the existing WahWah it has no LFO. |
| Harmonic Tremolo (Modulation) | Bass gets louder while treble gets quieter and vice versa. Rate (0.2–12 Hz), Depth and Split (150–2400 Hz). At zero Depth the bands recombine to the dry sample. |
| Tape Echo (Delay & Reverb) | Set Time (35–650 ms), Feedback, Wow, Drive and Mix. A moving read head gives slow wow and fast flutter. Each repeat loses treble and the record stage rounds off loud hits. Turning Time glides the head instead of throwing away the recording. Mix at zero is dry but still feeds the tape. |
| Spring Reverb (Delay & Reverb) | Pick a short muted note and turn up Drip to hear the bright attack before the lower spring return. Decay sets nominal bass ring time; Tone and Mix adjust the splash. |
| Parametric EQ (Filter & EQ) | Drag either numbered bell to cut or boost a specific frequency. Q narrows or widens it; the line shows the sum of both bands. |

Factory boards: **Presence Carve** (Clean: two-band cut/boost), **Surf Tank** (Clean: bright clean Amp → Spring Reverb), **Velvet Fuzz** (High gain: Fuzz → Tape Echo), **Touch Funk** (Funk & wah: Envelope Filter → clean Amp), **Tidal Tremolo** (Ambient & effects: Harmonic Tremolo → Tape Echo). The metronome's existing note-value sync sets Tape Echo time and Harmonic Tremolo rate, clamped to their supported ranges. No existing preset was renamed or overwritten: “Funk Envelope” keeps its legacy LFO sound; choose “Touch Funk” for pick sensitivity.

## Sound and real-time behavior

All six are mono and use `GLOBAL_CONFIG.sample_rate` (48 kHz). The existing device chooser can use a different native stream rate; the stated times and frequencies are verified at 48 kHz, not an actual non-48 kHz device. Deserialization fills omitted new controls from their defaults. At construction controls start at their setting; subsequent edits ramp for 480 samples, keeping tails, filter history and LFO phase. Tape's head has an additional slew limit. Near-zero feedback/filter states are flushed. “Reset to defaults” restores knobs; remove and re-add for a fresh DSP state. Bypass retains but does not advance state, like other pedals.

A new tape line is 128 KiB. The normal mono device stream now has a bounded board-builder worker (`backend/pedals/pedal/live.rs`); the callback never constructs those boxes. A single supported knob edit and bypass are still immediate at the next block. A change requiring fresh boxes leaves the current board sounding while the worker prepares replacements; subsequent updates stay in order. Unchanged pedals keep their state (including legacy delay tails); at equal lengths the looper/NAM in-place rules are preserved. As before, a change of chain length starts a fresh board. `OfflineOutput` uses the same rules synchronously. This is not a claim that unrelated parts of a device callback or the separate opt-in multichannel API are allocation-free.

### Measured sound (synthetic input, not fitted on recordings)

From the workspace root on this machine:

```sh
export PKG_CONFIG_PATH="$HOME/.local/alsa-dev/usr/lib/x86_64-linux-gnu/pkgconfig" CARGO_BUILD_JOBS=6
OUT="$HOME/gva_agents/pedals-out"
cargo test --release --locked --offline --workspace --exclude guitar_android backend::pedals:: -- --nocapture
```

56 pedal tests passed. Protocols live beside each DSP; raw run in `$OUT/first-pair.log`:

- Fuzz, 125 Hz sine at 0.12 FS peak, Tone 0.5, Level 0.7: settled third harmonic / fundamental **0.0108 → 0.2209** (Sustain 0 vs 0.9, centered Bias). At Sustain 0.25, Bias +0.8, second / fundamental **0.3708**. Both clean silence under a live Bias edit and settled DC were tested before PCM saturation.
- Envelope Filter, identical 250 + 1500 Hz input scaled to 0.025 vs 0.85 FS, analysis normalized by input level: gains at the two frequencies **0.788 / 0.225 → 0.212 / 0.808**. With Sens zero the quiet/hard gains agree within 0.0001. The 3 ms rectified follower and adjustable release sweep a constant-peak bandpass; high Q need not boost the center level.
- Harmonic Tremolo, 100 Hz vs 4 kHz tones at 0.2 FS, 650 Hz split, full depth: correlation of the two output RMS envelopes in 10 ms windows **−0.987**; measured **4.00 Hz** at Rate 4. At zero depth the entire i16 range passes bit-exactly.
- Tape Echo, short 375 Hz / 9 kHz bursts at 50 ms, Feedback 0.7, Wow and Drive 0, wet only: second/first repeat RMS **0.697 / 0.314**. With Wow 0 a click train had no arrival drift; at Wow 1 the peak-to-peak span was **250 samples (5.21 ms)**. First unmodulated repeat landed on frames **1680 / 14400 / 31200** at 35 / 300 / 650 ms. A 35→650 ms live edit preserved a queued repeat and moved it from 128 to **257 frames** after the edit.

Additional tests cover raw float output at extreme/nonfinite controls, silence, DC and alternating full scale; partial preset JSON/bypass round-trip; the actual card reset and factory recipes; a live layout swap preserving a recorded loop; and reinstallation reproducing a fresh board bit-for-bit. An input impulse of 12000 still echoed at exactly 12000 on frame 480 of a legacy 10 ms Delay after a Tape Echo knob edit on frame 240. A thread-local allocator counted **28 allocations for four fresh boards vs 0 in place** across the same four edits and 1,500 blocks of 128 samples (192,000 frames). The chain contained all four new pedals and an unchanged legacy Delay; the count excludes UI-side preparation of the incoming settings vectors. Reproduce with `cargo test --release --locked --offline -p guitar_desktop --test pedal_palette -- --nocapture` (`$OUT/allocation-reset.log`).

### Real-time budget (first four pedals; spring session below)

Intel Core i7-14700HX, Linux x86_64. Median of five run means, pinned to logical CPU 0. For each case: fresh mono chain, repeating ±8000 square (16 samples per half-cycle), 48,000 samples warmup and 240,000 timed through `process_block` including the input copy. Same input for the empty baseline and every pedal. Mean cost, **not** worst-case latency, audio-device I/O or a mobile measurement.

```sh
cargo build --release --locked --offline -p guitar_desktop --bin bench_pedal_chain
for trial in 1 2 3 4 5; do taskset -c 0 target/release/bench_pedal_chain --palette; done
```

| Chain | 64 frames (µs/block) | 128 frames (µs/block) |
| --- | ---: | ---: |
| Empty | 0.01 | 0.01 |
| Fuzz | 2.04 | 4.20 |
| Envelope Filter | 2.06 | 4.16 |
| Harmonic Tremolo | 1.44 | 2.91 |
| Tape Echo | 2.36 | 4.71 |
| All four in series | **8.02** | **15.86** |
| Time to play the block | **1333.33** | **2666.67** |

The four-pedal chain used about **0.60%** of either period on this host. Raw measurements: `$OUT/bench-palette.log`. The default benchmark still works: one separate `env -u NAM_MODEL taskset -c 0 target/release/bench_pedal_chain` run measured 0.01 / 3.86 / 57.98 µs per 128 frames for empty / Amp / legacy 17-pedal chain (`$OUT/bench-legacy.log`; smoke check, not a cross-version comparison).

## Evidence / resume

The initial four-pedal session's Linux release workspace suite passed: 456 passed, 0 failed, 15 ignored (`$OUT/full-tests.log`; 452 core, one factory-generator parity, two desktop integration, one dry-fixture test). Tests ran with `RUST_TEST_THREADS=4` and disposable directories for `XDG_CONFIG_HOME` and `XDG_DATA_HOME`. The focused run of audio/UI integration checks also passed (`$OUT/integration-hooks.log`). No physical audio interface or Android device was tested. The additional offline cross-check `cargo check --release --locked --offline --target aarch64-linux-android -p guitar_android` stopped in the existing `tract-linalg` build script: `aarch64-linux-android-clang` is not installed (`$OUT/android-check.log`). The Rust target is installed; the NDK toolchain is not on this host's path. Recheck with the Android NDK configured (or `cargo apk build -p guitar_android` in the project's Android build environment). No Android build success is claimed.

Listening files: `$OUT/plucks/` contains mono 48 kHz, 16-bit WAVs, 240,000 frames (5 s) each. The fixture is a fixed-seed plucked E3 at velocities 0.30 and 0.90 followed by E4 at 0.80. The first three seconds of DI were scaled to 0.5 FS peak, then two seconds of exact silence were appended. Each fresh board processed an identical copy in 128-frame blocks; no wet file was normalized. A second render into a temporary directory was byte-identical for all five files; a rerun into the existing directory exited nonzero without changing any hashes (`$OUT/wav-validation.log`).

| WAV | RMS, whole file (FS) | Peak (FS) | RMS over final 2 s (FS) |
| --- | ---: | ---: | ---: |
| `dry.wav` | 0.056829 | 0.500000 | 0 |
| `fuzz.wav` | 0.115161 | 0.340881 | 0 |
| `envelope_filter.wav` | 0.019037 | 0.143707 | 0 |
| `harmonic_tremolo.wav` | 0.037002 | 0.388947 | 0 |
| `tape_echo.wav` | 0.044256 | 0.330933 | 0.001900 |

The filter is intentionally a bandpass, so its wet signal can be substantially quieter than dry; reduce Mix to keep more guitar body. Tape Echo's tail peaked at 0.011841 FS during the silent-input section. Raw levels: `$OUT/plucks.log`.

Visual proof: `$OUT/boards/{en,pt}/{Velvet Fuzz,Touch Funk,Tidal Tremolo}/{wide,phone}_{dark,light}.png`, 24 original PNGs. The three boards from the first session were restored through the app's normal factory-preset loading path, at 1280 × 820 and 390 × 844. In the four inspected overview sheets (`$OUT/board-overviews/`), the desktop cards show their knobs in rows, phone cards stack, all pedal and knob names fit, and both footswitches are visible on every board. The family stripe/knob colors follow the chosen theme; the surrounding UI switches language and gear labels remain English.

```sh
cargo run --release --locked --offline -p guitar_desktop --example render_pedal_palette -- --out "$OUT/plucks"
CARGO_TARGET_DIR="$PWD/target" cargo build --release --locked --offline --manifest-path tools/ui_snapshots/Cargo.toml
for lang in en pt; do
  for preset in 'Velvet Fuzz' 'Touch Funk' 'Tidal Tremolo' 'Surf Tank'; do
    GVA_SNAPSHOT_LANG="$lang" VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json \
      LIBGL_ALWAYS_SOFTWARE=1 LP_NUM_THREADS=2 \
      target/release/ui_snapshots "$OUT/boards/$lang/$preset" preset_board "$preset"
  done
done
cargo test --release --locked --offline --workspace --exclude guitar_android
```

The WAV example uses seeded synthetic plucks, sets the dry peak **once**, then runs identical PCM through dry and each default pedal; it refuses to overwrite an existing output WAV. Use a fresh directory on repeat. Keep WAVs/PNGs/logs out of git.

## Fifth pedal: Spring Reverb

The fifth pedal is Spring Reverb (Delay & Reverb). Load **Surf Tank** under Clean for a bright clean amp into a two-spring tank, or add it to another board. **Surf Rock** and every previous factory preset keep their original recipes. Decay (0.35–3.5 s) sets nominal low-frequency decay, Drip spreads high and low partials, Tone sets loss on each return, and Mix blends the pickup with the immediate dry signal. No downloaded IR. The two 23/32 ms paths have twelve short allpasses apiece with different tap spacing. Gains are computed when controls change, not per sample; the line rings through knob edits and resets on reinstall.

Measured through fresh wet-only `PedalChain`s using the same 8 ms Hann bursts, 12,000 PCM peak scale, at 48 kHz (see `guitar_desktop/tests/spring_response.rs`). Energy centroids in the first-return window [8, 45) ms from note-on, **375 Hz / 4 kHz**: room **38.165 / 39.595 ms**; spring Drip 0 **31.702 / 31.588 ms**; spring Drip 1 **35.560 / 30.822 ms**. The spring's treble lead increased from **0.114 to 4.737 ms**; the unmodified room had a **−1.430 ms** lead. This is a dispersive response, not just a longer or louder room tail.

Decay protocol: after the same burst, integrate remaining energy backwards over a 5 s capture; report three times the −5 to −25 dB interval (RT60 estimate, not time to digital zero). Drip 0.7, Tone 0.8. At Decay 0.35 vs 3.5 s: **375 Hz 0.312 → 3.361 s**, **4 kHz 0.251 → 0.770 s**. The same room reference measured **0.276 / 0.223 s**. At 400 Hz versus 6 kHz the dark/bright first-return RMS ratios were **0.968 / 0.313**. End-stop, DC, silence, active-tank edit, bit-exact dry, reset, preset compatibility and factory-generator tests passed. Run:

```sh
cargo test --release --locked --offline --workspace --exclude guitar_android -- spring_ drip_increases decay_knob --nocapture
```

On the same host/protocol as the budget table, a separate five-run `--palette` measurement gave Spring Reverb **5.46 / 10.90 µs** per 64/128 frames, room **3.24 / 6.40 µs**, absolute buffer budgets **1333.33 / 2666.67 µs**. The five new pedals together took **13.81 / 27.37 µs** (about 1.03% of a period). Raw: `$OUT/spring-bench.log`, `$OUT/spring-tests.log`. The expanded allocator positive control counted **40 fresh-board vs 0 live allocations** across five edits and 240,000 samples (`$OUT/spring-allocation.log`).

The five-pedal session's Linux workspace suite passed: **463 passed, 0 failed, 15 ignored** (`$OUT/spring-full.log`). The original dry and four effect WAVs remain byte-for-byte identical after adding the spring. In the matched, sustained-pluck render (Mix 0.32 for both reverbs, no wet normalization), room RMS/peak were 0.043431/0.340088 FS, spring 0.034021/0.340668 FS. All eight new Surf Tank desktop/phone EN/PT light/dark shots show the four knobs, the correct preset and the usual indigo time-family stripe; see `$OUT/boards/{en,pt}/Surf Tank/` and `$OUT/board-overviews/surf-tank.png` (32 original board shots in total).

For a quick listening comparison, play `$OUT/tank-audition/muted_dry.wav`, `muted_room.wav`, then `muted_drip_off.wav` and `muted_drip_full.wav`. The render keeps the same three seeded pick attacks for 10 ms, fades them with a 50 ms cosine, then feeds silence. Room and spring both use Mix 0.32; only Drip changes between the two spring takes. RMS in the silent-input window 60–200 ms after the hard E3 was **0.000000 / 0.011790 / 0.025187 / 0.021474 FS**, respectively (`samples[38880..45600]`, normalized by 32768; `$OUT/tank-audition-validation.log`). The full-Drip example is **not** the louder spring example. All eleven 5 s, 48 kHz mono WAVs in that directory regenerated byte-for-byte identically with no clipped PCM. Reproduce into a **fresh** directory:

```sh
cargo run --release --locked --offline -p guitar_desktop --example render_pedal_palette -- --out "$OUT/tank-audition-new"
```

## Sixth pedal: Parametric EQ

Add Parametric EQ from Filter & EQ, or load **Presence Carve** (320 Hz, −9 dB, Q 4; 2.4 kHz, +5 dB, Q 1). Both bells are initially flat when added manually. Drag the numbered points to move frequency and gain, or choose Band 1/2 then edit Freq, Gain and Q; Values exposes numeric entry. The line is the combined steady-state response, not an input spectrum. Bell coefficients ramp for 10 ms and preserve state on sweeps. Verified with `cargo test --release --locked --offline -p guitar_desktop --test parametric_response -- --nocapture` (`$OUT/peq-response.log`). Each fresh mono chain got identical 2,000-count-peak sine waves at 48 kHz; discard 0.5 s then take 1 s RMS. At 160 / 320 / 640 / 1000 / 2400 Hz, flat was 0 dB, the original EQ's fixed −9 dB mid gave **−0.544 / −2.000 / −6.223 / −9.008 / −3.147 dB**, and Presence Carve gave **−0.261 / −8.907 / +0.107 / +0.941 / +4.987 dB**. The visible curve agreed with measured output to within **0.002 dB** over sixteen probes, including 40 Hz at Q 8 and a +16 dB peak with overlapping bands. This is a magnitude display, not clipping protection: two boosts can exceed PCM headroom. The neutral default passed all 65,536 input codes bit-exactly. On the five-run pinned `--palette` protocol above, median block cost was **0.73 / 1.42 µs** for this pedal at 64/128 frames (budgets 1333/2667 µs; `$OUT/peq-budget.log`).

The complete desktop release suite passed: **471 passed / 0 failed / 15 ignored**, including five headless graph/layout/keyboard tests. Six live knob changes across 288,000 samples counted **0 allocations** on the processing thread vs 54 for fresh boards. `$OUT/peq-final.log` has the exact commands. The matched DI and Presence Carve examples are `$OUT/peq-plucks/dry.wav` and `presence_carve.wav`; dry RMS/peak **0.056829 / 0.500000 FS**, wet **0.048939 / 0.518585 FS**, no clipping or wet normalization. All eleven earlier WAVs stayed byte-identical. Inspected all eight EQ screenshots (`$OUT/boards/{en,pt}/Presence Carve/`, contact sheet `$OUT/board-overviews/presence-carve.png`): both numbered handles, zero line, frequency axis, band controls, knobs and footswitch fit on desktop and phone in both themes. On the Portuguese desktop card “Valores” wraps to its own row without obscuring the graph. Reproduce with `preset_board 'Presence Carve'` and the two language settings above. The EQ implementation and this verification completed after the requested 20:35 checkpoint but before the 20:50 hard stop.

## Merge and release notes

Shared hooks are limited to the pedal registry/chain/cards, mono output board updates, metronome sync, five factory recipes and the offscreen tool. No settings migration, crate dependency, platform-specific DSP or edit to TONE3000, looper transport or tone search. `tone::preset_candidates` and its fitted prior will now see five extra factory boards. The nearest-preset comparison renders them; the search template does not fit the new controls. Recheck the tone agent's held-out benchmark after merge if comparing search scores across catalog versions.

- CHANGELOG proposal: “Add Fuzz, pick-sensitive Envelope Filter, Harmonic Tremolo, Tape Echo, Spring Reverb and an interactive two-band Parametric EQ, with five ready-to-play factory sounds. Tape time and harmonic tremolo rate can sync to the metronome. Live knob edits retain pedal tails.”
- ROADMAP status: six additional mono effects across Drive, Filter/EQ, Modulation and Delay/Reverb; not a stereo chain or a measurement of round-trip latency. This branch contains 24 pedals / 25 factory presets. Reconcile counts in `README.md`, `docs/user-guide.md`, `site/index.html` and `site/assets/js/i18n.js` after combining branches; those shared release surfaces were left untouched.
- Promo scene to add: play the soft/hard E3 pair on Touch Funk, A/B dry vs Velvet Fuzz on the sustained note, then let a Tidal Tremolo chord ring into its warbling tape repeats. Finish with the same muted pick dry and on Surf Tank, turn up Drip and let the tank ring between notes. Show the card names and Sync in the metronome panel.
