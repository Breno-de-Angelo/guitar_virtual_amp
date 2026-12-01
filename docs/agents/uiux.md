# UI/UX handoff — `agent/uiux`

Baseline: `319ac4c`. Scope: visual/interaction design; no DSP, account, file format or saved preferences changes. No live devices, private tabs or accounts used. Evidence root: `~/gva_agents/uiux-out/`.

## Audit protocol and progress

`tools/ui_snapshots` now has a `matrix` filter. (After the integration merge this set is still `matrix`, from `tools/ui_snapshots/src/matrix.rs`; the filter named `uiux_matrix` is the app agent's separate 7 pages × 2 themes × 2 sizes set, renamed during the merge. The merge commit 3530f15 describes the two the other way round.) Each locale gets the same seven pages plus the Transcribe form, shortcuts and open Practice/Loop panels. It uses a seeded library, Metal High Gain, a generated original GP5 and 110 Hz synthetic tuner/analyzer input. Phone 390×844, first rail width 720×820, desktop 1280×820; dark and light, 1 px/pt. `GVA_SNAPSHOT_LANG=en|pt` selects language. The renderer runs offline with the no-device banner intentionally visible. No account sign-in, downloads or playback required. The baseline app source was frozen before edits to avoid comparing against a moving target.

Source audit (before, separate from screenshot observations):

| Area | Finding | Action |
|---|---|---|
| Pedals | Knob labels disappear just when a value is shown; touch users cannot survey values. Footswitch 42×38 pt and LED only 13×13; no custom focus indication. | Prioritize always-visible parameter/value, switch state and target. |
| Master / navigation | 9.5 pt IN/OUT printed over the active meter fill; custom navigation has selected/hover visuals but no keyboard focus. | Separate labels from colored signals; visible focus. |
| Presets | Long names and confirmation prompts compete with icon actions; reorder and rename icons have no descriptive hints. | Responsive actions and named focusable tiles. |
| Tuner | Flat/sharp advice is in tiny string chips; light strings/wood 1.08:1, frets/wood 1.69:1. | Text instruction at the note, clear held/silent states, contrast on the neck. |
| Tabs / Practice | Clickable library rows have no button name/focus outline. Long track names plus source/solo/show actions can exceed a narrow card. | Name/outline rows; inspect seeded open-tab state. |
| Transcribe / batch | Phone Search YouTube is just a magnifier even though typing filters *local* results. Seek indent + fixed rail = 406 pt even before timestamp. Hardcoded yellow/light-red notices disappear on light surfaces. | Label action; width-budget query/preview; use theme warning/error roles. |
| Analyzer | Source, time base and hold share one wrapping toolbar; label can detach from options. | Group by task, use a compact time-base menu only when space is limited. |
| Settings | Eight stationary navigation buttons can consume several 44 pt rows before the first setting. | One-row searchable section navigation, not a filter that could hide an audio error. |
| Spotify | Signed-in playlist pane inherits horizontal layout; fixed minimum widths and long titles compete with tracks. | Signed-out state in matrix; authenticated state requires separate fixture/verification. |
| Dialogs / feedback | F1 list on short/zoomed screens is non-scrolling; icon-only master overflow has no hint. | Bound scrolling/feedback to available viewport. |

## Baseline visual inspection

Initial inspection covered the 120 main captures. The completed paired matrix contains 156 PNGs on each side: 13 states × 2 locales × 2 themes × 3 sizes. Inspection sheets (`{before,after}-sheets/<view>.jpg`) show all twelve combinations per state; the native-size images are `{before,after}/{en,pt}/{dark,light}-{390,720,1280}/{pedals,add_menu,presets,tuner,tabs,practice,practice_tools,spotify,analyzer,settings,transcribe,shortcuts,batch}.png`. The batch panel is rendered independently with a deliberately missing local executable, *not* a screenshot of a Spotify session. `practice` checks for the actual speed trainer and hit map via accessibility actions; `practice_tools` scrolls them into view while keeping the score visible.

- Pedals: at 1280 the four 212 pt boxes leave an unused strip on the right. Fourteen knobs incl. the unavailable Cabinet mix show zero numbers at rest. The plain round footswitch gives no text clue as to state. At 720 master and (PT) no-device banner both wrap; phone layout already uses a bottom bar.
- Presets: the 390 pt rows have tiny rename/trash islands; at 1280 factory tiles already use space well. Estimated/factory badges shouldn't compete with the title. The star should remain a separate target from Load.
- Tuner: the active A2 for a 110 Hz tone is obvious, but text feedback at 390 is essentially a tiny check in a chip. In daylight the neck strings almost disappear into the wood.
- Tabs: the dark and light library cards stack cleanly at 390 and 720. At 390 the query hint is clipped, and the bare magnifier doesn't distinguish a YouTube request from filtering the list. At 1280 the three-column directory is legible.
- Open tab/practice: wide desktop keeps the score below the controls; the no-SoundFont card is useful but duplicates status with the mixer. At 390, stop/seek, view and training settings span several rows, particularly in Portuguese. Keep the score visible while scrolling the controls.
- Transcribe: the literal yellow options summary is almost invisible on light paper. At phone width Song/Música can be on a different line from its field. Users shouldn't have to guess which field to type in.
- Spotify: the signed-out call to action does work, but a small green word and long faint text across the desktop provide little structure. The right end of the Portuguese intro is clipped at 390. Use a real heading, prose measure and clear next action.
- Analyzer: at 390 the EN time-base label is on the *previous* row from the first choice; in PT even the label breaks in half. At 720 the final option(s) fall onto the hold-controls row.
- Settings: three fixed rows of index buttons at 390 (both languages), two at 720; the important device and retry controls are pushed down. At 1280 all eight destinations already fit.
- F1: even on desktop each key and its description occupy separate lines in a tall, narrow window. At phone size the window barely fits vertically at default zoom.

Numerical baseline: WCAG sRGB relative luminance. On light control fill, the accent was 3.44:1, secondary text 3.67:1, warning 2.63:1, modulation ink 2.15:1. On dark controls, secondary text was 3.85:1. The old field/control border against control fill was 1.03:1 dark / 1.11:1 light. Changes keep the same surface stack and pilot-light direction rather than introducing a parallel theme.

## What ships and what won

The default remains a dark/light pedalboard, not a new visual mode. `docs/style-guide.md` specifies semantic surfaces and inks, control and focus boundaries, scale, motion, iconography and component recipes. The two neutral surface stacks stay unchanged. egui's weak text, selected fills and controls now use the tested tokens; the site palette is synchronized. Existing theme/zoom settings remain the large-text mechanism. No new dependencies, saved fields, data or audio.

| Same-item comparison | Before | After |
|---|---:|---:|
| Normal-size text pairs meeting 4.5:1 (14 inks × 5 common surfaces × 2 themes) | 76/140 (61 dark, 15 light) | **140/140** |
| Weakest common text pairing, dark / light | 3.35 / 2.15 | **4.64 / 4.58** |
| Weakest functional outline, dark / light | 1.03 / 1.11 | **3.14 / 3.18** |
| Daylight wood: string / fret contrast | 1.08 / 1.69 | **10.72 / 3.50** |
| Readouts visible at rest, Metal High Gain, 1280 pt | 0 of 14 | **14 of 14** (one is the disabled Cabinet mix) |
| Phone LED / footswitch hit boxes (pt) | 13×13 / 42×38 | **48×48 / 110×48** |
| Audio card first broad fill row, 390 pt EN and PT | y=252 | **y=160** (92 px sooner; 3 index rows become 1) |
| Same metric, 720 pt EN and PT | y=184 | **y=125** (59 px sooner) |
| First banner row = master height, 720 pt EN and PT | 72 px | **43 px** |
| PT 720, final error-banner row inclusive | y=132 | **y=73**; Retry and Settings stay together |

The automated contrast gate also checks the new tonal selection surface and solid `on_accent`: **170 text pairs** total. This is a token guarantee, not a certification of every screen. Contrast uses linearized sRGB, not an RGB average. Layout measurements use the first raster row with ≥65% exact card or banner color; no OCR. At 390 the master itself grows 56→60 px to accommodate the larger targets. At 1280 it grows 39→43 px to put labels alongside both signals. Dark/light large headings and the existing zoom remain useful for distance reading.

- **Pedalboard:** parameter and numeric/unit readout stay visible while idle, hovered or turning; Tab + Left/Right adjusts, Shift makes continuous knobs five times finer. A 64 pt drag in 32 two-point moves takes a 1–8 integer knob from 4 to 7; double-click restores the tested default of 3. Color, order number and drag handle identify the chain, and explicit On/Bypassed stomps remain usable from touch. Add pedal is the primary action; the family menu scrolls within a bounded popup. `pedal_card` header/foot only; no DSP registration or parameter ranges changed.
- **Shell:** stacked, aligned IN/OUT labels are outside signal color; compact master and error summary are independent from the 720 pt navigation breakpoint. More includes F1, navigation and custom targets show focus, the shortcut dialog fits or scrolls, and a long toast wraps inside the viewport. No transport, recording, MIDI or meter timing changes.
- **Presets / Tabs:** a long title or confirmation doesn't evict the action; independent accessible star/load targets, named list rows, visible focus. Search names YouTube explicitly, local typing still filters; preview seek yields space to the clock. On compact loaded tabs the primary Play/Pause and track controls precede tone suggestions; errors still lead. Artist and Song labels stay with their fields. Batch summaries distinguish failures from completion and user stops, including the not-started count.
- **Tuner / Analyzer:** big note plus localized tune-up/down/in-tune instruction, neutral held/silent state; the identical 110 Hz input reads A2. Tests cover ±4.99 and exactly ±5 cents in EN/PT. Analyzer groups signal, time and hold; at the tested 374/600 pt content widths it takes two rows in both languages, one at 1000. Scope/spectrum still get the same signal.
- **Settings / Spotify / dialogs:** searchable section destinations (both languages including accents, e.g. “volume”, “tema”, “latência”), Enter/clear/no-match. Only destinations are filtered; the audio error and Retry stay in the page. Selected device names truncate without changing underlying names. Spotify has a readable signed-out card, a compact source menu and a vertical playlist pane on wide screens. TONE3000 feedback uses semantic error/warning/success colors. No auth changes.

## Evidence and reproduction

From the worktree root, `python3 ../uiux-out/measure_pairs.py` reproduces the WCAG and pixel tables from the baseline/branch CSS and PNGs. `contact_sheets.py before` and `contact_sheets.py after` in that output folder rebuild the inspection sheets. Useful pairs (same path suffix under `before/` and `after/`):

| Pair | What to look at |
|---|---|
| `en/dark-1280/pedals.png` | Four wider cards with 14 legible values; the switch states and pedal order are explicit. |
| `pt/light-390/add_menu.png` | Family names survive daylight and touch choices occupy full rows inside a bounded menu. |
| `pt/dark-720/analyzer.png` | Single-row master, recoverable device banner and grouped time base; score the same trace, not a different sample. |
| `pt/light-390/settings.png` | Searchable index and the Retry action visible sooner; room for device rows. |
| `pt/light-720/tuner.png` | Read “Afinada” at a distance and see the contrasting frets/strings. |
| `pt/light-390/{practice,practice_tools}.png` | Play before suggestions; the real trainer / hit map can be reached while the tab stays visible. |
| `pt/light-390/{tabs,transcribe}.png` | Named search action, local file alternatives and paired metadata fields. |
| `pt/light-390/spotify.png` | No clipped introduction; disclosure before the single connection action. |
| `en/light-390/batch.png` | A failed local command is no longer a pale red explanation beneath “done”. |
| `en/dark-720/shortcuts.png` | Key and explanation share a row when room allows. |

The extra `{before,after}-interactions/{en,pt}/{add_menu,knob_drag,shortcuts}.png` pairs execute the actual Add Phaser → drag Rate → F1 path (12 additional PNGs total). No images, data or private tools are committed.

Commands (Rust 1.100.0 + the normal shared cargo wrapper; installed ALSA is required). To reproduce the baseline without checking out another branch, extract `git archive 319ac4c` into your **own scratch directory**, overlay the branch's `tools/ui_snapshots` driver and the `ui-snapshots` feature/re-export only. The latter exposes the existing batch view to the tool, not to shipping builds. No baseline UI implementation is replaced.

```bash
export PKG_CONFIG_PATH="$HOME/.local/alsa-dev/usr/lib/x86_64-linux-gnu/pkgconfig"
cargo check --release --locked --offline --workspace --exclude guitar_android
cargo build --release --locked --offline --workspace --exclude guitar_android
cargo test --release --locked --offline --workspace --exclude guitar_android
# For each source tree, set STAGE=before or after. Use its own scratch settings.
cd tools/ui_snapshots
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json LP_NUM_THREADS=2
cargo build --locked --offline
for lang in en pt; do
  for filter in matrix batch-error; do
    GVA_SNAPSHOT_LANG="$lang" "${CARGO_TARGET_DIR:-target}/debug/ui_snapshots" \
      "$HOME/gva_agents/uiux-out/$STAGE/$lang" "$filter"
  done
done
```

Release workspace build succeeded. Final full suite: **446 passed, 0 failed, 15 ignored** (benchmarks); earlier `frontend::` filtered runs passed 157 and then 161 as controls landed. `site_colors_match_the_palette` passes. `release-verified.log` records the final run. All project verification uses the root workspace, not standalone `guitar_core`. Local tests use scratch XDG config/data. The matrix asserts Add contains Phaser, the tab actually loaded, and both Loop and Practice panels exist; it does not need OAuth, YouTube, a SoundFont or an audio stream.

## Remaining work, in priority order

1. After merging the feature branches, check their new controls at the same breakpoints and at 150–200% UI scale. The active master recorder/dirty preset combination can still wrap on a very small viewport. Remaining MIDI binding and secondary dialog controls are not a universal 48×48 guarantee. Run on an actual Android device with TalkBack, long press and soft keyboard. APK/native device builds were not verified here (no configured Android SDK/NDK); phone PNGs are offscreen desktop renders, not an emulator.
2. Expand the Spotify fixture to filled signed-in lists with very long names/artwork and the practice fixture to long track names with source/solo/show together. Signed-in layout was unit-tested without credentials; OAuth, external service calls, live hardware and a real paid playback session were deliberately not exercised.
3. Do a human contrast/focus pass on music notation, custom chart grid text and third-party artwork, outside the shared ink contract. The duplicate no-SoundFont explanations and remaining tiny noninteractive badges can be consolidated after the other UI branches merge.

Merge notes: shared edits in `frontend/gui.rs` are confined to shell and feedback, `ui/pedals.rs` to card chrome, `tab_player.rs` to layout. `guitar_core/Cargo.toml` and `frontend/mod.rs` add **only** a tool-gated export; no change to normal default features. `site/assets/css/site.css` mirrors the palette. Do not regenerate the project's promotional assets from the no-device audit images.

Suggested CHANGELOG: “Read pedal values without hovering, adjust knobs with the keyboard, and see bypass and tuning state in words. Higher-contrast themes, touch-friendly playback and preset controls, and searchable Settings work across phone, tablet and desktop.”

ROADMAP status: visual system, responsive shell and primary page pass implemented and measured; post-merge mobile accessibility and signed-in/live-device validation remain. Promo scene to add after merge: load Metal High Gain, linger on Gain and the unhovered readouts, switch one pedal to Bypassed, then cut to the A2 in-tune instruction and the phone Settings search. Use a clean offline output, not the failure banner.
