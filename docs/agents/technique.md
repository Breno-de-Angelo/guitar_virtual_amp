# Technique practice — `agent/technique`

Goal: an opt-in judge of *how* a single tab note was played, using only the existing guitar analysis tap. Ordinary note checking stays the default. No extra model, audio download, settings migration or background service.

## Reproducible evidence

- Frozen signal panel: `guitar_core/src/frontend/lib/practice_technique/measurement.rs`. Four independently varied takes for each of 15 gestures, with correct, deliberately wrong, omitted and plain-note performances. Compare the same input through ordinary and technique practice, both dry and through the real Blues Crunch pedal chain. Missing grades are not correct rejections. This panel is for final reporting, not threshold selection.
- Offscreen study: `tools/ui_snapshots` filter `technique` generates its own GP5 and input. One full bend lands on pitch, one stays flat. The shots must show the two corresponding note marks and a localized 1/2 summary.
- Implementation checkpoint: the toggle is under Tabs → Practice and defaults off. Decimated YIN trajectories, relative dynamics and attack/partial measurements replace the fretted-pitch verdict on eligible notes. The same mark feeds the tab/notation colors, heat map, history and loop trainer. The separate technique count resets with the normal session.
- Coaching checkpoint: a check or cross beside the fret distinguishes the result without color; the practice card names the last articulation and offers its playing cue. For bends it shows measured peak vs target on a miss or milliseconds to first reach the target on a hit. A loop that cuts off a link doesn’t score the first note of the next pass as its destination. The shared `practice.rs` hook is 20 added lines versus the branch point.
- A held vibrato can start *after* a bend lands; the judge now searches for two cycles on the plateau, and still checks the bend height. A slow six-second bend/release retains its attack through the speed trainer (bounded, track-dependent history; twelve seconds maximum). The ordinary path retains its original four seconds.
- Pre-holdout development check: 54/54 std-only tests passed (15 new regression tests in addition to existing practice/pitch/tab tests). Detector settings are frozen before running the independent panel. This check excludes app and pedal dependencies; full workspace verification and UI renders follow below.
- All recordings here are synthetic; no personal data or audio belongs in this branch.
