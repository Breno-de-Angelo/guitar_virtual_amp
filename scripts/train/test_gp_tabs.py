"""Reference-only tests for legacy GP text, track inclusion and frozen relabeling."""
import contextlib
import hashlib
import io
import json
from pathlib import Path
import pickle
import tempfile
import unittest
from unittest.mock import patch

import guitarpro
import numpy as np

import align_tabs as align
import gp_tabs as gp
import relabel_real_tabs as relabel


TUNING = [64, 59, 55, 50, 45, 40]


def raw(text, encoding):
    return text.encode(encoding).decode('latin-1')


class LegacyReader(unittest.TestCase):
    def test_read_and_unroll_mixed_fields_in_each_format(self):
        # A cp1251 track and cp1252 artist in the same binary file. The
        # cp1251 title also includes 0x81, undefined in cp1252.
        with tempfile.TemporaryDirectory() as d:
            for ext in ('gp3', 'gp4', 'gp5'):
                with self.subTest(ext=ext):
                    path = Path(d) / f'example.{ext}'
                    song = guitarpro.Song(title=raw('Тема Ѓ', 'cp1251'), artist=raw('Beyoncé – Live', 'cp1252'))
                    tr = song.tracks[0]
                    tr.name = raw('Ритм-гитара 2', 'cp1251')
                    tr.channel.instrument = 21  # non-guitar GM patch
                    song.measureHeaders[0].isRepeatOpen = True
                    song.measureHeaders[0].repeatClose = 1
                    v = tr.measures[0].voices[0]
                    beat = guitarpro.Beat(v, status=guitarpro.BeatStatus.normal)
                    beat.notes.append(guitarpro.Note(beat, string=2, value=3, type=guitarpro.NoteType.normal))
                    v.beats.append(beat)
                    guitarpro.write(song, str(path), encoding='latin-1')

                    tab = gp.load(path)
                    self.assertEqual((tab.artist, tab.title), ('Beyoncé – Live', 'Тема Ѓ'))
                    self.assertEqual((tab.tracks[0].name, tab.tracks[0].kind), ('Ритм-гитара 2', 'guitar'))
                    self.assertEqual([(n['pitch'], n['string']) for n in tab.notes(0)], [(62, 2), (62, 2)])
                    out = gp.write_unrolled(tab, Path(d) / 'copy')
                    copied = guitarpro.parse(str(out), encoding='latin-1')
                    self.assertEqual((copied.artist, copied.title, copied.tracks[0].name),
                                     (song.artist, song.title, tr.name))
                    self.assertEqual(gp.load(out).order(), [0, 1])

    def test_western_names_are_not_evidence_of_cyrillic(self):
        for text in ('Rítmica', 'François', 'Guitarra acústica', 'Motörhead', '“Été”', 'Gtr. 1'):
            self.assertEqual(gp._legacy_text(raw(text, 'cp1252')), text)

    def test_positive_instrument_evidence_not_just_a_role_or_tuning(self):
        for label in ('гитара', 'Электрогитара', 'Акустическая гитара 1', 'Ритм-гітара 2'):
            self.assertEqual(gp._legacy_kind(label, TUNING, 86, False), 'guitar')
        for label in ('Мелодия', 'Дубль соло', 'Ритм', 'Флейта и гитара', 'Vocal', 'Flauta y Guitarra'):
            self.assertEqual(gp._legacy_kind(label, TUNING, 21, False), 'other')
        self.assertEqual(gp._legacy_kind('Гитара', [64] * 6, 21, False), 'other')
        for label, prog, perc, kind in [('Бас-гитара', 29, False, 'bass'), ('Гитара', 33, False, 'bass'),
                                        ('Ударные', 29, False, 'drums'), ('Гитара', 29, True, 'drums'),
                                        ('Ритм', 29, False, 'guitar'), ('Track', -1, False, 'guitar')]:
            self.assertEqual(gp._legacy_kind(label, TUNING, prog, perc), kind)


