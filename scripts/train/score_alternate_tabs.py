"""Sensitivity of fixed GP5 predictions to alternative already-aligned fan tabs.

Each accepted, nonempty, distinct chart of the same recording is eligible.
Exclude the selected source and byte-identical label unions/GPs. Use the frozen
manifest's (possibly corrected) primary labels; never refit an alignment. Average
alternates within recording before averaging recordings: multiple versions are
not independent observations. See docs/agents/tab.md for the corpus protocol.
"""
import argparse
from collections import defaultdict
import hashlib
import json
from pathlib import Path

import numpy as np

from score_real_tabs import app_notes, f1, match, ref_notes


def digest(path):
    return hashlib.sha256(path.read_bytes()).digest()


def alternates(reports, primary_id, labels):
    primary = next(r for r in reports if r['id'] == primary_id)
    if primary['status'] != 'accepted':
        raise ValueError(f'{primary_id}: selected chart not accepted')
    sources = {digest(Path(primary['tab']))}
    unions = {digest(labels), digest(Path(primary['all_guitars']))}
    for r in sorted(reports, key=lambda row: row['id']):
        if r['id'] == primary_id or r['status'] != 'accepted' or not r['all_guitars']:
            continue
        path = Path(r['all_guitars'])
        if not path.stat().st_size:
            continue
        source, union = digest(Path(r['tab'])), digest(path)
        if source in sources or union in unions:
            continue
        sources.add(source)
        unions.add(union)
        yield r['id'], path


def scores(ref, est):
    return [f1(match(ref, est, string)[0], len(ref), len(est)) for string in (False, True)]


def evaluate(manifest, reports, names, repos):
    rows = []
    total = 0
    for line in manifest.read_text().splitlines():
        if not line.strip() or line.startswith('#'):
            continue
        audio, path, group = line.split('\t')[:3]
        audio, path = Path(audio).resolve(), Path(path)
        total += 1
        primary_id = path.parent.parent.name
        others = list(alternates(reports[audio], primary_id, path))
        if not others:
            continue
        name = names[audio.stem]
        predictions = {k: app_notes(folder / (name + '.gp5'), folder / (name + '.gvtab.json'))
                       for k, folder in repos.items()}
        ref = ref_notes(path)
        alt = []
        for chart, file in others:
            notes = ref_notes(file)
            alt.append(dict(chart=chart, agreement=scores(ref, notes),
                            models={k: scores(notes, est) for k, est in predictions.items()}))
        rows.append(dict(song=audio.stem, group=group, primary_id=primary_id,
                         primary={k: scores(ref, est) for k, est in predictions.items()}, alternates=alt))
    return total, rows


def summarize(rows):
    if not rows:
        return {'songs': 0, 'alternates': 0}
    def mean(values):
        return np.mean(values, axis=0).tolist()
    return dict(songs=len(rows), alternates=sum(len(r['alternates']) for r in rows),
                agreement=mean([mean([v['agreement'] for v in r['alternates']]) for r in rows]),
                primary={k: mean([r['primary'][k] for r in rows]) for k in rows[0]['primary']},
                alternative={k: mean([mean([v['models'][k] for v in r['alternates']]) for r in rows])
                             for k in rows[0]['primary']})


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--manifest', type=Path, required=True)
    ap.add_argument('--pairs', type=Path, required=True, help='align_tabs.py pair report directory')
    ap.add_argument('--names', type=Path, required=True, help='app_in WAV aliases')
    ap.add_argument('--repo', action='append', required=True, help='LABEL=export directory; repeat per model')
    ap.add_argument('--out', type=Path, help='per-song diagnostic JSON outside the source corpus')
    args = ap.parse_args()
    repos = {k: Path(v) for k, v in (s.split('=', 1) for s in args.repo)}
    if len(repos) != len(args.repo):
        ap.error('duplicate repo label')
    reports = defaultdict(list)
    for p in args.pairs.glob('*/report.json'):
        r = json.loads(p.read_bytes())
        if r['id'] != p.parent.name:
            raise ValueError(f'{p}: pair ID mismatch')
        reports[Path(r['audio']).resolve()].append(r)
    names = {p.resolve().stem: p.stem for p in args.names.glob('*.wav')}
    n, rows = evaluate(args.manifest, reports, names, repos)
    summary = dict(manifest_songs=n, **summarize(rows))
    print(json.dumps(summary, indent=2))
    if args.out:
        args.out.write_text(json.dumps(dict(summary=summary, rows=rows), indent=1))


if __name__ == '__main__':
    main()
