# Practice timing — agent/timing

Working branch: `agent/timing`, starting at `319ac4c`. No new dependencies or external recordings. Changes are local; do not push.

- The baseline tests pitch anywhere in the tolerance window. It can credit an already ringing string; the window with the strongest pitch is not the time of the attack. Its loop-tail cutoff is the previous UI frame, not the loop end. The existing dry tap is already the default.
- A fixed synthetic evaluation score and performance are prepared separately from detector development: 28 written notes, 17 actual correct attacks (6 fresh plucks, 3 re-picks over ringing strings, 8 pitchless chugs), 11 controls, ±20/40/60/80 ms, 47 ms interface latency. The app's Karplus–Strong pluck and clean 48 kHz `backend::offline::render` produce the input. Baseline/new results and exact reproduction commands to follow.
- Implementing signed timing offsets, loop-boundary scoring and a local run review. Newly stored data is note location and timing only, not audio. Old settings remain loadable. Verification pending.
