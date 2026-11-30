import unittest

from compare_real_tabs import METRICS, paired, summarize


def row(song, score, n=10):
    return dict(song=song, group='real/clean', n_ref=n, **dict.fromkeys(METRICS, score))


class TestPairedScores(unittest.TestCase):
    def test_align_by_song_and_weight_songs_equally(self):
        before = [row('a', 0.5), row('b', 0.75, 100)]
        after = [row('b', 0.5, 100), row('a', 0.75)]
        report = summarize(paired(before, after), samples=200)
        self.assertEqual(report['all'], report['real/clean'])
        self.assertEqual(report['all']['n'], 2)
        self.assertEqual(report['all']['metrics']['note_f'],
                         dict(baseline=0.625, candidate=0.625, delta=0.,
                              ci95=[-0.25, 0.25], wins=1, ties=0, losses=1))

    def test_rejects_partial_or_unpaired_reports(self):
        for a, b in [([], []), ([row('a', 1)], [row('b', 1)]),
                     ([row('a', 1)] * 2, [row('a', 1)]),
                     ([row('a', 1)], [row('a', 1, 20)])]:
            with self.subTest(a=a, b=b), self.assertRaises(ValueError):
                list(paired(a, b))


if __name__ == '__main__':
    unittest.main()
