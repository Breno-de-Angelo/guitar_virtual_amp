"""Synthetic CLI/metric tests: no recordings, checkpoints, Torch or GPU needed."""
import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import score_voice as sv  # sets thread limits before importing numerical libraries
import numpy as np
import soundfile as sf


class NumpyMetrics:
    """Pinned MSST SDR formula; sentinels for the expensive full-mode calls."""
    @staticmethod
    def sdr(ref, est):
        assert ref.dtype == est.dtype == np.float64 and ref.ndim == est.ndim == 3
        num = np.sum(ref ** 2, axis=(1, 2))
        den = np.sum((ref - est) ** 2, axis=(1, 2))
        return 10 * np.log10((num + 1e-8) / (den + 1e-8))

    si_sdr = staticmethod(lambda ref, est: 13.0)
    bleed_full = staticmethod(lambda ref, est: (27.0, 41.0))


def bootstrap_ci(d):
    draws = np.random.default_rng(0).choice(d, (10000, len(d)))
    return np.percentile(draws.mean(axis=1), [2.5, 97.5]).tolist()


class MetricsTest(unittest.TestCase):
    def test_sdr_bit_for_bit_with_full_scorer(self):
        rng = np.random.default_rng(123)
        for scale in (1., 1e-8):
            ref = (scale * rng.normal(size=(12973, 2))).astype(np.float32).T
            for est in (ref, np.zeros_like(ref), ref * .37, ref[:, ::-1]):
                self.assertEqual(sv.fast_sdr(ref, est), sv.score(ref, est, ref, NumpyMetrics)['sdr'])

    def test_gate_boundary_zero_mids_and_floor(self):
        lead, back = np.zeros((2, 50), np.float32), np.zeros((2, 50), np.float32)
        lead[:, :47], back[:, 47:] = 1, 1
        share = sv.mid_share(lead, back)
        self.assertEqual(share, 0.06)
        self.assertEqual(sv.detection([True], [share])['confusion']['tp'], 1)
        lead[1] *= -1
        back[1] *= -1
        self.assertEqual(sv.mid_share(lead, back), 0.)
        back[:] = 1e-10
        self.assertAlmostEqual(sv.mid_share(lead, back), 50 * 1e-20 / 1e-12)

    def test_rank_auc_and_signed_rank(self):
        for labels in ([], [False], [True, True]):
            self.assertIsNone(sv.detection(labels, [0.] * len(labels))['auc'])
        self.assertEqual(sv.detection([True, False], [.01, .01])['auc'], .5)
        self.assertEqual(sv.detection([True, False], [.01, .02])['auc'], 0.)
        self.assertEqual(sv.paired(np.zeros(3)), {'n': 3, 'mean': 0., 'ci95': [0., 0.], 'p': 1.})
        self.assertEqual(sv.paired(np.array([-2.])), {'n': 1, 'mean': -2., 'ci95': [-2., -2.], 'p': 1.})
        d = np.arange(1., 7.)
        self.assertEqual(sv.paired(d), {'n': 6, 'mean': 3.5, 'ci95': bootstrap_ci(d), 'p': 2 / 64})


class ReportTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.data, self.runs, self.ids, self.out = (root / k for k in ('data', 'runs', 'ids.txt', 'scores.json'))
        for d in (self.data / 'audio', self.data / 'meta', self.runs / 'A', self.runs / 'B'):
            d.mkdir(parents=True)
        # Edge is exactly 10% backing in stereo, but its backing vanishes in the mid.
        cases = [('edge', .375, (.125, -.125), True), ('bare', .25, (0, 0), True),
                 ('faint', .25, (.03125, .03125), True), ('choir', 0, (.125, .125), True),
                 ('unknown', .25, (.125, .125), False), ('silent', 0, (0, 0), True)]
        self.songs = [s for s, *_ in cases]
        self.ids.write_text('\n'.join(self.songs) + '\n')
        for s, l, b, split in cases:
            refs = self.write_refs(s, l, b, split)
            for r in ('A', 'B'):
                est = {k: refs[k] for k in ('vocals', 'lead', 'backing')}
                if r == 'A' and s == 'bare':
                    est['backing'] = refs['lead'] * .5
                if r == 'B' and s == 'edge':
                    est = {k: x * 0 for k, x in est.items()}
                self.write_estimates(r, s, est)

    def write_refs(self, s, l, b, split=True):
        lead = np.full((64, 2), l, dtype=np.float32)
        back = np.tile(np.float32(b), (64, 1))
        vocals = lead + back
        refs = {'lead': lead, 'backing': back, 'vocals': vocals, 'mix': vocals + .0625}
        for k, x in refs.items():
            sf.write(self.data / 'audio' / f'{s}__{k}.flac', x, sv.RATE, subtype='PCM_24')
        (self.data / 'meta' / f'{s}.json').write_text(json.dumps({'split_eligible': split, 'frames': 64}))
        return refs

    def write_estimates(self, r, s, est):
        for k, x in est.items():
            sf.write(sv.output(self.runs / r, s, k), x, sv.RATE, subtype='FLOAT')

    def cli(self, target='lead', rows='B,A', baseline='A', full=False, out=None):
        out = out or self.out
        args = ['--data', str(self.data), '--runs', str(self.runs), '--songs', str(self.ids),
                '--rows', rows, '--baseline', baseline, '--target', target, '--out', str(out)]
        with redirect_stdout(io.StringIO()):
            sv.main(args + (['--msst', 'unused'] if full else ['--sdr-only']))
        return json.loads((out / 'report.json' if out.is_dir() else out).read_text())

    def reject(self, message, **args):
        err = io.StringIO()
        with redirect_stderr(err), self.assertRaises(SystemExit) as exc:
            self.cli(**args)
        self.assertEqual(exc.exception.code, 2)
        self.assertIn(message, err.getvalue())

    def test_roles_cohorts_metrics_and_pairing(self):
        with patch.object(sv, 'load_metrics', side_effect=AssertionError('MSST imported in fast mode')):
            report = self.cli()
        self.assertEqual(report['songs'], self.songs)
        self.assertEqual(report['n_songs'], 6)
        self.assertEqual(report['cohorts'], {
            'lead': {'n': 3, 'excluded': {'split_ineligible': 1, 'silent_lead': 2}},
            'backing': {'n': 2, 'excluded': {'split_ineligible': 1, 'silent_roles': 1, 'below_true_threshold': 2}},
            'karaoke': {'n': 1, 'excluded': {'split_ineligible': 1, 'silent_roles': 1,
                                            'below_true_threshold': 2, 'silent_lead': 1}},
            'no_backing': {'n': 1, 'excluded': {'split_ineligible': 1, 'silent_roles': 1, 'nonzero_backing': 3}},
            'detection': {'n': 4, 'excluded': {'split_ineligible': 1, 'silent_roles': 1}}})
        a, b = (report['rows'][r] for r in ('A', 'B'))
        for row in (a, b):
            self.assertEqual([s for s in self.songs if 'karaoke' in row['per_song'][s]], ['edge'])
            edge = row['per_song']['edge']
            expected = (edge['lead']['sdr'] + edge['backing']['sdr']) / 2
            self.assertEqual(edge['karaoke'], {'mean_sdr': expected})
            self.assertEqual(row['summary']['karaoke']['mean_sdr'], {'n': 1, 'mean': expected, 'median': expected})
        self.assertEqual(b['vs_baseline']['detection']['accuracy'],
                         {'n': 4, 'mean': .25, 'ci95': [0., .75], 'p': 1., 'wins': 1, 'losses': 0})
        self.assertEqual(a['per_song']['unknown'], {})
        self.assertNotIn('backing', a['per_song']['faint'])
        self.assertNotIn('lead', a['per_song']['choir'])
        self.assertEqual(report['truth']['edge']['true_backing_share'], .1)
        self.assertEqual(a['per_song']['edge']['pred_backing_share'], 0.)
        self.assertEqual(a['summary']['no_backing']['leakage_ratio'], {'n': 1, 'mean': .25, 'median': .25})
        self.assertEqual(a['detection'], {'n': 4, 'auc': .5, 'confusion': {'tp': 1, 'tn': 1, 'fp': 1, 'fn': 1}})
        self.assertEqual(b['per_song']['edge']['lead']['sdr'], 0.)  # zero estimate is not a missing song
        ids = ('edge', 'bare', 'faint')
        before, after = (np.array([row['per_song'][s]['lead']['sdr'] for s in ids]) for row in (a, b))
        self.assertEqual(b['summary']['lead']['sdr'], {'n': 3, 'mean': np.mean(after), 'median': np.median(after)})
        self.assertEqual(b['vs_baseline']['lead']['sdr'], sv.paired(after - before))
        self.assertEqual(a['vs_baseline'], {})

    def test_paired_karaoke_and_mcnemar_in_any_row_order(self):
        songs = ['p3', 'p0', 'p5', 'p2', 'p6', 'p1', 'p4']  # intentionally not lexical
        self.ids.write_text('\n'.join(songs))
        (self.runs / 'C').mkdir()
        for i, s in enumerate(songs):
            refs = self.write_refs(s, .25, (.125, .125))
            # On these positives A detects indices 0 and 6; B detects 1 through 6.
            scales = [('A', 1 if i == 6 else 3, 4 if i in (0, 6) else 0), ('B', (i + 1) / 8, .5 if i else 0),
                      ('C', (7 - i) / 8, .5 if i % 2 else 0)]
            for r, lead, back in scales:
                self.write_estimates(r, s, {'lead': refs['lead'] * lead, 'backing': refs['backing'] * back})
        report = self.cli(rows='A,B,C')
        self.assertEqual(report, self.cli(rows='C,B,A'))
        scores = {}
        for r, row in report['rows'].items():
            items = [row['per_song'][s] for s in songs]
            scores[r] = np.array([(v['lead']['sdr'] + v['backing']['sdr']) / 2 for v in items])
            self.assertEqual([v['karaoke']['mean_sdr'] for v in items], scores[r].tolist())
            self.assertEqual(row['summary']['karaoke']['mean_sdr'],
                             {'n': 7, 'mean': scores[r].mean(), 'median': np.median(scores[r])})
        vs = report['rows']['B']['vs_baseline']
        d = scores['B'] - scores['A']
        self.assertTrue((d[:6] > 0).all())
        self.assertGreater(-d[6], d[:6].max())  # the sole loss has rank 7; 19 subset rank sums are <= 7
        self.assertEqual(vs['karaoke']['mean_sdr'], {'n': 7, 'mean': d.mean(), 'ci95': bootstrap_ci(d), 'p': 38 / 128})
        # Five wins, one loss and one tie: bootstrap all seven, but test Binomial(6, 1/2).
        self.assertEqual(vs['detection']['accuracy'], {'n': 7, 'mean': 4 / 7, 'wins': 5, 'losses': 1,
                                                       'ci95': bootstrap_ci([-1, 1, 1, 1, 1, 1, 0]), 'p': 14 / 64})

    def test_full_dispatch_sdri_and_exact_fast_report(self):
        fast = self.cli()
        with patch.object(sv, 'load_metrics', return_value=NumpyMetrics):
            full = self.cli(full=True, out=self.out.parent / 'full')
        self.assertEqual(full['cohorts'], fast['cohorts'])
        for r, row in full['rows'].items():
            fast_row = fast['rows'][r]
            for s, item in row['per_song'].items():
                self.assertEqual(item.get('karaoke'), fast_row['per_song'][s].get('karaoke'))
                for k in ('lead', 'backing'):
                    if k in item:
                        self.assertEqual(item[k]['sdr'], fast_row['per_song'][s][k]['sdr'])
                        self.assertEqual([item[k][mt] for mt in ('si_sdr', 'bleedless', 'fullness')], [13., 27., 41.])
            for k, mt in (('lead', 'sdr'), ('backing', 'sdr'), ('karaoke', 'mean_sdr')):
                for section in ('summary', 'vs_baseline') if r != 'A' else ('summary',):
                    self.assertEqual(row[section][k][mt], fast_row[section][k][mt])
            if r != 'A':
                self.assertEqual(row['vs_baseline']['detection'], fast_row['vs_baseline']['detection'])
        v = full['rows']['A']['per_song']['bare']['lead']
        mix_sdr = 10 * np.log10((128 * .25**2 + 1e-8) / (128 * .0625**2 + 1e-8))
        self.assertEqual(v['sdri'], v['sdr'] - mix_sdr)

    def test_all_vocals_and_empty_role_cohort(self):
        sv.output(self.runs / 'A', 'unknown', 'backing').unlink()  # not a required estimate for vocals
        report = self.cli(target='vocals')
        self.assertEqual(report['cohorts'], {'vocals': {'n': 5, 'excluded': {'silent_vocals': 1}}})
        self.assertIn('vocals', report['rows']['A']['per_song']['unknown'])
        self.assertNotIn('detection', report['rows']['A'])
        self.ids.write_text('silent\n')  # other completed songs must not enter the report
        empty = self.cli()['rows']['B']
        self.assertEqual(empty['detection'], {'n': 0, 'auc': None, 'confusion': dict.fromkeys(('tp', 'tn', 'fp', 'fn'), 0)})
        self.assertEqual(empty['summary']['backing']['sdr'], {'n': 0, 'mean': None, 'median': None})
        self.assertEqual(empty['vs_baseline']['lead']['sdr'], {'n': 0, 'mean': None, 'ci95': None, 'p': None})
        self.assertEqual(empty['summary']['karaoke']['mean_sdr'], {'n': 0, 'mean': None, 'median': None})
        self.assertEqual(empty['vs_baseline']['karaoke']['mean_sdr'], {'n': 0, 'mean': None, 'ci95': None, 'p': None})
        self.assertEqual(empty['vs_baseline']['detection']['accuracy'],
                         {'n': 0, 'mean': None, 'ci95': None, 'p': None, 'wins': 0, 'losses': 0})

    def test_one_class_detection_with_and_without_discordance(self):
        # Both miss the anti-phase edge and detect choir: same decisions, not perfect accuracy.
        self.ids.write_text('edge\nchoir')
        row = self.cli()['rows']['B']
        self.assertIsNone(row['detection']['auc'])
        self.assertEqual(row['vs_baseline']['detection']['accuracy'],
                         {'n': 2, 'mean': 0., 'ci95': [0., 0.], 'p': 1., 'wins': 0, 'losses': 0})
        # Only negatives, one strictly absent and one faint: A adds one false positive vs B.
        self.ids.write_text('bare\nfaint')
        row = self.cli(baseline='B')['rows']['A']
        self.assertIsNone(row['detection']['auc'])
        self.assertEqual(row['vs_baseline']['detection']['accuracy'],
                         {'n': 2, 'mean': -.5, 'ci95': [-1., 0.], 'p': 1., 'wins': 0, 'losses': 1})

    def test_roster_metadata_and_reference_errors(self):
        self.reject('--baseline', baseline='not_listed')
        self.reject('repeated row', rows='A,A')
        for text in ('', 'bare\nbare'):
            self.ids.write_text(text)
            self.reject('song list')
        self.ids.write_text('unknown')
        meta = self.data / 'meta' / 'unknown.json'
        meta.write_text('{"split_eligible": "false"}')
        self.reject('boolean split_eligible')
        meta.write_text('{"split_eligible": false, "frames": 12}')
        self.reject('frames disagrees')
        meta.unlink()
        self.reject('unknown.json')
        meta.write_text('{"split_eligible": false}')
        ref = self.data / 'audio' / 'unknown__backing.flac'
        sf.write(ref, np.zeros((63, 2)), sv.RATE)
        self.reject('mismatched length', target='vocals')
        ref.unlink()
        self.reject(ref.name, target='vocals')
        self.assertFalse(self.out.exists())

    def test_even_excluded_estimates_must_be_complete_and_finite(self):
        self.ids.write_text('unknown')
        p = sv.output(self.runs / 'B', 'unknown', 'backing')
        for rate, x, message in ((16000, np.zeros((64, 2)), 'Hz stereo'), (sv.RATE, np.zeros(64), 'Hz stereo'),
                                 (sv.RATE, np.zeros((63, 2)), 'mismatched length'),
                                 (sv.RATE, np.full((64, 2), np.nan), 'not finite')):
            with self.subTest(message=message):
                sf.write(p, x, rate, subtype='FLOAT')
                self.reject(message)
        p.unlink()
        self.reject(str(p))
        self.assertFalse(self.out.exists())

    def test_nonfinite_metric_does_not_replace_report(self):
        self.out.write_text('old report')
        with patch.object(sv, 'load_metrics', return_value=NumpyMetrics), patch.object(NumpyMetrics, 'si_sdr', return_value=np.inf):
            self.reject('B/edge/lead: non-finite si_sdr', full=True)
        self.assertEqual(self.out.read_text(), 'old report')


if __name__ == '__main__':
    unittest.main()
