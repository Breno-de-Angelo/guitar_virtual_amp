# UI snapshots

Renders every page of the app offscreen to PNG files, at desktop (1280 × 820) and phone
(390 × 844) sizes, in dark and light themes, plus a few interactions (the add-pedal menu, a knob
drag, the F1 shortcuts window), and the Tabs and Presets pages with a seeded library
(`tabs_library`, `tabs_search`, `presets_library`: own, estimated and factory presets, a tab folder
and a transcribed tab). Use it to look at UI changes without running the app with live
audio. It uses `egui_kittest` with wgpu, so it needs a GPU driver (Vulkan or GL) but no window.

```bash
cd tools/ui_snapshots
cargo run                                # ordinary app shots into snapshots/
cargo run -- /tmp/shots tuner            # only shots whose name contains "tuner"
cargo run -- /tmp/matrix-en matrix       # every page + form, F1 and practice; dark/light, 390/720/1280 pt
GVA_SNAPSHOT_LANG=pt cargo run -- /tmp/matrix-pt matrix   # identical local fixtures in Portuguese
cargo run -- /tmp/matrix-en batch-error  # real batch failure panel; offline, both themes and all three widths
GVA_SNAPSHOT_TAB=/path/song.gp5 cargo run -- snapshots tabs_loaded   # tab, notation and both views
GVA_SNAPSHOT_LANG=pt cargo run -- /tmp/shots_pt          # in Portuguese (default English)
cargo run -- /tmp/pages_en uiux_matrix                   # 7 pages × 2 themes × 3 sizes (390, 720, 1280 pt; the app agent's QA set)
GVA_SNAPSHOT_LANG=pt cargo run -- /tmp/pages_pt uiux_matrix   # the same 42 page states in Portuguese
cargo run -- /tmp/dense tabs_dense                       # original 16th-note GP5, 2 themes × 2 sizes
cargo run -- /tmp/form transcribe_form                    # expanded form and model warnings at both sizes
cargo run -- /tmp/missing tabs_unavailable                # disconnected library folder, not an empty library
cargo run -- /tmp/audio-loss stream_loss                   # live callback error and Retry, 2 themes × 2 sizes
cargo run -- /tmp/site_en site            # the download page's screenshots (see docs/releasing.md)
cargo run -- /tmp/review spotify_extras    # local Spotify views, 2 themes × 3 sizes (wide, phone, 720)
cargo run -- /tmp/review midi              # MIDI learn in both languages, 2 themes × 3 sizes (wide, narrow, 720)
cargo run -- /tmp/review looper            # armed, layers and takes, 2 themes × 3 sizes (wide, phone, 720)
cargo run -- /tmp/review practice_inputs   # bass and drum studies and their settings at wide, phone and 720
cargo run -- /tmp/review technique         # also technique_dry, technique_release, technique_vibrato; wide, phone and 720
GVA_SNAPSHOT_YOUTUBE="metallica one" GVA_YTDLP=/path/to/yt-dlp cargo run -- snapshots transcribe_youtube  # network
```

## Setup wizard (opt-in)

From `tools/ui_snapshots`, render the 42 shots per language to the same directory. The names
include the language, so the two runs produce 84 distinct PNGs:

```bash
out=/tmp/gva-onboarding-shots
export CARGO_TARGET_DIR=/tmp/gva-ui-snapshots-target
GVA_SNAPSHOT_LANG=en cargo run --release --locked -- "$out" onboarding &&
GVA_SNAPSHOT_LANG=pt cargo run --release --locked -- "$out" onboarding
```

Each run covers devices, buffer, latency, starter tone and finish, plus a disconnected
view and a second devices view after clicking “Use input 2” on the stereo example (`01_routed`). Each view is captured in dark and light at 390x844, 720x820 and 1280x820, at one
pixel per point. `onboarding_<substring>` filters the portion of the PNG name after
`onboarding_` (without `.png`) *before* creating any app. For example:

```bash
# Only the six no-audio shots in English
GVA_SNAPSHOT_LANG=en cargo run --release --locked -- "$out" onboarding_no_audio
# Exactly one Portuguese phone shot
GVA_SNAPSHOT_LANG=pt cargo run --release --locked -- "$out" onboarding_03_latency_pt_light_390x844
```

Only `GVA_SNAPSHOT_LANG=pt` selects Portuguese; English is the default. To test a real, disconnected first launch rather than a staged snapshot, run `cargo run --release --locked -- "$out" onboarding_walkthrough`. It clicks through Later, restart, F1 resume, offline tone selection, finish to Tuner and reopening in Settings; it also checks the saved settings in the scratch config directory. Run it in both languages. `onboarding_save_error` uses a regular file in place of the scratch config directory and verifies that a failed save is visible without trapping the player. Matrix captures also check that the primary action and Later are fully inside the viewport. No tab, SoundFont,
YouTube search, or audio hardware is needed. An unmatched wizard filter exits nonzero.
The default run, `site`, and ordinary page filters do not include wizard shots.
The 720 pt captures carry `720` in their names (`720x820` for the wizard), so the
390/1280 names are unchanged and `onboarding_720x820` selects only that width.
Outside the default run (which includes the MIDI shots), the `720` width is limited to
`uiux_matrix`, `spotify_extras`, `midi`, `looper`, `onboarding`, `practice_inputs` and
the four `technique*` filters.

The renderer sets `AppSettings::onboarding_done = true` for all existing captures. Each wizard
shot instead starts a fresh `AudioApp` with `onboarding_done = false` and calls the single core
hook `pub fn show_onboarding_snapshot(&mut self, step: u8, no_audio: bool)` before the first
frame. `step` is one-based (1 devices, 2 buffer, 3 latency, 4 starter tone, 5 finish). With
`false`, the hook selects that step of the real wizard with a fixed, host-independent preview.
It must not open devices, start measurements or advance on a timer. With `true` (step 1 only), keep the actual
`AudioSetup::without_audio` stopped state, startup error and Retry UI. Show no enumerated
device names in that case; do not replace the error, feed a signal or simulate success.

On Linux the build needs the ALSA headers, like the app.

The app runs with no audio devices, and the tool points `XDG_CONFIG_HOME`/`XDG_DATA_HOME` at a
temporary folder, so your real settings and presets are never read or written. This folder is
its own Cargo workspace (it isn't a member of the root one), so `cargo build --workspace` at the
repo root doesn't compile wgpu.
