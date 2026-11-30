"""Compare TWO score_real_tabs.py JSON reports made on the same reference manifest.

Rows must agree on song, group and reference count. Use the *same manifest* for
both runs: equal counts alone cannot detect a changed string annotation. Means
and 95% paired bootstrap intervals weight songs equally (not individual notes).
Alignment-failed and low-confidence subsets should be passed separately.
"""
import argparse
import json
from pathlib import Path

import numpy as np

METRICS = ('note_f', 'tab_f', 'string_acc', 'precision', 'recall')


def paired(baseline, candidate):
    def indexed(rows):
        out = {r['song']: r for r in rows}
        if len(out) != len(rows) or not out:
            raise ValueError('expected nonempty reports with one row per song')
        return out

    base, run = indexed(baseline), indexed(candidate)
    if base.keys() != run.keys():
        raise ValueError('reports cover different songs; rescore both on the same manifest')
    for key in sorted(base):
        a, b = base[key], run[key]
        if (a['group'], a['n_ref']) != (b['group'], b['n_ref']):
            raise ValueError(f'{key}: group or reference count differs')
        yield a, b


def summarize(pairs, samples=10000):
    groups = {'all': []}
    for a, b in pairs:
        groups['all'].append((a, b))
        groups.setdefault(a['group'], []).append((a, b))
    out = {}
    for group, data in groups.items():
        n = len(data)
        # Same resampled rows for every endpoint preserve the within-song pairing.
        ix = np.random.default_rng(20261130).integers(0, n, (samples, n))
        metrics = {}
        for k in METRICS:
            a, b = np.array([(a[k], b[k]) for a, b in data], dtype=float).T
            if not (np.isfinite(a).all() and np.isfinite(b).all()):
                raise ValueError(f'{group}/{k}: nonfinite score')
            delta = b - a
            low, high = np.quantile(delta[ix].mean(axis=1), [0.025, 0.975])
            metrics[k] = dict(baseline=float(a.mean()), candidate=float(b.mean()),
                              delta=float(delta.mean()), ci95=[float(low), float(high)],
                              wins=int((delta > 0).sum()), ties=int((delta == 0).sum()),
                              losses=int((delta < 0).sum()))
        out[group] = dict(n=n, metrics=metrics)
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('baseline', type=Path)
    parser.add_argument('candidate', type=Path)
    args = parser.parse_args()
    rows = (json.loads(p.read_text()) for p in (args.baseline, args.candidate))
    print(json.dumps(summarize(paired(*rows)), indent=2))


if __name__ == '__main__':
    main()
