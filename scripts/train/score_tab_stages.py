"""Measure where the Rust saved-part replay loses notes.

Use --run on a completed eval_saved_tabs run (notes/<audio_id>/trackN.STAGE.tsv
and repo/<audio_id>.gp5). The pitch-only stages do not contain strings. They
are pooled, without deduplication, just like the GP5s in score_real_tabs.py.
The quantized and fretted times use the app beat clock. GP5 uses the real-song
scorer's within-bar interpolation, so that last difference is not just drops.
"""
import argparse
from collections import defaultdict
import json
from pathlib import Path

import numpy as np

from score_real_tabs import app_notes, f1, match, ref_notes

STAGES = ('raw', 'merged', 'pruned', 'techniques', 'gated', 'quantized', 'fretted', 'gp5')


def stage_notes(run, song_id, stage):
    gp = run / 'repo' / f'{song_id}.gp5'
    side = gp.with_suffix('.gvtab.json')
    if stage == 'gp5':
        return app_notes(gp, side)
    tracks = json.loads(side.read_text())['tracks']
    rows = []
    for i, track in enumerate(tracks, 1):
        if not track['stem'].startswith('guitar'):
            continue
        path = run / 'notes' / song_id / f'track{i}.{stage}.tsv'
        with path.open() as f:
            rows.extend([float(x) for x in line.split()] for line in f if line.strip() and not line.startswith('#'))
    return np.asarray(rows, dtype=float).reshape(-1, 4)


def evaluate(run, manifest):
    rows = []
    for line in manifest.read_text().splitlines():
        audio, labels, group = line.split('\t')[:3]
        song_id = Path(audio).stem
        ref = ref_notes(labels)
        for stage in STAGES:
            est = stage_notes(run, song_id, stage)
            hits, _ = match(ref, est, False)
            rows.append(dict(id=song_id, group=group, stage=stage, n_ref=len(ref), n_est=len(est),
                             hits=hits, f50=f1(hits, len(ref), len(est)),
                             precision=hits / max(1, len(est)), recall=hits / max(1, len(ref))))
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--run', type=Path, required=True)
    parser.add_argument('--manifest', type=Path, required=True)
    parser.add_argument('--out', type=Path, help='per-song JSON for paired analysis')
    args = parser.parse_args()
    rows = evaluate(args.run, args.manifest)
    if args.out:
        args.out.write_text(json.dumps(rows, indent=1) + '\n')
    groups = defaultdict(list)
    for row in rows:
        for group in ('all', row['group']):
            groups[group, row['stage']].append(row)
    print('group\tstage\tsongs\tpredicted\tmatched\tF50\tP\tR')
    for (group, stage), data in groups.items():
        metrics = '\t'.join(f'{np.mean([r[k] for r in data]):.4f}' for k in ('f50', 'precision', 'recall'))
        print(f'{group}\t{stage}\t{len(data)}\t{sum(r["n_est"] for r in data)}\t{sum(r["hits"] for r in data)}\t{metrics}')


if __name__ == '__main__':
    main()
