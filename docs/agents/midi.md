# MIDI foot controller — agent/midi

Worktree: `~/gva_agents/midi`; evidence/logs: `~/gva_agents/midi-out`. No external data, models or new dependencies. Work in progress; this file is the merge handoff.

- Typed catalog of 59 native-unit rotary targets on the 18 existing pedals, keyed by pedal kind *and* chain slot. An expression binding cannot accidentally turn a different kind of pedal's knob after a preset change.
- Continuous changes no longer rebuild unchanged DSP slots; cabinet mix keeps the loaded IR, delay keeps its history, wah its filter memory and tremolo its phase. Chain-length changes still rebuild. See `shared/midi/knob.rs` and the impulse/regression tests under `backend/pedals`.
- A bounded timestamped inbox decodes running status, releases and interleaved real-time bytes. Settings monitors input and enumerates, opens and closes devices off the frame thread. A distinct inbox and generation per connection prevent stale packets from crossing hot-plug or port switches. A seeded comparison for the 24 PPQN estimator is in `shared/midi/wire.rs`.
- Integration of profiles, expression, transport, editor and final workspace verification are in progress.
