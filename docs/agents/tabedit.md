# Tab editor — agent/tabedit

Goal: correct a transcription in the Tabs page and reopen a separate, playable GP5 without changing the original. No `transcribe/` changes, dependencies, or dataset files.

## Progress

- Added the bar-local edit history (`shared/tab/edit.rs`): fret and string placement, pitch-preserving fingering, pitch changes, note insertion/removal, durations, techniques and copy/paste. Duration edits use adjacent rests and never shift another sounding onset. The main tab voice is editable; the other voice and master bars are untouched.
- Added GP5 edited-copy persistence (`shared/tab/edited_copy.rs`). The repository reserves a fresh numbered name, marks the sidecar `origin: edited`, and excludes edits from transcription deduplication. Bar anchors, recording paths, per-track FLACs and the original GP5 header are preserved. The export is checked by re-import before publication. Save errors do not clear the draft.
- Unit tests cover each operation, atomic rejection, exact undo/redo, random edit sequences, GP5 re-import, collisions and saving a tab with isolated audio. Workspace check queued; real codec and UI verification pending.
- Tabs now has an **Edit tab** entry. Its paused draft supports staff hit-testing, arrow-key / touch navigation, two-digit fret entry, techniques and bar actions. Undo, redo, explicit discard, save/reopen and window-close protection are integrated. Original and edited copies appear separately in Recent and the repository. Save/reload carries per-path manual audio sync forward.
- Added an offscreen `tab_editor` scenario to `tools/ui_snapshots` (English / Portuguese, dark / light, desktop / phone) and a read-only `measure_edited_copies` benchmark. Both verify the actual corrected note after re-import rather than just checking that bytes were written.

## Next

Run release compile, unit tests, the dev/held-out GP5 measurements and the offscreen workflow. Record exact results and limitations before handoff; do not treat queued builds as passing.
