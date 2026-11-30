# Tab agent — real-recording benchmark (2026-11-30)

Working in `agent/tab` from `319ac4c`. Read-only baseline artifacts: the 45 previously exported GP5/sidecar pairs at `~/gva_real/app_head` (app at `7734deb`), selected by `eval_real_auto.tsv`. No real-song audio, annotations, checkpoints or per-song outputs belong in Git.

## Protocol fixed before inspecting per-song scores

Use the audio song ID: `key = Path(audio).stem.casefold()` from the first manifest column. Reserve `ac_dc_highway_to_hell` and `pantera_walk` as failed alignments, never select settings on them and never pool them into the primary result. For the other 43 items take `hashlib.sha256(key.encode('utf-8')).digest()[0] % 2`: 0 = dev (16: 6 distorted / 4 clean / 6 acoustic), 1 = held-out test (27: 11 / 11 / 5). Files in `~/gva_agents/tab-out/{dev,test,suspect}.tsv` preserve manifest order and all columns. Settings are chosen only on dev. Also break out the six low-confidence (not known failed) items named in the roadmap, without removing them after seeing a score. Metrics are macro means of song-level scores, one-to-one matching across pooled guitar tracks at 50 ms; report baseline and candidate on identical references and songs.

## In progress

- Check which aligned guitar tracks were missed, holding the selected tab and alignment fixed. Re-score both versions of the labels.
- Reuse the GP5 sidecars' saved `*.tracks/trackN.flac` guitar parts; measure where matched notes are lost (raw CRNN / gate / arrangement / fingering). Avoid re-separating for every experiment.
- Compare tuning against the tab, not its song title; check a held-out solo-guitar set before adopting a new default.
