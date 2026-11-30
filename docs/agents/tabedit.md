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

## User workflow and limits

1. Open a transcription or a GP5 in Tabs, select the fretted track, and choose **Edit tab**. Playback pauses; it does not need a SoundFont or an audio device. Click the desired fret or empty string. Left/right move by beat; up/down move by string. The beat arrows and string picker are the precise touch alternative to tapping a crowded staff.
2. Type one or two digits and Enter, or tap the fret field, type the whole replacement and choose **Set fret / Insert note**. **Duration** changes the base note value; **Technique** changes bends, slides, hammer/pull, palm mute and harmonics. **Actions** has semitone steps, string moves (keep pitch or keep the written fret), Delete, and bar copy/paste. Undo/redo are local to this draft (128 steps, including selection restoration). The editor does not re-time other attacks; a longer beat needs silence to its right.
3. **Save edited copy** writes to the selected tab repository, copies referenced stems, verifies the GP5 by re-import, then opens the numbered version in the player at the edited bar. The original keeps its name and bytes. Both versions remain discoverable. Manual backing-file choice, removal and offset/ratio follow the new path. Leaving the page keeps the draft in memory; closing a dirty editor/window offers save, keep or discard.

Limits: this edits the first voice of a 1–7-string, non-percussion GP5 track; bar paste carries both voices but not the destination's shared tempo/repeat/meter. No import-format conversion or GP8 embedded backing export. A tie whose inherited pitch would change, incompatible paste, unsupported timing/GP5 effects, or missing referenced audio produces a visible error, not a silently altered file. Each save is a new revision; independent stem copies require disk space. A draft is not crash recovery.

## Proposed release notes (not applied to shared docs)

- CHANGELOG: “Correct frets, fingering, rhythm and techniques on the Tabs page, undo mistakes, and save a separate playable GP5 with the recording still in sync.”
- ROADMAP: in-app correction of transcribed GP5 tabs; duration preservation, local edit history and repository copies implemented. Creating new measures and editing percussion/secondary voices note by note remain outside this slice.
- Promo scene: open the original eight-bar *Pilot Light* demo; choose **Edit tab**, correct the first fret from 5 to 12, undo/redo, mark palm mute and save. Show the reloaded **Edit 1** badge and both versions in Recent.

## Next

Run the corrected release tests, the dev/held-out GP5 measurements and the offscreen workflow. Record exact results and limitations before handoff; do not treat queued builds as passing.
