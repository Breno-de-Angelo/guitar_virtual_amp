# Tab editor — agent/tabedit

Goal: correct a transcription in the Tabs page and reopen a separate, playable GP5 without changing the original. No `transcribe/` changes, dependencies, or dataset files.

## Progress

- Added the bar-local edit history (`shared/tab/edit.rs`): fret and string placement, pitch-preserving fingering, pitch changes, note insertion/removal, durations, techniques and copy/paste. Duration edits use adjacent rests and never shift another sounding onset. The main tab voice is editable note by note; bar paste copies both voices of the selected track. Other tracks and all master bars are untouched.
- Added GP5 edited-copy persistence (`shared/tab/edited_copy.rs`). The repository reserves a fresh numbered name, marks the sidecar `origin: edited`, and excludes edits from transcription deduplication. Bar anchors, recording paths, per-track FLACs and the original GP5 header are preserved. The export is checked by re-import before publication. Save errors do not clear the draft.
- Unit tests cover each operation, atomic rejection, exact undo/redo, random edit sequences, GP5 re-import, collisions and saving a tab with isolated audio. Workspace check queued; real codec and UI verification pending.
- Tabs now has an **Edit tab** entry. Its paused draft supports staff hit-testing, arrow-key / touch navigation, two-digit fret entry, techniques and bar actions. Undo, redo, explicit discard, save/reopen and window-close protection are integrated. Original and edited copies appear separately in Recent and the repository. Save/reload carries per-path manual audio sync forward.
- Added an offscreen `tab_editor` scenario to `tools/ui_snapshots` (English / Portuguese, dark / light, desktop / phone) and a read-only `measure_edited_copies` benchmark. Both verify the actual corrected note after re-import rather than just checking that bytes were written.

## Build notes

Both x86-64 and ARM64 release workspace checks compiled. The seeded x86-64 artifacts use rustc 1.100.0; on the laptop a scratch rustup install uses that version, plus the Ubuntu `libasound2-dev` files extracted under `~/gva_agents/tabedit-out/` (no system or workspace configuration changes). An initial unit-test fixture inferred `i32` for a tick offset; corrected to `i64`. The Spark verification uses three low-priority CPU jobs, no GPU, and only the tracked project under `~/gva_agents/tabedit/repo`. The local offscreen renderer build is running.

## Next

Run the corrected release tests, the dev/held-out GP5 measurements and the offscreen workflow. Record exact results and limitations before handoff; do not treat queued builds as passing.
