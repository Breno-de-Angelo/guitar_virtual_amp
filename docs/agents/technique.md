# Technique practice — `agent/technique`

Goal: an opt-in judge of *how* a single tab note was played, using only the existing guitar analysis tap. Ordinary note checking stays the default. No extra model, audio download, settings migration or background service.

## Reproducible evidence

- Frozen signal panel: `guitar_core/src/frontend/lib/practice_technique/measurement.rs`. Four independently varied takes for each of 15 gestures, with correct, deliberately wrong, omitted and plain-note performances. Compare the same input through ordinary and technique practice, both dry and through the real Blues Crunch pedal chain. Missing grades are not correct rejections. This panel is for final reporting, not threshold selection.
- Offscreen study: `tools/ui_snapshots` filter `technique` generates its own GP5 and input. One full bend lands on pitch, one stays flat. The shots must show the two corresponding note marks and a localized 1/2 summary.
- Status: fixtures prepared; detector integration, measurements and visual verification pending. All recordings here are synthetic; no personal data or audio belongs in this branch.
