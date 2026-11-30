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

## Build environment

Laptop wrapper serializes heavy Cargo commands. Installed ALSA pkg-config data is at `$HOME/.local/alsa-dev/usr/lib/x86_64-linux-gnu/pkgconfig` (not on the default path). Rust cache was built with 1.100.0; default compiler is 1.100.1. The read-only offscreen driver smoke test succeeded with `VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json LP_NUM_THREADS=2`. `driver-smoke/` is from an older binary and is **not** comparison evidence.
