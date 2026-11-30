# Tab editor — agent/tabedit

Goal: correct a transcription in the Tabs page and reopen a separate, playable GP5 without changing the original. No `transcribe/` changes, dependencies, or dataset files.

## Progress

- Added the bar-local edit history (`shared/tab/edit.rs`): fret and string placement, pitch-preserving fingering, pitch changes, note insertion/removal, durations, techniques and copy/paste. Duration edits use adjacent rests and never shift another sounding onset. The main tab voice is editable; the other voice and master bars are untouched.
- Added GP5 edited-copy persistence (`shared/tab/edited_copy.rs`). The repository reserves a fresh numbered name, marks the sidecar `origin: edited`, and excludes edits from transcription deduplication. Bar anchors, recording paths, per-track FLACs and the original GP5 header are preserved. The export is checked by re-import before publication. Save errors do not clear the draft.
- Unit tests cover each operation, atomic rejection, exact undo/redo, random edit sequences, GP5 re-import, collisions and saving a tab with isolated audio. Workspace check queued; real codec and UI verification pending.

## Next

Wire the draft and touch/keyboard controls into Tabs, guard unsaved edits, reload a successful save with the original manual sync settings, verify release tests and offscreen screenshots. Put exact commands, results, limits and proposed changelog / promo here before handoff.
