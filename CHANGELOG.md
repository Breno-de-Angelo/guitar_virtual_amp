# Changelog

What changed in each release of Guitar Virtual Amp, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and versions follow
[Semantic Versioning](https://semver.org/). Add entries under **Unreleased** as changes land;
`scripts/release.py` turns that section into the release notes (see `docs/releasing.md`).

## [Unreleased]

## [0.1.0] - 2026-11-29

First packaged release.

### Added
- Installers: Windows (per-user setup, no administrator rights), macOS (universal disk image
  for Apple silicon and Intel), Linux (AppImage and .deb) and Android (APK), built and
  published by GitHub Actions on every version tag.
- Download page on GitHub Pages with an **Install** button for the visitor's system.
- App icon, also used for the window, the taskbar and the Android launcher.
- 18 effect pedals with a stompbox pedalboard, A/B, undo/redo and 20 factory presets.
- NAM Model pedal and TONE3000 integration; cabinet IRs.
- Tuner, metronome, recorder, analyzer and MIDI footswitch control (desktop).
- Tab player for Guitar Pro files with practice mode, loops and a speed trainer.
- Automatic tablature from audio files, Spotify page, English and Portuguese UI.

### Changed
- The Windows release build no longer opens a console window behind the app.

[Unreleased]: https://github.com/Breno-de-Angelo/guitar_virtual_amp/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/Breno-de-Angelo/guitar_virtual_amp/releases/tag/v0.1.0
