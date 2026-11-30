# UI/UX handoff — `agent/uiux`

Baseline: `319ac4c`. Scope: visual/interaction design; no DSP, account, file format or saved preferences changes. No live devices, private tabs or accounts used. Evidence root: `~/gva_agents/uiux-out/`.

## Audit protocol and progress

`tools/ui_snapshots` now has a `matrix` filter. Each locale gets the same seven pages plus the Transcribe form, shortcuts and open Practice/Loop panels. It uses a seeded library, Metal High Gain, a generated original GP5 and 110 Hz synthetic tuner/analyzer input. Phone 390×844, first rail width 720×820, desktop 1280×820; dark and light, 1 px/pt. `GVA_SNAPSHOT_LANG=en|pt` selects language. The renderer runs offline with the no-device banner intentionally visible. No account sign-in, downloads or playback required. The baseline app source was frozen before edits to avoid comparing against a moving target.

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

Inspected all 120 baseline PNGs in ten contact sheets (`before-sheets/<view>.jpg`; each contains all 12 combinations). Actual screenshots: `before/{en,pt}/{dark,light}-{390,720,1280}/{pedals,presets,tuner,tabs,practice,spotify,analyzer,settings,transcribe,shortcuts}.png`.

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

Completed first workspace check and `cargo test --release --locked --offline --workspace --exclude guitar_android frontend::`: 157 passed, zero failed (before the final custom widget additions). Page changes are committed separately; complete workspace run and paired candidate review follow.

## Build environment

Laptop wrapper serializes heavy Cargo commands. Installed ALSA pkg-config data is at `$HOME/.local/alsa-dev/usr/lib/x86_64-linux-gnu/pkgconfig` (not on the default path). Rust cache was built with 1.100.0; default compiler is 1.100.1. The read-only offscreen driver smoke test succeeded with `VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json LP_NUM_THREADS=2`. `driver-smoke/` is from an older binary and is **not** comparison evidence.
