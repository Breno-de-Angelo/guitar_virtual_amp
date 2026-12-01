# UI snapshots

Renders every page of the app offscreen to PNG files, at desktop (1280 × 820) and phone
(390 × 844) sizes, in dark and light themes, plus a few interactions (the add-pedal menu, a knob
drag, the F1 shortcuts window), and the Tabs and Presets pages with a seeded library
(`tabs_library`, `tabs_search`, `presets_library`: own, estimated and factory presets, a tab folder
and a transcribed tab). Use it to look at UI changes without running the app with live
audio. It uses `egui_kittest` with wgpu, so it needs a GPU driver (Vulkan or GL) but no window.

```bash
cd tools/ui_snapshots
cargo run                                # all shots into snapshots/
cargo run -- /tmp/shots tuner            # only shots whose name contains "tuner"
cargo run -- /tmp/matrix-en matrix       # every page + form, F1 and practice; dark/light, 390/720/1280 pt
GVA_SNAPSHOT_LANG=pt cargo run -- /tmp/matrix-pt matrix   # identical local fixtures in Portuguese
cargo run -- /tmp/matrix-en batch-error  # real batch failure panel; offline, both themes and all three widths
GVA_SNAPSHOT_TAB=/path/song.gp5 cargo run -- snapshots tabs_loaded   # tab, notation and both views
GVA_SNAPSHOT_LANG=pt cargo run -- /tmp/shots_pt          # in Portuguese (default English)
cargo run -- /tmp/matrix_en matrix                       # 7 pages × 2 themes × 2 sizes
GVA_SNAPSHOT_LANG=pt cargo run -- /tmp/matrix_pt matrix   # the same 28 page states in Portuguese
cargo run -- /tmp/dense tabs_dense                       # original 16th-note GP5, 2 themes × 2 sizes
cargo run -- /tmp/form transcribe_form                    # expanded form and model warnings at both sizes
cargo run -- /tmp/missing tabs_unavailable                # disconnected library folder, not an empty library
cargo run -- /tmp/audio-loss stream_loss                   # live callback error and Retry, 2 themes × 2 sizes
cargo run -- /tmp/site_en site            # the download page's screenshots (see docs/releasing.md)
GVA_SNAPSHOT_YOUTUBE="metallica one" GVA_YTDLP=/path/to/yt-dlp cargo run -- snapshots transcribe_youtube  # network
```

On Linux the build needs the ALSA headers, like the app.

The app runs with no audio devices, and the tool points `XDG_CONFIG_HOME`/`XDG_DATA_HOME` at a
temporary folder, so your real settings and presets are never read or written. This folder is
its own Cargo workspace (it isn't a member of the root one), so `cargo build --workspace` at the
repo root doesn't compile wgpu.
