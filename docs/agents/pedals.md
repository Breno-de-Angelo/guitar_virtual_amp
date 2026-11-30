# Pedal palette — agent/pedals

In progress on the 2026-11-30 worktree. Scope: new mono pedals, their board controls, factory sounds and offline evidence. No new dependencies. Existing pedal variants and presets keep their meanings.

- First slice: Envelope Filter responds to pick strength, not an LFO. Tape Echo has saturating record gain, a moving playback head and successively darker repeats. Both preserve DSP history on live knob edits.
- Fuzz adds two clipping stages, a smoothed bias control and a scooped tone blend. Harmonic Tremolo alternates lows and highs around a player-adjustable crossover. The metronome's existing note-value sync also sets Harmonic Tremolo rate and Tape Echo time within their supported ranges.
- Presets: Velvet Fuzz, Touch Funk, Tidal Tremolo. Added the factory generator recipes and tests for preset compatibility, reset, modulation and envelope response. Workspace verification is queued. WAVs and PNGs go to `~/gva_agents/pedals-out/`, not git.
- Build environment: `export PKG_CONFIG_PATH="$HOME/.local/alsa-dev/usr/lib/x86_64-linux-gnu/pkgconfig" CARGO_BUILD_JOBS=6` before invoking the serialized `cargo` wrapper. Baseline `cargo check --release --locked --offline --workspace --exclude guitar_android` passed.

Final measurements, verification and proposed release notes will be recorded here.
