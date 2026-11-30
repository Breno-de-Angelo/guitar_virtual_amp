"""Print Markdown tables from a score_voice.py report; no audio or ML packages needed.

  python scripts/train/report_voice.py report.json [--rows sw,blend] [--runs RUNS]

Rows default to report order. Filtering never changes the report's baseline or cohorts.
With --runs, each displayed row needs a bench_voice.py items/<song>.json receipt for
*every* listed song. Times cover that standalone pass, not its upstream dependencies.
"""
import argparse
import json
import re
from pathlib import Path

NA = '—'
SIGNAL = [('sdr', 'SDR (dB)'), ('sdri', 'SDRi (dB)'), ('si_sdr', 'SI-SDR (dB)'),
          ('bleedless', 'Bleedless'), ('fullness', 'Fullness')]


def number(value, spec=''):
    return NA if value is None else format(value, spec)


def mean_median(stat, spec):
    mean, median = stat.get('mean'), stat.get('median')
    if mean is None and median is None:
        return NA
    return f'{number(mean, spec)} ({number(median, spec)})'


def contrast(stat, spec):
    """Display the scorer's paired estimate and test, without refitting either."""
    delta = number(stat.get('mean'), spec)
    if stat.get('ci95') is not None:
        lo, hi = stat['ci95']
        delta += f' [{number(lo, spec)}, {number(hi, spec)}]'
    return [delta, number(stat.get('p'), '.4g')]


def table(title, headers, body):
    lines = [headers, ['---'] * len(headers), *body]
    return f'## {title}\n\n' + '\n'.join('| ' + ' | '.join(map(str, cells)) + ' |' for cells in lines)


def summary_table(rows, group, title, metrics):
    primary = metrics[0][0]
    leakage = primary == 'leakage_ratio'
    headers = ['Row', 'n', *(label for _, label in metrics)]
    if not leakage:
        headers += ['Δ SDR [95% CI]', 'Wilcoxon p']
    body = []
    for name, row in rows.items():
        stats = row['summary'].get(group, {})
        cells = [name, number(stats.get(primary, {}).get('n'))]
        cells += [mean_median(stats.get(key, {}), '.4g' if leakage else '.2f') for key, _ in metrics]
        if not leakage:
            pair = row.get('vs_baseline', {}).get(group, {}).get(primary, {})
            cells += contrast(pair, '+.2f')
        body.append(cells)
    return table(title, headers, body)


def detection_table(rows):
    body = []
    for name, row in rows.items():
        det = row.get('detection', {})
        n, counts = det.get('n'), det.get('confusion', {})
        accuracy = (counts['tp'] + counts['tn']) / n if n else None
        pair = row.get('vs_baseline', {}).get('detection', {}).get('accuracy', {})
        body.append([name, number(n), number(accuracy, '.3f'), number(det.get('auc'), '.3f'),
                     *(number(counts.get(k)) for k in ('tp', 'fp', 'tn', 'fn')),
                     number(pair.get('wins')), number(pair.get('losses')), *contrast(pair, '+.3f')])
    return table('Backing detection (waveform gate; accuracy in fractions)',
                 ['Row', 'n', 'Accuracy', 'AUC', 'TP', 'FP', 'TN', 'FN', 'Wins', 'Losses',
                  'Δ accuracy [95% CI]', 'Exact McNemar p'], body)


def speed_row(root, name, songs):
    receipts = []
    for song in songs:
        path = root / name / 'items' / f'{song}.json'
        item = json.loads(path.read_text())
        if item['song'] != song:
            raise ValueError(f'{path}: receipt is for a different song')
        receipts.append(item)

    def aggregate(key, op):
        values = [r.get(key) for r in receipts]
        return None if None in values else op(values)  # never average a convenient subset

    wall, audio = aggregate('wall_s', sum), aggregate('audio_s', sum)
    return [name, len(songs), number(wall / len(songs) if wall is not None else None, '.2f'),
            number(audio / wall if wall and audio is not None else None, '.2f'),
            number(aggregate('peak_mib', max), '.1f')]


def check_names(names, kind):
    # Same filename-safe tokens as bench_voice.py, without importing its audio stack.
    if not names or len(names) != len(set(names)):
        raise ValueError(f'empty or repeated {kind} list')
    for name in names:
        if not re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9._+-]*', name):
            raise ValueError(f'invalid {kind} name: {name!r}')


def render(report, order=None, runs=None):
    available, base, songs = report['rows'], report['baseline'], report['songs']
    names = list(available) if order is None else [s.strip() for s in order.split(',')]
    check_names(names, 'row')
    check_names(songs, 'song')
    for name in [base, *names]:
        if name not in available:
            raise ValueError(f'unknown report row: {name!r}')
    rows = {name: available[name] for name in names}
    mode = report['mode']
    metrics = SIGNAL if mode == 'full' else SIGNAL[:1]
    blocks = [f"# Voice report: {report['target']} ({mode}, {len(songs)} windows)",
              f'Signal and leakage: mean (median). Paired Δ = row minus baseline `{base}`; '
              f'intervals are paired bootstrap 95% CIs. {NA} = unavailable or not applicable.']
    groups = [('vocals', 'Vocals', metrics), ('lead', 'Lead', metrics), ('backing', 'Backing', metrics),
              ('karaoke', 'Karaoke objective (backing-positive, active lead)',
               [('mean_sdr', 'Mean lead/backing SDR (dB)')]),
              ('no_backing', 'Strictly absent backing (lower is better)',
               [('leakage_ratio', 'Leakage ratio (estimated backing / true lead energy)')])]
    for group, title, fields in groups:
        if any(group in row['summary'] for row in rows.values()):
            blocks.append(summary_table(rows, group, title, fields))
    if any('detection' in row for row in rows.values()):
        blocks.append(detection_table(rows))
    if runs is not None:
        blocks.append(table('Standalone synchronized demix',
                            ['Row', 'Windows', 'Mean wall_s/window', 'RT factor (Σ audio_s / Σ wall_s)',
                             'Max allocated MiB'],
                            (speed_row(runs, name, songs) for name in rows)))
        blocks.append('Standalone pass only, not end-to-end time. Waveform averages have no measured '
                      'demix time; their upstream passes are not free.')
    return '\n\n'.join(blocks)


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('report', type=Path, help='full or sdr-only score_voice.py report JSON')
    p.add_argument('--rows', help='show just these comma-separated rows, in this order')
    p.add_argument('--runs', type=Path, help='bench_voice.py runs root (optional timing table)')
    a = p.parse_args(argv)
    try:
        print(render(json.loads(a.report.expanduser().read_text()), a.rows, a.runs.expanduser() if a.runs else None))
    except (OSError, ValueError, KeyError) as e:
        p.error(str(e))


if __name__ == '__main__':
    main()
