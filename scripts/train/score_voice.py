"""Score the exact --songs roster against a named baseline. No clipping, trimming or gain fits.

--out is a report directory (report.json), or an explicit .json file. The report includes
per-song truth, exclusions and row scores. An omitted per-song target was not eligible;
an empty cohort has null statistics. Non-finite input or scores invalidate the run.
--sdr-only skips MSST/Torch; it retains the same SDR, cohorts, leakage and detection.

Active means nonzero reference energy. Backing positives use the stereo role-energy
share >= 0.10. On strictly absent backing, leakage_ratio = E(estimated backing) /
E(true lead), linear stereo energy, lower is better. Faint nonzero backing below
0.10 is a detection negative, not an absent stem. Detection uses estimated mono mids.
The karaoke primary (karaoke.mean_sdr) averages lead and backing SDR in dB per
backing-positive song with an active lead. Paired comparisons are row minus baseline.
For detection.accuracy, wins/losses count discordant songs, mean and ci95 are in
accuracy fractions, and p is the two-sided exact McNemar p-value.
"""
import argparse
import importlib.util
import json
import os
from collections import Counter
from pathlib import Path

# Set before importing NumPy, SciPy or (only in full mode) MSST's CPU metrics.
for _var in ('OPENBLAS_NUM_THREADS', 'OMP_NUM_THREADS', 'MKL_NUM_THREADS', 'BLIS_NUM_THREADS',
             'NUMEXPR_NUM_THREADS', 'NUMBA_NUM_THREADS', 'VECLIB_MAXIMUM_THREADS'):
    os.environ[_var] = '1'

import numpy as np
import soundfile as sf
from scipy.stats import binomtest, rankdata, wilcoxon

from bench_sep_signal import METRICS, bootstrap, score
from bench_voice import RATE, load, output, token, write_json

TRUE_SHARE, PRED_SHARE = 0.10, 0.06


def names(fields, kind):
    if not fields or len(set(fields)) != len(fields):
        raise ValueError(f'empty or repeated {kind} list')
    return [token(s) for s in fields]


def roster(data, runs, songs, rows, roles):
    """Preflight every header, even estimates that the truth later excludes."""
    plan = {}
    for song in songs:
        meta_path = data / 'meta' / f'{song}.json'
        meta = json.loads(meta_path.read_text())
        if not isinstance(meta, dict) or not isinstance(meta.get('split_eligible'), bool):
            raise ValueError(f'{meta_path}: expected boolean split_eligible')
        refs = {k: data / 'audio' / f'{song}__{k}.flac' for k in ('mix', 'vocals', 'lead', 'backing')}
        estimates = {r: {k: output(runs / r, song, k) for k in roles} for r in rows}
        frames = None
        for p in [*refs.values(), *(p for stems in estimates.values() for p in stems.values())]:
            if not p.is_file():
                raise FileNotFoundError(f'missing required file: {p}')
            info = sf.info(p)
            if info.samplerate != RATE or info.channels != 2:
                raise ValueError(f'{p}: expected {RATE} Hz stereo, got {info.samplerate} Hz/{info.channels} ch')
            if frames is None:
                frames = info.frames  # mix is the length anchor, not a shortest common prefix
            if not frames or info.frames != frames:
                raise ValueError(f'{p}: empty or mismatched length: {info.frames} frames (mix: {frames})')
        for key, expected in (('song', song), ('rate', RATE), ('frames', frames)):
            if meta.get(key, expected) != expected:
                raise ValueError(f'{meta_path}: {key} disagrees with audio (expected {expected})')
        plan[song] = refs, estimates, frames, meta['split_eligible']
    return plan


def read_stems(paths, frames):
    stems = {}
    for k, path in paths.items():
        x = load(path)  # finite, stereo, channel-first float32
        if x.shape[1] != frames:
            raise ValueError(f'{path}: decoded {x.shape[1]} frames, expected {frames}')
        stems[k] = x
    return stems


