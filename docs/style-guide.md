# Style guide: the pilot-light pedalboard

The main job is playing an instrument, not operating a mixer with a mouse. A player should be able to glance at the chain and read a setting, see which way to tune, and get back to the score. Preserve the warm pilot light, restrained surfaces, signal-chain order and family stripes in both themes. Use English and Brazilian Portuguese in the same layout; never translate a saved preset identifier or a label printed on the gear.

`guitar_core/src/frontend/style.rs` implements the tokens. The app and `site/assets/css/site.css` share palette values, checked by `site_colors_match_the_palette`. The previous look can be compared at `319ac4c`; these are refinements to the existing tokens, not a second system theme or a settings migration. System/Dark/Light and the existing UI scale choices still work.

## Surfaces, ink and signal

| Role | Dark | Light | Use |
|---|---|---|---|
| `background` | `#161619` | `#F4F3F0` | Page canvas |
| `panel` | `#1E1E22` | `#EAE8E4` | Master, rail, menu, bypassed card |
| `card` / `card_stroke` | `#28282D` / `#3C3C44` | `#FCFCFA` / `#CDCAC4` | Raised content and quiet decorative dividers |
| `control` / `control_stroke` | `#3A3A40` / `#868691` | `#D7D4CE` / `#78736B` | Interactive fill and functional outline |
| Field | `#0C0C0E` | `#E8E6E2` | Recessed edit surface |
| `text` / `text_dim` | `#E1E1E6` / `#ABABB4` | `#1E1E22` / `#54545D` | Primary and secondary ink. A hint is readable text, not a disabled label. |
| `accent` / `on_accent` | `#FFAA3C` / `#1E160A` | `#814400` / `#FFFFFF` | Solid primary action or selected rail destination, with contrasting ink |
| `selected` | `#47351F` | `#F6E5CE` | Opaque tonal selection, hover or press; use accent or text ink, not `on_accent` |
| `ok` / `warn` / `danger` | `#5AD26E` / `#F0C846` / `#FF8581` | `#156332` / `#785500` / `#AC2528` | Success, attention, failure. Always add a word, number, shape or action. |
| `led_on` / `led_off` | `#FF4632` / `#462828` | `#E6281E` / `#C8B4B4` | Literal hardware lamps, not text inks |

Use `Palette::category` for Dynamics (blue), Filter/EQ (violet), Drive (red-orange), Amp/Cabinet (ochre), Modulation (teal), Pitch (pink), Delay/Reverb (indigo) and Utility (gray). Daylight inks are independently chosen, not merely darker stripes. Signal meters run green through −12 dBFS, yellow through −3, red above; their held peak and two-second clip lamp are independent of the label. Keep IN/OUT outside the colored trace.

The WCAG 2.2 relative-luminance test in `style.rs` checks both themes: 4.5:1 minimum for normal, secondary, accent, status and all eight family text inks on each of page, panel, card, control, field and tonal selection. Solid accent has a separate `on_accent` pairing. Functional boundaries/focus need 3:1; decorative card dividers do not. Don't use `gamma_multiply` as a substitute for readable secondary text. Native disabled controls use egui's disabled opacity; place the reason and recovery action in enabled text beside them. A bypassed pedal is still editable and must not be styled like a disabled control.

## Type, space and navigation

- Readout 44 pt for a note or BPM; page title 20, section 18, body/button 14, caption/value 12. Fixed-width digits for changing values; proportions for names. Reserve larger copy for a decision (e.g. tune up/down), not every label.
- Use 4/8/12/16/24 pt space. Native compact controls retain 8 × 4 pt padding, 8 × 6 item spacing. Cards: 8 pt radius and 12 pt inner margin; controls 5, menus 6. Use a border for surfaces and the existing shadow for floating windows; don't shadow every button.
- At <720 pt use the bottom bar and aim for 48 × 48 pt targets (Material; also above Apple's 44 pt). Glyphs can stay small inside the target. Desktop uses a rail and 24 pt tall native controls. Decide **content** layout using the space remaining after the rail, not physical window width. Compact master and full master therefore have a different breakpoint from navigation.
- Pedals: one full-width card per phone row; grid slots 212–256 pt on desktop. Break up large horizontal groups by task. egui cannot wrap a group whose width it only learns after painting; use explicit rows or a bounded menu. Test at 390, exactly 720, and 1280, not just a big monitor.
- Keyboard follows visible reading order. Selected is persistent state; focus marks where the next key goes. Use a 2 pt outline on custom controls even when already selected. Use `style::icon_button` for a small standalone toolbar icon with a localized name/hint. Use only supported egui font glyphs, not `→ ↑ ✓ ● ♭` (use `➡ ⬆ ✔ ⚫ b` or words). Icons must not be the only way to understand a high-impact state.

## Component recipes

| Component | Contract |
|---|---|
| Buttons | One solid primary action per task (`style::primary_button`; e.g. Add pedal). Secondary actions use the control surface. Use danger plus an explicit verb for destructive actions; require the existing inline confirmations, never change what is being confirmed. |
| Toggle / tab chip | Use one stable label and a selected treatment; for bypass and tuning add state text, not just a red/green light. Keep keyboard focus distinct. Stacked or compact choices are better than clipped translated text. |
| Knob | 270° sweep and index line, bipolar arc from zero, with name **and** value/unit below even when not hovered. Drag or wheel; Shift is finer on continuous values. Left/Right when focused, double-click reset, right-click to type. Wheel over the pot must not scroll the board; log taper for time/frequency. |
| Slider | Name the controlled quantity. Keep units beside changing numbers. Reserve space for the timestamp before sizing a seek rail. Leave existing reset affordances discoverable. |
| Card / row | Name or title first, supporting metadata in `text_dim`. Reserve space for honest actions rather than eliding them. Truncated rows should expose the complete name on hover. Keep a star or overflow button independent of the main load target. |
| Dialog / form | Place labels with fields, not on a preceding row. Lead with the task, bound text measure and allow vertical scrolling. Keep confirmation and Cancel together; keyboard and touch should reach both. |
| Toast / persistent error | Toast near the lower corner, above bottom navigation, wrapped to the viewport, for transient feedback. Persistent device failures belong in the banner or Audio card with Retry/Settings. Don't replace a recoverable error with a log or toast alone. |
| Empty / waiting | Explain what is absent, why it matters, and show a next action: a starter chain, open a file, connect an account, or choose a SoundFont. A waiting spinner needs status text. Keep permission disclosures next to sign-in; don't read account data to decorate an empty state. |

Motion: changes of state should be legible in a still frame. No decorative blinking, moving lists or mandatory transitions. Meter peak decay, tuner hold, recording and beat indicators convey signal/time; don't delay controls to animate them. Keep any optional UI transition short (about 100–150 ms); don't introduce a new saved preference merely for an animation.

Verify with `cargo test --release --workspace --exclude guitar_android` and the `matrix` filter in `tools/ui_snapshots` (EN/PT, dark/light, three sizes). For the audit, measurements, exceptions and outstanding work see `docs/agents/uiux.md`.
