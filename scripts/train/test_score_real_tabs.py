"""Pair-level regression tests for the real-tab scorer (stdlib unittest)."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import mir_eval
import numpy as np

import score_real_tabs as score


def dense_match(ref, est, with_string):
    """The original scorer, kept as an oracle for small inputs only."""
    def hz(notes):
        code = notes[:, 2] + (128 * notes[:, 3] if with_string else 0)
        return mir_eval.util.midi_to_hz(code)

    pairs = mir_eval.transcription.match_notes(
        ref[:, :2], hz(ref), est[:, :2], hz(est),
        onset_tolerance=0.05, pitch_tolerance=50.0, offset_ratio=None)
    return len(pairs), pairs


def notes(events):
    return np.array([(t, t + 0.1, p, s) for t, p, s in events], dtype=float).reshape(-1, 4)


class TestMatch(unittest.TestCase):
    def check_pairs(self, ref, est):
        for with_string in (False, True):
            with self.subTest(with_string=with_string):
                self.assertEqual(score.match(ref, est, with_string), dense_match(ref, est, with_string))

    def test_empty_and_no_hits(self):
        empty = notes([])
        one = notes([(0, 60, 1)])
        for ref, est in ((empty, empty), (one, empty), (empty, one),
                         (one, notes([(9, 60, 1), (0, 61, 1)]))):
            self.check_pairs(ref, est)

    def test_tie_order_changes_string_accuracy(self):
        # First hit order is est 1, 2, 0, neither time order nor index order.
        # An alternative maximum matching [(0, 2), (1, 0)] gets both strings wrong.
        ref = notes([(1.16, 60, 1), (1.10, 60, 2)])
        est = notes([(1.08, 60, 3), (1.17, 60, 1), (1.13, 60, 2)])
        self.check_pairs(ref, est)
        self.assertEqual(score.match(ref, est, False), (2, [(0, 1), (1, 2)]))

    def test_augmenting_path(self):
        ref = notes([(1, 40, 6), (1.08, 40, 6)])
        est = notes([(1.04, 40, 6), (0.99, 40, 6)])
        self.check_pairs(ref, est)
        self.assertEqual(score.match(ref, est, True), (2, [(0, 1), (1, 0)]))

    def test_shuffled_duplicates_and_chords(self):
        ref = notes([(2, 127, 1), (1, 60, 3), (1, 60, 3), (1, 60, 2), (1, 0, 7)])
        est = notes([(1, 60, 2), (2, 127, 2), (1, 0, 7), (1, 60, 3), (1, 0, 7)])
        est[:, 1] += 10  # Offsets do not participate in either match.
        rng = np.random.default_rng(133)
        for _ in range(12):
            self.check_pairs(rng.permutation(ref), rng.permutation(est))

    def test_round_distance_not_timestamps(self):
        edge = 0.05005
        for a, b in [(0, 0.05), (0, 0.050049), (0, np.nextafter(edge, 0)),
                     (0, edge), (0, np.nextafter(edge, 1)), (0, 0.050051),
                     (1.000049, 1.050051), (1.000051, 1.050104)]:
            with self.subTest(a=a, b=b):
                ref, est = notes([(a, 60, 1)]), notes([(b, 60, 1)])
                self.check_pairs(ref, est)
                self.check_pairs(est, ref)

    def test_pitch_tolerance(self):
        # The file readers supply integer MIDI, but the legacy pitch predicate
        # also works on fractional MIDI. Do not truncate or drop such rows.
        ref = notes([(1, 60, 3)])
        for pitch in (60.49, 60.5, 60.51):
            self.check_pairs(ref, notes([(1, pitch, 3)]))

    def test_randomized(self):
        rng = np.random.default_rng(4861)
        for trial in range(80):
            def draw():
                n = rng.integers(1, 65)
                times = rng.integers(-2, 15, n) / 20 + rng.choice([0, 0.000049, 0.000051], n)
                return notes(zip(times, rng.integers(58, 62, n), rng.integers(1, 4, n)))

            with self.subTest(trial=trial):
                self.check_pairs(draw(), draw())


@unittest.skipUnless(os.environ.get("GVA_CHECK_DEV_BASELINE") == "1", "opt-in local dev benchmark")
class TestDevBaseline(unittest.TestCase):
    def test_archived_dev_rows(self):
        root = Path.home() / "gva_real"
        scratch = Path.home() / "gva_agents/tab-out"
        manifest = scratch / "dev.tsv"
        keys = [Path(line.split("\t")[0]).stem.casefold() for line in manifest.read_text().splitlines()]
        self.assertEqual(len(keys), 16)
        self.assertEqual(len(set(keys)), len(keys))
        for key in keys:  # Check the split before accessing any predictions or scores.
            self.assertNotIn(key, {"ac_dc_highway_to_hell", "pantera_walk"})
            self.assertEqual(hashlib.sha256(key.encode()).digest()[0] % 2, 0)
        links = {p.resolve().stem.casefold(): p.stem for p in (root / "app_in").iterdir()}
        titles = [links[k] for k in keys]
        # Only dev rows may leave the archive reader. No held-out prediction
        # files are opened by the scorer either: give it a dev-only directory.
        expected = json.loads(subprocess.check_output([
            "jq", "--argjson", "dev", json.dumps(titles),
            "[.[] | select(.song as $s | $dev | index($s))]", str(root / "app_head_scores.json")]))
        self.assertEqual(len(expected), len(keys))
        with tempfile.TemporaryDirectory(dir=scratch) as tmp:
            repo = Path(tmp)
            for title in titles:
                for suffix in (".gp5", ".gvtab.json"):
                    name = title + suffix
                    (repo / name).symlink_to(root / "app_head" / name)
            out = repo / "dev-scores.json"
            subprocess.run([sys.executable, "-B", score.__file__, "--manifest", str(manifest),
                            "--repo", str(repo), "--names", str(root / "app_in"), "--out", str(out)],
                           check=True, stdout=subprocess.DEVNULL)
            self.assertEqual(json.loads(out.read_text()), expected)


if __name__ == "__main__":
    unittest.main()