def load_metrics(root):
    # Use this checkout's metrics, not a different `utils` package on sys.path.
    spec = importlib.util.spec_from_file_location('voice_msst_metrics', root / 'utils' / 'metrics.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def fast_sdr(ref, est):
    """Pinned MSST sdr(), with bench_sep_signal.score's float64 inputs and reduction axes."""
    ref, est = ref.astype(np.float64)[None], est.astype(np.float64)[None]
    num = np.sum(np.square(ref), axis=(1, 2)) + 1e-8
    den = np.sum(np.square(ref - est), axis=(1, 2)) + 1e-8
    return float((10 * np.log10(num / den))[0])


def energy(x):
    return float(np.square(x, dtype=np.float64).sum())


def mid_share(lead, backing):
    # The app sums squared f32 mids in f64. Widen the addition to avoid overflow.
    l, b = (energy(x.mean(axis=0, dtype=np.float64).astype(np.float32)) for x in (lead, backing))
    return b / max(l + b, 1e-12)


def reference(target, split, refs):
    """Determine all masks from truth alone; the same songs must pair in every row."""
    truth = {'split_eligible': split}
    lead_energy = None
    if target == 'vocals':
        reasons = {'vocals': None if np.any(refs['vocals']) else 'silent_vocals'}
    else:
        lead_energy, back_energy = (energy(refs[k]) for k in ('lead', 'backing'))
        total = lead_energy + back_energy
        share = back_energy / total if total else None
        truth['true_backing_share'] = share
        unlabelled = None if split else 'split_ineligible'
        inactive = unlabelled or (None if total else 'silent_roles')
        reasons = {'lead': unlabelled or (None if lead_energy else 'silent_lead'),
                   'backing': inactive or (None if share >= TRUE_SHARE else 'below_true_threshold'),
                   'no_backing': inactive or ('nonzero_backing' if back_energy else None),
                   'detection': inactive}
        reasons['karaoke'] = reasons['backing'] or reasons['lead']
    truth['excluded'] = {k: why for k, why in reasons.items() if why is not None}
    return truth, lead_energy


def paired_mean(d):
    if not len(d):
        return {'n': 0, 'mean': None, 'ci95': None}
    # Same song draws for every row/metric on this cohort, independent of CLI order/mode.
    ci = bootstrap(d, np.random.default_rng(0), n=10000)
    return {'n': len(d), 'mean': float(d.mean()), 'ci95': list(ci)}


def paired(d):
    if len(d) > 1 and np.any(d):
        p = float(wilcoxon(d, alternative='two-sided').pvalue)
    else:
        p = 1.0 if len(d) else None
    return {**paired_mean(d), 'p': p}


def detects_backing(shares):
    return np.asarray(shares, dtype=np.float64) >= PRED_SHARE


def paired_accuracy(labels, shares, baseline_shares):
    """Bootstrap over all paired songs; the exact McNemar test uses only discordants."""
    correct = detects_backing(shares) == labels
    baseline_correct = detects_backing(baseline_shares) == labels
    d = correct.astype(np.int8) - baseline_correct.astype(np.int8)
    wins, losses = int((d > 0).sum()), int((d < 0).sum())
    if wins or losses:
        p = float(binomtest(wins, wins + losses, 0.5, alternative='two-sided').pvalue)
    else:
        p = 1.0 if len(d) else None
    return {**paired_mean(d), 'wins': wins, 'losses': losses, 'p': p}


def detection(labels, shares):
    labels, shares = np.asarray(labels, dtype=bool), np.asarray(shares, dtype=np.float64)
    pred = detects_backing(shares)
    pos, neg = int(labels.sum()), int((~labels).sum())
    # Mann-Whitney AUC on continuous scores; ties get half credit. One class has no AUC.
    auc = (rankdata(shares)[labels].sum() - pos * (pos + 1) / 2) / (pos * neg) if pos and neg else None
    return {'n': len(labels), 'auc': float(auc) if auc is not None else None,
            'confusion': {'tp': int((pred & labels).sum()), 'fp': int((pred & ~labels).sum()),
                          'tn': int((~pred & ~labels).sum()), 'fn': int((~pred & labels).sum())}}


def summarize(report, groups):
    rows, truth, base = report['rows'], report['truth'], report['baseline']
    for group, metrics in groups.items():
        songs = [s for s in report['songs'] if group not in truth[s]['excluded']]
        exclusions = Counter(t['excluded'][group] for t in truth.values() if group in t['excluded'])
        report['cohorts'][group] = {'n': len(songs), 'excluded': dict(exclusions)}
        if group == 'detection':
            labels = [truth[s]['true_backing_share'] >= TRUE_SHARE for s in songs]
            shares = {r: [row['per_song'][s]['pred_backing_share'] for s in songs] for r, row in rows.items()}
            for r, row in rows.items():
                row['detection'] = detection(labels, shares[r])
                if r != base:
                    row['vs_baseline']['detection'] = {'accuracy': paired_accuracy(labels, shares[r], shares[base])}
            continue
        for mt in metrics:
            values = {r: np.array([row['per_song'][s][group][mt] for s in songs]) for r, row in rows.items()}
            for r, v in values.items():
                row = rows[r]
                row['summary'].setdefault(group, {})[mt] = {
                    'n': len(v), 'mean': float(v.mean()) if len(v) else None,
                    'median': float(np.median(v)) if len(v) else None}
                if r != base:
                    row['vs_baseline'].setdefault(group, {})[mt] = paired(v - values[base])


def evaluate(data, runs, songs, rows, baseline, target, msst=None):
    roles = ('vocals',) if target == 'vocals' else ('lead', 'backing')
    if baseline not in rows:
        raise ValueError('--baseline must name a row in --rows')
    plan = roster(data, runs, songs, rows, roles)
    m = load_metrics(msst) if msst is not None else None
    groups = {k: METRICS if m is not None else ['sdr'] for k in roles}
    report = {'target': target, 'mode': 'full' if m is not None else 'sdr-only', 'baseline': baseline,
              'n_songs': len(songs), 'songs': songs, 'truth': {}, 'cohorts': {},
              'rows': {r: {'per_song': {}, 'summary': {}, 'vs_baseline': {}} for r in rows}}
    if target == 'lead':
        groups.update(karaoke=['mean_sdr'], no_backing=['leakage_ratio'], detection=[])
        report['thresholds'] = {'true_stereo_share': TRUE_SHARE, 'pred_mid_share': PRED_SHARE}
    for i, (song, (ref_paths, estimates, frames, split)) in enumerate(plan.items(), 1):
        refs = read_stems(ref_paths, frames)
        truth, lead_energy = reference(target, split, refs)
        report['truth'][song] = truth
        excluded = truth['excluded']
        for r in rows:
            est = read_stems(estimates[r], frames)
            result = {}
            for k in roles:
                if k not in excluded:
                    v = score(refs[k], est[k], refs['mix'], m) if m is not None else {'sdr': fast_sdr(refs[k], est[k])}
                    for mt, value in v.items():
                        if not np.isfinite(value):
                            raise ValueError(f'{r}/{song}/{k}: non-finite {mt}')
                    result[k] = v
            if target == 'lead':
                if 'karaoke' not in excluded:
                    result['karaoke'] = {'mean_sdr': (result['lead']['sdr'] + result['backing']['sdr']) / 2}
                if 'detection' not in excluded:
                    result['pred_backing_share'] = mid_share(est['lead'], est['backing'])
                if 'no_backing' not in excluded:
                    result['no_backing'] = {'leakage_ratio': energy(est['backing']) / lead_energy}
            report['rows'][r]['per_song'][song] = result
        print(f'[{i}/{len(songs)}] {song}', flush=True)
    summarize(report, groups)
    return report


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    for k in ('data', 'runs', 'songs', 'out'):
        p.add_argument('--' + k, required=True, type=Path)
    p.add_argument('--rows', required=True, help='comma-separated row names, including the baseline')
    p.add_argument('--baseline', required=True)
    p.add_argument('--target', choices=('vocals', 'lead'), required=True)
    p.add_argument('--msst', type=Path, help='MSST checkout; required unless --sdr-only')
    p.add_argument('--sdr-only', action='store_true', help='fast dev screen, no MSST import')
    a = p.parse_args(argv)
    if not a.sdr_only and a.msst is None:
        p.error('full scoring requires --msst')
    try:
        songs = names(a.songs.expanduser().read_text().split(), 'song')
        rows = names([r.strip() for r in a.rows.split(',')], 'row')
        report = evaluate(a.data.expanduser(), a.runs.expanduser(), songs, rows, a.baseline, a.target,
                          None if a.sdr_only else a.msst.expanduser())
        out = a.out.expanduser()
        if out.is_dir() or out.suffix != '.json':
            out = out / 'report.json'
        out.parent.mkdir(parents=True, exist_ok=True)
        write_json(out, report)
        print(f'Wrote {out}')
    except (ValueError, OSError, sf.LibsndfileError, ImportError) as e:
        p.error(str(e))


if __name__ == '__main__':
    main()
