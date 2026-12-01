<p align="center"><img src="packaging/icons/128x128.png" width="96" height="96" alt=""></p>

<h1 align="center">Guitar Virtual Amp</h1>

<p align="center">
A free, open-source guitar rig for Windows, macOS, Linux and Android: effect pedals, NAM captures,
a tuner and a Guitar Pro tab player that listens to you practice.
</p>

<p align="center">
<a href="https://breno-de-angelo.github.io/guitar_virtual_amp/"><b>Download</b></a> ·
<a href="docs/user-guide.md">User guide</a> ·
<a href="CHANGELOG.md">Changelog</a> ·
<a href="https://github.com/Breno-de-Angelo/guitar_virtual_amp/releases">Releases</a>
</p>

<p align="center">
<a href="https://breno-de-angelo.github.io/guitar_virtual_amp/assets/video/tour.mp4">
<img src="docs/tour.png" width="720" alt="Watch the 70-second tour of the app">
</a>
</p>

## Features

- **24 effect pedals** in any order, as stompboxes with knobs and footswitches, with A/B and undo.
- **NAM captures and speaker IRs**, loaded from disk or browsed on [TONE3000](https://www.tone3000.com).
- **25 factory presets** plus your own, tagged by song, and setlists for MIDI footswitches.
- **Tuner and metronome**, a four-layer **looper**, a recorder that keeps the DI for re-amping,
  oscilloscope and spectrum, and a first-run **Sound check** for the input, speakers and buffer.
- **Tab player** for Guitar Pro files (GP3 to GP8): tab and notation, synth or original recording,
  loops, a speed trainer and a **practice mode** that marks every note you play right or wrong,
  shows how early or late each attack was and can check bends, slides and vibrato; bass and drum
  tracks too. Correct a tab in the **tab editor** and save it as a new GP5.
- **Automatic tablature** from an audio file or a YouTube search, offline.
- English and Portuguese, dark and light themes, a phone layout with touch-size controls.

The [user guide](docs/user-guide.md) describes every page, the keyboard shortcuts and MIDI.

## Install

Get the installer for your system on the
[download page](https://breno-de-angelo.github.io/guitar_virtual_amp/), or any file from the
[latest release](https://github.com/Breno-de-Angelo/guitar_virtual_amp/releases/latest). The
installers aren't signed with paid certificates yet, so Windows and macOS ask for one extra click
the first time; the download page shows where.

## Build and run

Needs a recent stable Rust toolchain, and on Linux the ALSA headers (`libasound2-dev` on
Debian/Ubuntu).

```bash
cargo run --release -p guitar_desktop                 # the desktop app
cargo test --workspace --exclude guitar_android       # the tests (always at workspace level)
cargo apk build -p guitar_android                     # Android, with cargo-apk (min SDK 26)
```

`cargo run --release -p guitar_desktop --bin bench_pedal_chain` checks that the full pedal chain
fits the real-time budget (20.8 µs per sample at 48 kHz; `NAM_MODEL=<file.nam>` adds a capture).
TONE3000 and Spotify need client IDs: see [docs/integrations.md](docs/integrations.md).
Automatic tablature works out of the box with the bundled model, and better with the optional
separators and models in [docs/transcription.md](docs/transcription.md).

## Development

| Crate | Purpose |
| --- | --- |
| `guitar_core` | Audio pipeline, DSP and pedals, egui UI, presets, tabs and transcription |
| `guitar_desktop` | Desktop app, plus helper binaries (batch `transcribe`, DSP benchmark, preset generator...) |
| `guitar_android` | Android `NativeActivity` entry point |

Audio runs at 48 kHz through two [cpal](https://github.com/RustAudio/cpal) streams; each sample
goes through a chain of stateful pedals, and the [egui](https://github.com/emilk/egui) UI talks
to the audio thread only through channels, so editing never blocks audio.

- [CLAUDE.md](CLAUDE.md): architecture and conventions, module by module.
- [docs/style-guide.md](docs/style-guide.md): colors, type and layout of the app and the site.
- [docs/releasing.md](docs/releasing.md): versions, `scripts/release.py`, the installers and the
  download page.
- [ROADMAP.md](ROADMAP.md): what's done and what's next.
- `tools/ui_snapshots` renders every page offscreen to PNG; `tools/promo_video` renders the
  video above from `storyboard.toml`.
- `docs/papers/`: the research notes on tablature transcription and tone estimation.

## License

Copyright (C) 2025-2026 Breno de Angelo.

This program is free software: you can redistribute it and/or modify it under the terms of the
GNU General Public License as published by the Free Software Foundation, either version 3 of the
License, or (at your option) any later version. See [LICENSE](LICENSE).

Bundled and optional third-party models keep their own licenses: Basic Pitch (Apache-2.0, see
`guitar_core/assets/models/`), the GAPS guitar model and Beat This! (MIT), Demucs and MSST (MIT).
The BS-RoFormer SW checkpoint, the lead/rhythm guitar Mel-Band RoFormer (listra92) and the
lead/backing vocals (karaoke) Mel-Band RoFormer (aufr33, viperx), both from the
noblebarkrr/mvsepless_resources collection, state no license (they come from community
mirrors): they are downloaded for local, personal use only and must not be bundled or
redistributed.
