"""Stage diagnostics must count simultaneous tracks without deduplicating."""
import json
from pathlib import Path
import tempfile
import unittest

import numpy as np

import score_tab_stages as stages


class TestStageNotes(unittest.TestCase):
    def test_pools_only_guitar_tracks_including_empty_parts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'repo').mkdir()
            folder = root / 'notes' / 'example'
            folder.mkdir(parents=True)
            tracks = [{'stem': s} for s in ('guitar (base)', 'bass', 'guitar (solo)', 'guitar')]
            (root / 'repo/example.gvtab.json').write_text(json.dumps({'tracks': tracks}))
            for i in (1, 3):
                (folder / f'track{i}.merged.tsv').write_text('# onset end pitch amplitude\n0.0 0.1 45 0.5\n')
            (folder / 'track4.merged.tsv').write_text('# no hits\n')
            got = stages.stage_notes(root, 'example', 'merged')
            np.testing.assert_array_equal(got, [[0.0, 0.1, 45, 0.5]] * 2)
            with self.assertRaises(FileNotFoundError):
                stages.stage_notes(root, 'example', 'raw')


if __name__ == '__main__':
    unittest.main()
