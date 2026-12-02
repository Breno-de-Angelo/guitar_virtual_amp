# Changelog

What changed in each release of Guitar Virtual Amp, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and versions follow
[Semantic Versioning](https://semver.org/). Add entries under **Unreleased** as changes land;
`scripts/release.py` turns that section into the release notes (see `docs/releasing.md`).

## [Unreleased]
### Added
- Six new pedals (24 in total): Fuzz, pick-sensitive Envelope Filter, Harmonic Tremolo,
  Tape Echo, Spring Reverb and an interactive two-band Parametric EQ, plus five factory
  presets that use them (25 in total). Tape Echo time and Harmonic Tremolo rate can follow
  the metronome.
- First-run Sound check: language, guitar input, a quiet speaker test, a measured buffer
  size, optional practice latency calibration and five starter tones. Pause and resume it
  from Settings or F1; it also works offline. The guitar input channel is remembered per
  interface, and when another jack has the signal Sound check offers to switch to it.
- Looper: four layers with per-layer level, mute and undo/redo, takes of 1, 2 or 4 bars
  that can start on the next downbeat, reverse and half-speed playback, and 16/24-bit WAV
  export. The recorder saves paired DI and processed takes; re-amp a DI through the current
  pedalboard into a new file without replacing either original.
- MIDI profiles per device with MIDI learn: banked setlist changes, latching or momentary
  switches, ranged expression on pedal knobs, levels and tempo, and clock-synced
  metronome, delay and tremolo. Monitor incoming messages, release held controls when the
  MIDI heartbeat is lost, and transfer profiles as JSON.
- Practice: a fresh pick is told apart from a ringing note, muted chugs are scored by
  rhythm, and every attack shows how early or late it was. Review a loop pass's timing
  spread and your recent runs note by note, including near misses with their offset, loop
  the bar that was furthest off the beat (even in a 100% run) and compare timing on the
  same notes after each retry.
- Practice can optionally check bends and releases, slides, vibrato, harmonics, dead and
  ghost notes and legato, grading the clean guitar while you hear and record the
  pedalboard. See a technique score, bend timing and height, vibrato rate and depth with a
  playing cue, and retry a missed gesture in one click without resetting the score.
- Practice bass in the written octave, or follow a drum track with a pad, a microphone,
  the J key or touch, with early/late timing per kick/snare/hi-hat lane. Drum runs are
  saved to the practice history. Microphone users can reduce the tab playback that leaks
  from the speakers into practice scoring, and use the measured speaker-to-mic delay to
  correct practice timing.
- Tab editor: correct frets, fingering, rhythm and techniques on the Tabs page, undo
  mistakes and save a separate playable GP5 with the recording still in sync.
- Apply a GP6-8 track's amp and effect settings to the live pedalboard from the Tabs page,
  inspect which effects were mapped or skipped, and save it as your own song preset.
  Opening a tab never replaces the board by itself.
- Spotify: browse Liked Songs, filter to songs with a Guitar Pro tab on disk, search tracks
  or artists, queue tracks without interrupting playback, see repeated songs in their
  queue positions and move playback between Spotify Connect devices. Older logins can
  grant the new library permission without losing queue and recent-track access.
- Transcription: an optional vocal model mix and a direct lead-vocal model give cleaner
  lead/backing vocal tracks when those local models are installed.
- Transcription: a drum track, "Bateria (IA)", with kick, snare and hi-hat from the
  separated drum stem (F1 0.80, 0.78 and 0.59 on 111 MoisesDB songs). It plays on the
  synth's drum kit and its isolated audio can be heard as "original".
### Changed
- Transcription no longer asks which instruments to transcribe. With a separator, each
  instrument (guitar, bass, drums, vocals, piano, other) gets tracks when it plays close
  to the mix's level for long enough in the song; piano and "other" need a longer part,
  so bleed no longer becomes a strings/synth track (right in 207 of 222 MoisesDB songs,
  against 200 before). Without a separator, guitar and bass come from the mix as before.
  The CLI's `--no-guitar`, `--no-bass`, `--no-drums` and `--no-others` only skip
  instruments.
- Pedal values are visible without hovering, knobs can be adjusted with the keyboard, and
  bypass and tuning state are written out in words. Higher-contrast themes, larger touch
  targets for playback and preset controls, and a search box on the Settings page.
- Live knob edits keep pedal tails instead of rebuilding the pedal.
- Estimated tones from recordings fit the reverb and the matching cabinet more closely,
  and saved match cabinets no longer clip the pedalboard's output.
- Transcription after a lead/rhythm split recovers weak guitar attacks on the rhythm part,
  and a wrong Drop D guess is less likely.
- Faster tab search in large libraries, low-B bass tuning and phone layouts that fit the
  screen.
### Fixed
- Preset, setlist, settings and tab saves no longer overwrite or lose files when a save is
  interrupted or a name collides; an unreadable settings file is kept for recovery.
- An audio interface unplugged during a take stops the recording with the audio captured
  so far and shows which side failed, with a Retry button.
- MIDI tap tempo uses the time the footswitch was pressed, not the time the UI read it.
- Multi-tap delays with long times (up to 2 s) no longer go silent.
- Transcription: when the lead/rhythm split finds no separate solo, the guitar track is
  transcribed from the whole guitar stem, so the fills the split had moved out of the
  rhythm part are no longer missing from the tab.
- Practice judging of hammer-ons, pull-offs and legato slides stays in time when the
  backing track's sync changes tempo inside the gesture.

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
