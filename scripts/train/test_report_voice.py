"""Synthetic CLI handoffs; -S checks that rendering needs only the standard library."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name('report_voice.py')


def stat(n, mean, median):
    return {'n': n, 'mean': mean, 'median': median}


class VoiceReportTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.path = self.root / 'report.json'
        self.report = {'target': 'vocals', 'mode': 'sdr-only', 'songs': ['c', 'a', 'b', 'd'], 'baseline': 'ref',
                       'rows': {r: {'summary': {'vocals': {'sdr': s}}, 'vs_baseline': {}}
                                for r, s in [('trial', stat(3, 4, 5)), ('ref', stat(3, 5.25, 5.5))]}}
        self.trial, self.ref = self.report['rows'].values()
        self.trial['vs_baseline']['vocals'] = {'sdr': {'n': 3, 'mean': -1.25, 'ci95': [-2, -.5], 'p': .25}}

    def cli(self, *args, error=None):
        self.path.write_text(json.dumps(self.report))
        res = subprocess.run([sys.executable, '-B', '-S', SCRIPT, self.path, *args], cwd=self.root,
                             capture_output=True, text=True, timeout=10)
        self.assertEqual(res.returncode, 0 if error is None else 2, res.stderr)
        if error is not None:
            self.assertIn(error, res.stderr)
            self.assertEqual(res.stdout, '')
        return res.stdout

    def test_full_signal_report_in_stored_order(self):
        self.report['mode'] = 'full'
        for row in (self.trial, self.ref):
            row['summary']['vocals'].update({k: stat(3, i, i + .5) for i, k in
                                             enumerate(('sdri', 'si_sdr', 'bleedless', 'fullness'))})
        text = self.cli()
        self.assertIn('SDR (dB) | SDRi (dB) | SI-SDR (dB) | Bleedless | Fullness | Δ SDR [95% CI] | Wilcoxon p', text)
        self.assertIn('| trial | 3 | 4.00 (5.00) | 0.00 (0.50) | 1.00 (1.50) | 2.00 (2.50) | 3.00 (3.50) '
                      '| -1.25 [-2.00, -0.50] | 0.25 |\n| ref |', text)
        self.assertTrue(text.rstrip().endswith('| — | — |'))  # baseline has no self-comparison
        self.assertNotIn('## Backing', text)
        self.assertNotIn('demix', text)
        self.assertEqual(list(self.root.iterdir()), [self.path])

    def test_karaoke_handoff_keeps_original_baseline_and_cohorts(self):
        self.report['target'] = 'lead'
        for row, objective in ((self.trial, 7.5), (self.ref, 6)):
            s = row['summary']
            s['lead'] = s.pop('vocals')
            s.update(backing={'sdr': stat(2, 3, 3)}, no_backing={'leakage_ratio': stat(1, .0000125, .0000125)},
                     karaoke={'mean_sdr': stat(1, objective, objective)})
        vs = self.trial['vs_baseline']
        vs['lead'] = vs.pop('vocals')
        vs['karaoke'] = {'mean_sdr': {'n': 1, 'mean': 1.5, 'ci95': [1.5, 1.5], 'p': 1}}
        vs['detection'] = {'accuracy': {'n': 4, 'mean': .75, 'ci95': [.25, 1], 'wins': 3, 'losses': 0, 'p': .25}}
        self.ref['detection'] = {'n': 4, 'auc': 0, 'confusion': {'tp': 0, 'fp': 2, 'tn': 0, 'fn': 2}}
        self.trial['detection'] = {'n': 4, 'auc': .875, 'confusion': {'tp': 1, 'fp': 0, 'tn': 2, 'fn': 1}}
        text = self.cli('--rows', 'trial')
        for label in ('baseline `ref`', '## Lead', '## Backing', '## Karaoke objective', '## Strictly absent backing',
                      'Accuracy | AUC | TP | FP | TN | FN', 'Exact McNemar p'):
            self.assertIn(label, text)
        for cells in ('3 | 4.00 (5.00) | -1.25 [-2.00, -0.50] | 0.25', '2 | 3.00 (3.00) | — | —',
                      '1 | 7.50 (7.50) | +1.50 [+1.50, +1.50] | 1', '1 | 1.25e-05 (1.25e-05)',
                      '4 | 0.750 | 0.875 | 1 | 0 | 2 | 1 | 3 | 0 | +0.750 [+0.250, +1.000] | 0.25'):
            self.assertIn(f'| trial | {cells} |', text)
        self.assertNotIn('| ref |', text)
        self.assertNotIn('SDRi', text)

    def test_empty_cohort_and_absent_optional_results(self):
        self.report['target'] = 'lead'
        self.ref['summary'] = {'backing': {'sdr': stat(0, None, None)}}
        self.ref['detection'] = {'n': 0, 'auc': None, 'confusion': dict.fromkeys(('tp', 'fp', 'tn', 'fn'), 0)}
        text = self.cli('--rows', 'ref')
        self.assertIn('| ref | 0 | — | — | — |', text)
        self.assertIn('| ref | 0 | — | — | 0 | 0 | 0 | 0 | — | — | — | — |', text)
        self.assertNotIn('## Karaoke', text)

    def test_speed_uses_exact_roster_and_only_requested_rows(self):
        self.report['rows']['avg'] = self.trial
        for name in ('trial', 'avg'):  # intentionally no ref receipts
            items = self.root / 'runs' / name / 'items'
            items.mkdir(parents=True)
            (items / 'other.json').write_text('not a roster receipt')
            for song, audio, wall, peak in zip(self.report['songs'], [6, 4, 20, 10], [2, 1, 4, 1], [30, 15, 200, 80]):
                (items / f'{song}.json').write_text(json.dumps({'song': song, 'audio_s': audio, 'reserved_mib': 999,
                    'wall_s': wall if name == 'trial' else None, 'peak_mib': peak if name == 'trial' else None}))
        args = ('--rows', 'avg,trial', '--runs', 'runs')
        text = self.cli(*args)
        self.assertLess(text.index('| avg |'), text.index('| trial |'))
        self.assertIn('Mean wall_s/window | RT factor (Σ audio_s / Σ wall_s) | Max allocated MiB', text)
        self.assertIn('| avg | 4 | — | — | — |\n| trial | 4 | 2.00 | 5.00 | 200.0 |', text)
        self.assertIn('Waveform averages have no measured demix time', text)
        (self.root / 'runs' / 'avg' / 'items' / 'a.json').unlink()
        self.cli(*args, error='avg/items/a.json')
        self.cli('--rows', 'bad', error='unknown report row')
        self.cli('--rows', 'ref,ref', error='repeated row')


if __name__ == '__main__':
    unittest.main()
