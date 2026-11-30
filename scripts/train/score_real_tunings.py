"""Score actual exported guitar tunings on one frozen real-song manifest.

Open tuning compares the ordered physical string pitches alone (ignores capo).
Literal setup compares (open tuning, capo). Effective tuning compares open
pitches + capo + the reference's *applied* recording transposition, i.e. the
sounding pitches for the same fret numbers. None use the song title or assume
that the separator's parts correspond one-to-one to GP tracks.

Run with the gp_tabs.py dependencies:
  python score_real_tunings.py --manifest DEV.tsv --names ~/gva_real/app_in \
      --repo ~/gva_real/app_head --pairs ~/gva_real/pairs
For a corrected manifest from relabel_real_tabs.py, --pairs locates the frozen
alignment report, and the trackN.txt files identify the corrected source tracks.
"""
import argparse
import json
from collections import Counter
from pathlib import Path

import gp_tabs


def effective(setup, shift=0):
    """Sounding pitch of each open string in recording coordinates.

    >>> effective(((64, 59, 55, 50, 45, 40), 2), -1)
    (65, 60, 56, 51, 46, 41)
    """
    tuning, capo = setup
    return tuple(p + capo + shift for p in tuning)


def hits(parts, references):
    """Part denominator counts exported guitars; song metrics count once.

    >>> hits(['E', 'E'], {'E', 'open G'})['same_set']
    False
    """
    return dict(parts=len(parts), parts_match=sum(p in references for p in parts),
                songs=1, any_match=any(p in references for p in parts),
                all_match=all(p in references for p in parts), same_set=set(parts) == references)


def compare_setups(parts, references, shift):
    """Separate a correct open tuning from a correct capo or recording transposition.

    >>> standard = (64, 59, 55, 50, 45, 40)
    >>> counts = compare_setups([(standard, 0)], {(standard, 2)}, -2)
    >>> [counts[k]['all_match'] for k in ('open_tuning', 'literal_setup', 'effective_tuning')]
    [True, False, True]
    """
    return {
        'open_tuning': hits([t for t, _ in parts], {t for t, _ in references}),
        'literal_setup': hits(parts, references),
        'effective_tuning': hits([effective(p) for p in parts], {effective(r, shift) for r in references}),
    }


def reference(audio, labels, pairs):
    pair = labels.parent.parent
    report_path = pair / 'report.json'
    corrected = not report_path.is_file()
    if corrected:
        if pairs is None:
            raise ValueError(f'{pair}: no report.json; pass --pairs for corrected manifests')
        report_path = pairs / pair.name / 'report.json'
    report = json.loads(report_path.read_text())
    if report['id'] != pair.name or Path(report['audio']).resolve() != audio.resolve():
        raise ValueError(f'{labels}: alignment report does not match manifest')
    if corrected:
        tab = gp_tabs.load(report['tab'])
        setups = set()
        for path in labels.parent.glob('track*.txt'):
            if path.stat().st_size:
                t = tab.tracks[int(path.stem.removeprefix('track'))]
                setups.add((tuple(t.tuning), t.capo))
    else:
        if Path(report['all_guitars']).resolve() != labels.resolve():
            raise ValueError(f'{labels}: expected the selected guitar union')
        setups = {(tuple(t['tuning']), t['capo']) for t in report['tracks'] if t['notes']}
    if not setups:
        raise ValueError(f'{labels}: no nonempty selected guitars')
    return setups, report['transpose']


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--repo', type=Path, required=True, help='app GP5 exports')
    ap.add_argument('--manifest', type=Path, required=True, help='one original or corrected split')
    ap.add_argument('--names', type=Path, required=True, help='Artist - Title links used by the batch CLI')
    ap.add_argument('--pairs', type=Path, help='original align_tabs.py pairs directory')
    args = ap.parse_args()
    names = {p.resolve().stem: p.stem for p in args.names.iterdir() if p.is_symlink()}
    counts = {k: Counter() for k in ('open_tuning', 'literal_setup', 'effective_tuning', 'pitch_range_0_22')}
    reach = counts['pitch_range_0_22']
    for line in args.manifest.read_text().splitlines():
        if not line.strip() or line.lstrip().startswith('#'):
            continue
        audio, labels = map(Path, line.split('\t')[:2])
        target, shift = reference(audio, labels, args.pairs)
        tab = gp_tabs.load(args.repo / (names[audio.stem] + '.gp5'))
        pred = [(tuple(t.tuning), t.capo) for t in tab.tracks
                if t.kind == 'guitar' and t.name.casefold().startswith('guitarra')]
        if not pred:
            raise ValueError(f'{audio}: no exported guitar track')
        for metric, values in compare_setups(pred, target, shift).items():
            counts[metric].update(values)
        opens = [effective(p) for p in pred]
        # Union over tracks, strings and frets. Does not measure whether a
        # chord fits a hand, or whether the tab uses the reference's string.
        playable = {o + fret for t in opens for o in t for fret in range(23)}
        for row in labels.read_text().splitlines():
            reach['reference_notes'] += 1
            reach['unreachable'] += int(row.split()[2]) not in playable
    for name, values in counts.items():
        print(name, json.dumps(dict(values), sort_keys=True))


if __name__ == '__main__':
    main()