class FrozenReferences(unittest.TestCase):
    def test_feature_pickle_only_reconstructs_arrays(self):
        data = np.arange(24, dtype=float).reshape(12, 2)
        stream = io.BytesIO(pickle.dumps({'chroma': data}, protocol=4))
        np.testing.assert_array_equal(relabel._FeatureArrays(stream).load()['chroma'], data)
        with self.assertRaises(pickle.UnpicklingError):
            relabel._FeatureArrays(io.BytesIO(pickle.dumps(Path('not-a-feature')))).load()

    def test_review_cannot_retype_a_different_source_or_instrument(self):
        tab = gp.Tab(Path('source'), 'gp5', tracks=[gp.Track('Solo', TUNING, program=86, kind='other')])
        review = {0: dict(source_sha256='digest', name='Solo', program='86')}
        self.assertEqual(relabel.apply_reviews(tab, 'digest', review, []), [0])
        self.assertEqual(tab.tracks[0].kind, 'other')
        with self.assertRaisesRegex(ValueError, 'source'):
            relabel.apply_reviews(tab, 'changed', review, [])
        for key, value in [('name', 'Other'), ('program', 21), ('kind', 'drums'), ('kind', 'bass')]:
            with patch.object(tab.tracks[0], key, value), self.assertRaisesRegex(ValueError, 'instrument'):
                relabel.apply_reviews(tab, 'digest', review, [])

    def test_stable_first_track_and_original_unrounded_30ms_window(self):
        a = dict(start=0.0, pitch=60, string=1)
        b = dict(a, string=2)
        near = dict(b, start=0.02996)  # would be .0300 in the text file
        edge = dict(a, start=0.03)
        self.assertEqual(relabel.union([[a, edge], [b, near]]), [a, edge])
        self.assertEqual(relabel.union([[b], [a]]), [b])
        chord = [dict(a, start=0.01, pitch=p) for p in range(61, 73)]
        self.assertEqual(relabel.union([[a] + chord, [near]]), [a, *chord, near])  # last 12 retained

    def test_replay_checks_track_bytes_and_preserves_duplicate_rows_and_columns(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            data, splits, out = root / 'dataset', root / 'splits', root / 'out'
            notes = data / 'pairs/toy/notes'
            notes.mkdir(parents=True)
            splits.mkdir()
            src, audio = data / 'toy.gp5', data / 'never-open-audio.flac'
            src.write_bytes(b'synthetic source')
            pairfile = data / 'pairs.tsv'
            pairfile.write_text(f'{audio}\t{src}\ttoy\n')
            tab = gp.Tab(src, 'gp5', bars=[gp.Bar()])
            for name, start, fret, prog, kind in [('A', 0, 0, 29, 'guitar'), ('B', gp.TPQ, 3, 21, 'other')]:
                tab.tracks.append(gp.Track(name, TUNING, program=prog, kind=kind,
                                           bars=[[[gp.Beat(start, gp.TPQ, [gp.TabNote(1, fret)])]]]))
            wp = np.array([[0., 25., 100.], [10., 70., 120.]])  # non-linear inside one bar
            al = {'wp': wp, 'transpose': -2}
            archived = align.aligned_track_notes(tab, 0, al)
            ref, tr = notes / 'all_guitars.txt', notes / '1_A.txt'
            for p in (ref, tr):
                align.write_notes(p, archived)
            side = data / 'toy.gvtab.json'
            side.write_text(json.dumps({'tracks': [{'notes': 1}, {'notes': 1}], 'bar_audio_secs': [0.2, 2.4]}))
            report = dict(id='toy', tab=str(src), audio=str(audio), transpose=-2, all_guitars=str(ref),
                          tracks=[dict(index=0, file=str(tr))], sidecar=str(side))
            (notes.parent / 'report.json').write_text(json.dumps(report))
            review = root / 'reviews.tsv'
            review.write_text('pair_id\tsource_sha256\tindex\tname\tprogram\treason\n'
                              f'toy\t{hashlib.sha256(src.read_bytes()).hexdigest()}\t1\tB\t21\tfixture review\n')
            line = f'{audio}\t{ref}\tgroup\textra\t\r\n'.encode()
            original = line * 2
            (splits / 'dev.tsv').write_bytes(original)
            for split in ('test', 'suspect'):
                (splits / (split + '.tsv')).write_bytes(b'')
            with (patch.object(gp, 'load', return_value=tab),
                  patch.object(relabel, 'replay', return_value=wp) as replay,
                  contextlib.redirect_stdout(io.StringIO())):
                relabel.run(splits, pairfile, root / 'unused', review, out)
                self.assertEqual(replay.call_count, 1)  # duplicate row used the saved path
                self.assertEqual(replay.call_args.args[2], -2)
                corrected = out / 'corrected/pairs/toy/notes/all_guitars.txt'
                self.assertEqual((out / 'old/dev.tsv').read_bytes(), original)
                self.assertEqual((out / 'corrected/dev.tsv').read_bytes(),
                                 original.replace(str(ref).encode(), str(corrected).encode()))
                self.assertEqual(corrected.read_bytes().splitlines(),
                                 [b'0.2000 1.4000 62 95 none 1 0', b'1.4000 1.7333 65 95 none 1 3'])
                # Same bar boundaries, wrong inner warp: cannot substitute a
                # bar-linear mapping or silently publish shifted old notes.
                with np.load(out / 'warps/toy.npz') as saved:
                    checksum = str(saved['source_sha256'])
                np.savez(out / 'warps/toy.npz', source_sha256=checksum, transpose=-2, wp=wp[:, [0, 2]])
                with self.assertRaisesRegex(ValueError, 'frozen track'):
                    relabel.run(splits, pairfile, root / 'unused', review, out)


if __name__ == '__main__':
    unittest.main()
