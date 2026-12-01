# User guide

What every part of Guitar Virtual Amp does, and how to use it. To install the app, see the
[download page](https://breno-de-angelo.github.io/guitar_virtual_amp/). Automatic tablature has
its own guide, [transcription.md](transcription.md), and the TONE3000 and Spotify setup is in
[integrations.md](integrations.md).

## Features

- **24 effect pedals**, chained in any order: amp, cabinet, chorus, compressor, delay,
  distortion, envelope filter, EQ, flanger, fuzz, harmonic tremolo, looper, low-pass filter,
  NAM model, noise gate, octaver, parametric EQ, phaser, pitch shifter, reverb, spring reverb,
  tape echo, tremolo and wah.
- **NAM Model pedal** that runs [Neural Amp Modeler](https://www.neuralampmodeler.com/) captures
  (`.nam` WaveNet and LSTM captures, A1 and most A2 files) through the pure-Rust [nam-rs](https://github.com/OpenSauce/nam-rs)
  runtime, with input/output gain and loudness normalization.
- **TONE3000 integration** (Powered by [TONE3000](https://www.tone3000.com)): sign in, pick NAM
  captures and IRs from your favorites, uploads, downloads, trending and latest tones, or browse
  the whole catalog, and load them straight into the NAM Model or Cabinet pedal. See [integrations.md](integrations.md).
- **Cabinet simulator** that convolves the signal with a speaker impulse response (any `.wav` IR),
  using partitioned convolution so latency stays at one block regardless of IR length.
- **Stompbox pedalboard**: each pedal is a card with knobs, a bypass LED and a footswitch,
  colored by effect family. Add pedals from a menu grouped by family (they land in the usual
  signal-chain order), drag them to reorder, duplicate, reset or collapse them, flip between two
  sounds with **A/B**, and undo/redo every edit (Ctrl+Z / Ctrl+Shift+Z).
- **25 factory presets** (clean jazz, blues crunch, metal djent, shoegaze wall, surf tank, velvet fuzz, …),
  plus saving and loading your own, with search, song/artist tags and a **setlist** you walk with
  the top-bar arrows, PageUp/PageDown or a MIDI footswitch. The Presets page keeps your presets,
  the tones estimated from transcribed songs (grouped by song) and the factory ones apart, and
  factory and estimated presets carry a badge wherever they're listed together.
- **Tuner** based on the YIN pitch-detection algorithm: needle, string targets for 15 tunings
  (drop D, half step down, open G, 7-string, bass...) or the open tab's tuning, adjustable A4
  reference, and a fretboard showing where the note is. Sample-accurate **metronome** with an
  accented first beat, click volume and tap tempo, and one-click delay/tremolo sync to
  quarter, eighth, dotted-eighth or triplet notes.
- **Master section**: input and output level meters with clip lights, input gain, master volume
  and mute in the top bar; the app warns when the input clips.
- **Recorder**: record the processed guitar (or everything you hear) to WAV with one button. Guitar
  takes also keep the dry DI, so you can **re-amp** a take through the current pedalboard into a new
  file without replacing the original.
- **Looper** pedal: a base loop plus three overdubs with per-layer level, mute and undo/redo, takes of
  1, 2 or 4 bars that can start on the next downbeat, reverse and half-speed, and WAV export. Loops
  live only for the session: export before quitting.
- **Sound check** on first run (and from Settings or F1): language, guitar input and channel, a quiet
  speaker test, a measured buffer size, optional practice latency calibration and five starter tones.
- **MIDI footswitches and expression pedals** (desktop): a profile per device with MIDI learn for
  pedal bypass, next/previous preset, banked setlist slots by program change, mute, tap tempo,
  metronome, looper and master volume; latching or momentary switches, ranged expression on pedal
  knobs, levels and tempo, MIDI clock for the metronome, delay and tremolo, and JSON profile export.
- **Analyzer** page: a triggered oscilloscope (a held note stands still) and a log-frequency
  spectrum in dBFS with peak hold and freeze, of the dry guitar or the processed one.
- **Dark, light or system theme** and UI scaling; on narrow screens (phones) the navigation moves
  to a bottom bar and controls grow to touch size.
- **Tab player** (an open Songsterr-style view): opens Guitar Pro files (GP3, GP4, GP5, GPX, GP7/8),
  draws the tablature with a playback cursor (bends as arrows with their height: ¼, ½,
  full, 1½...; pre-bends and releases; slides into, between and off notes; P.M. and L.R.
  runs; natural, artificial, pinch and tapped harmonics; tapping; ghost notes), and plays it with a SoundFont synthesizer
  that plays those techniques too (bends, slides and vibrato by pitch bend, softer hammer-ons,
  taps and ghost notes, harmonics at their pitch)
  (per-track mute/solo, speed control) and/or an original recording (mp3, ogg, flac, wav, m4a)
  aligned to the score. Guitar Pro 8 embedded audio and sync points are used automatically;
  for other files you mark where bar 1 starts and, optionally, correct the tempo. The song
  plays through the same output as your processed guitar, so you can mute a track and play it
  yourself. The synth needs a `.sf2` SoundFont (e.g. FluidR3_GM, GeneralUser GS): it picks up
  common system install paths or any file in `<data dir>/guitar_virtual_amp/soundfonts/`, or
  you can choose one in the UI.
- **Practice mode** in the tab player: while the song plays, it listens to your guitar and
  colors each note of the selected track green (right) or red (wrong or missing), with an
  accuracy score and streak, a per-bar heat map, the bars that need work (one click loops them)
  and your best result per tab. **Loop** any range of bars (Shift+click a bar to extend it), add
  a count-in, and let the **speed trainer** start slow and speed up after every good pass.
  **Latency calibration** on the Settings page measures the real round trip with a pulse through
  your speakers and microphone (or a loopback cable). It checks pitch (chords included) within a timing tolerance,
  compensating the audio latency. Octave errors and the same note on another string count
  as right, but a note written as a new pick needs a new attack: a string still ringing from
  the previous beat is a miss. Each attack shows how early or late it was, and muted chugs are
  scored by rhythm. Optional checks grade bends, slides, vibrato, harmonics, dead and ghost
  notes and legato; bass tracks are checked in the written octave, and drum tracks are played
  on a pad, a microphone, the J key or by touch.
- **Tone suggestion** for the selected tab track: your own presets tagged with the song or
  artist, plus a factory preset picked from the track's instrument, name, tuning and palm
  muting. It's a starting point, not a copy of the recorded tone.
  For GP6-8 files the track's own amp and effects can be applied to the pedalboard as an
  undoable edit (opening a tab never changes the board by itself).
- **Tab editor**: on a paused GP5 tab, correct frets, fingering, rhythm and techniques with
  undo/redo, then save a separate, numbered GP5 that keeps the recording in sync. Files with
  content the editor can't keep are refused rather than saved with losses.
- **Automatic tablature** from your own audio files, offline: BS-RoFormer or Demucs separates
  the instruments, an optional lead/rhythm model takes the solo guitar out of the guitar stem,
  guitars on different sides of the stereo mix become separate tracks, piano, strings/synth
  and the vocal melody get tracks of their own when the song has them, a
  guitar-trained model (or Basic Pitch) transcribes the notes, the pitch contour marks bends
  (with their height), vibrato, slides and hammer-ons, the timbre marks palm mutes and natural
  harmonics, Beat This! finds beats and bars (the meter may change), and
  the app picks rhythms, strings and frets, then saves a Guitar Pro 5 file into a local tab
  repository. See [transcription.md](transcription.md).
- **Spotify** page: connect your account, browse your playlists, play a track on your Spotify
  app (Spotify Connect, Premium required) and open the matching tab from your own folder of
  Guitar Pro files (matched by file name, or linked by hand). See [integrations.md](integrations.md).
- **Device selection and buffer-size control** from the UI (32 to 4096 frames), to trade
  latency against stability on your hardware.

## Using the app

The pages are on the left (or at the bottom on a phone): **Pedals**, **Presets**, **Tuner**
(with the metronome), **Tabs**, **Spotify**, **Analyzer** and **Settings** (audio devices and
buffer, levels, latency calibration, theme, MIDI, recordings). Without a working audio device
the app still opens, with a banner and a Retry button.

Keyboard shortcuts (F1 shows them in the app):

| Keys | Action |
| --- | --- |
| Ctrl+Z / Ctrl+Shift+Z (Ctrl+Y) | Undo / redo pedal edits |
| 1 … 9 | Bypass / enable pedal 1-9 |
| PageUp / PageDown | Previous / next preset (setlist) |
| Ctrl+S | Save the loaded user preset |
| M / T / K / L | Mute, tap tempo, metronome on/off, looper record/play/overdub |
| Ctrl+R | Start / stop recording |
| Space | Play / pause the tab (Tabs page) |
| Ctrl+1 … Ctrl+7 | Switch page |

Knobs: drag up/down or scroll the mouse wheel over them (Shift for fine steps), double-click to reset, right-click to type a value.

MIDI (Settings → MIDI controller): pick the input port, press **Learn** next to an action and
press the footswitch. Footswitch CCs toggle on press (value ≥ 64); an expression pedal bound to
master volume uses every value. Recordings go to `<data dir>/guitar_virtual_amp/recordings/`.
