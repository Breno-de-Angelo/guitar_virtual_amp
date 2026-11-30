# Technique practice — `agent/technique`

Goal: an opt-in judge of *how* a single tab note was played, using only the existing guitar analysis tap. Ordinary note checking stays the default. No extra model, audio download, settings migration or background service.

## Reproducible evidence

- Frozen signal panel: `guitar_core/src/frontend/lib/practice_technique/measurement.rs`. Four independently varied takes for each of 15 gestures, with correct, deliberately wrong, omitted and plain-note performances. Compare the same input through ordinary and technique practice, both dry and through the real Blues Crunch pedal chain. Missing grades are not correct rejections. This panel is for final reporting, not threshold selection.
- Offscreen study: `tools/ui_snapshots` filter `technique` generates its own GP5 and input. One full bend lands on pitch, one stays flat. The shots must show the two corresponding note marks and a localized 1/2 summary.
- Implementation checkpoint: the toggle is under Tabs → Practice and defaults off. Decimated YIN trajectories, relative dynamics and attack/partial measurements replace the fretted-pitch verdict on eligible notes. The same mark feeds the tab/notation colors, heat map, history and loop trainer. The separate technique count resets with the normal session.
- Coaching checkpoint: a check or cross beside the fret distinguishes the result without color; the practice card names the last articulation and offers its playing cue. For bends it shows measured peak vs target on a miss or milliseconds to first reach the target on a hit. A loop that cuts off a link doesn’t score the first note of the next pass as its destination. The shared `practice.rs` hook is 20 added lines versus the branch point.
- Development check: 52/52 std-only tests passed, covering the actual pitch/practice/score/timeline modules and the 13 technique regressions. This excludes app and pedal dependencies; workspace build, frozen-panel measurements and rendered UI are still pending.
- All recordings here are synthetic; no personal data or audio belongs in this branch.
