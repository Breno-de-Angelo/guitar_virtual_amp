import tempfile
import unittest
from pathlib import Path

from score_alternate_tabs import alternates, summarize


class AlternateTabs(unittest.TestCase):
    def test_deduplicates_source_and_labels_and_ignores_rejections(self):
        with tempfile.TemporaryDirectory() as directory:
            p = Path(directory)
            reports = []
            for i, (gp, union, status) in enumerate([('a', 'first', 'accepted'), ('a', 'other', 'accepted'),
                                                      ('b', 'first', 'accepted'), ('c', 'third', 'accepted'),
                                                      ('d', 'bad', 'rejected'), ('e', '', 'accepted')]):
                source, labels = p / f'{i}.gp', p / f'{i}.txt'
                source.write_text(gp)
                labels.write_text(union)
                reports.append(dict(id=str(i), tab=str(source), all_guitars=str(labels), status=status))
            self.assertEqual(list(alternates(reports, '0', p / '0.txt')), [('3', p / '3.txt')])

    def test_each_recording_gets_one_vote_and_primary_uses_same_subset(self):
        def row(a, alternatives):
            return dict(primary={'m': a}, alternates=[dict(agreement=v, models={'m': v}) for v in alternatives])
        r = summarize([row([1., 0.], [[0., 0.], [0., 0.]]), row([0., 1.], [[1., 1.]])])
        self.assertEqual((r['songs'], r['alternates']), (2, 3))
        self.assertEqual(r['alternative'], {'m': [0.5, 0.5]})
        self.assertEqual(r['primary'], {'m': [0.5, 0.5]})
        self.assertEqual(summarize([]), {'songs': 0, 'alternates': 0})
