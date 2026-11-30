# RSE — tone from the tab file

Branch: `agent/rse`. Scope: suggest an editable live pedal chain for the selected track; never replace the player's board just because a tab was opened. Keep song/artist presets first and the GM suggestion as a fallback.

## Baseline (18:08 BRT)

The existing importer calls `guitarpro` 0.5.0. Its typed GPIF track has neither `RSE`, `Sounds` nor track `Automations`; no track can currently supply a pedal chain. The app instead calls `guess_tone` for a factory preset. GP6 BCFZ and GP7/8 ZIP require different extraction, but both contain `score.gpif`.

Read-only inventory: the nine original modern tabs under `~/gva_real/tabs` are GP6, with 46 tracks, 122 named effect slots across all four variations and 29 distinct gear IDs. The nine matching files in `~/gva_real/check` are copies/rewrites, **not** nine extra observations. Report and reproducer: `~/gva_agents/rse-out/rse_sample_inventory.{tsv,py}` (`python3 -B ~/gva_agents/rse-out/rse_sample_inventory.py`). Separately, the 172 GOAT `.gp` files under `~/.cache/gva_test/goat` are GP7.6: each has one sound with a `Path;Name;Role` automation reference and two bypassed effects. This is a useful negative control for fallback, not 172 independent rig designs. No song, score, IR or backing audio will be checked in.

## Import and mapping (18:22 BRT)

Implemented in-memory ZIP/BCFS/BCFZ extraction, GP6 opening rail and GP7/8 `Path;Name;Role` resolution, per-track mapped slots with bounded/defaulted knobs, and an audit record for bypass and unsupported effects. The importer now unpacks once, feeding both the existing note reader and the RSE reader; the selected sound's MIDI program is available to the fallback. The new direct `quick-xml` 0.42.0 and `zip` 9.8.2 references use existing locked versions. Synthetic fixture, mapping, embedded asset, truncation and offline-render tests are in place. Workspace verification is queued, not yet claimed.

## Tabs integration (18:28 BRT)

The Tabs tone row now keeps matching song/artist presets first, offers the file board as an explicit alternative, and only offers the GM guess when neither is usable. “Rig details” is tappable: it reports the sound, original slot names, mapped pedals, bypass and skips, also when the whole rig falls back. Applying affects the live guitar only. It uses normal pedalboard undo, detaches the previous preset, and prefills Save As with song, artist and track; nothing is automatically written as a user preset. Added an original one-bar GPIF fixture and a `file_tone` interaction in `tools/ui_snapshots` for both themes/sizes and languages.

Independent XML census of the GP6 originals (first rail of first variation only) found 115 named slots, 114 enabled; expect 44 nonempty boards. With mappings fixed, also identified a separate GP8.1.1 set (`~/.cache/gva_test/egset12`, 12 files) for validation; do not use its unseen IDs to improve reported coverage. Runtime counts/results still pending.

Environment: the stable rustup proxy updated from 1.100.0 to 1.100.1 during an isolated parser check. No project data was uploaded. To reuse 1.100.0 artifacts without changing the shared default, the matching toolchain was installed under `~/gva_agents/rse-out/rustup`; Cargo dependency resolution is offline and all heavy commands use the supplied wrapper.

## Verification protocol

The ignored `rse_local_coverage` test walks `.gp` and `.gpx` originals only (case-insensitive, skips symlinks). It counts *actionable file boards* as at least one enabled mapped opening slot; a bypassed slot stays off, unsupported slots don't become no-op pedals. For the same in-memory bytes it compares the pre-RSE importer with this importer, alternating order and timing parsing/conversion only. It checks the complete playback-event vector, bar occurrences, tuning, capo, drum flag, sync anchors and backing bytes, while allowing explicit GP7/8 Sound MIDI programs to replace guesses. No per-song data is printed. The synthetic render uses the same GM 27 guitar and a 110 Hz sine, 48 kHz/−20 dBFS RMS; it measures the 330 Hz harmonic relative to the fundamental over the settled last half-second.

## Release notes / promo

- CHANGELOG: On Tabs, apply a GP6–8 track's amp and effect settings to the live pedalboard. Inspect the mapped gear and skipped effects, or save your own song preset; opening the tab never changes the board automatically.
- ROADMAP: “Tone from the tab file” — opening sound implemented; not a Guitar Pro plug-in emulator. GP6 uses the first variation/rail; GP7/8 resolves the start-of-score sound, not later automation. No channel-strip, master bus, parallel routing, pickups, proprietary cabinet IRs or external models are loaded. Simple named speaker sizes use an explicit Low Pass approximation. An effect-only drum or bass track can also offer its *explicit* settings; non-guitar tracks do not get a fabricated GM suggestion.
- Promo scene to add: Open the original `Soundcheck` fixture; choose Guitar; inspect Stage amp (including the bypassed Screamer and skipped CustomEcho), apply, then cut to the pedalboard with the four editable slots. Show Undo or Save As. Use the `file_tone` snapshot scenario for framing.

The workspace release check passed at 18:47 BRT (11.74 s of Cargo work after the shared queue). The first check had stopped in `alsa-sys`: the laptop has the ALSA runtime but not its development package. Used `apt-get download 'libasound2-dev:amd64=1.2.15.3-1ubuntu1.2'` in `rse-out`, extracted it there with `dpkg-deb -x`, and supplied `PKG_CONFIG_PATH`/`LIBRARY_PATH` from the extraction linked to the installed runtime; a standalone link probe reported ALSA 1.2.15.3. No system package install. Direct dependencies `zip` and `quick-xml` are MIT, already present via `guitarpro`. Final test, runtime and snapshot results follow when verified.
