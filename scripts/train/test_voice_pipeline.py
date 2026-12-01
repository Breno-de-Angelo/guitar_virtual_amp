"""Synthetic CPU regressions. Run: python -m unittest discover -s scripts/train -p test_voice_pipeline.py"""
import hashlib
import io
import json
import subprocess
import sys
import tempfile
import unittest
import zipfile
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

import numpy as np
import soundfile as sf

SCRIPTS = Path(__file__).resolve().parent
# Also support `python -m unittest scripts/train/test_voice_pipeline.py`.
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))
import bench_voice
import fetch_voice_models

RATE = 44_100
PCM24_TOL = 2 * 2**-23  # identities combine independently quantized FLACs


def write_archive(path, songs):
    """Tracks are (label, samples); None makes a metadata-only planning fixture."""
    with zipfile.ZipFile(path, 'w') as z:
        for song, stems in songs.items():
            base = f'db/{song}'
            meta = []
            for stem, tracks in stems.items():
                entries = []
                for i, (label, samples) in enumerate(tracks):
                    entries.append({'id': str(i), 'trackType': label})
                    if samples is not None:
                        wav = io.BytesIO()
                        sf.write(wav, np.asarray(samples, dtype='float32'), RATE,
                                 format='WAV', subtype='PCM_16')
                        # ZipInfo fixes the timestamp; the dyadic input samples are exact in PCM16.
                        z.writestr(zipfile.ZipInfo(f'{base}/{stem}/{i}.wav'), wav.getvalue())
                meta.append({'stemName': stem, 'tracks': entries})
            z.writestr(zipfile.ZipInfo(f'{base}/data.json'), json.dumps({'stems': meta}))


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


class FileCase(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))

    def cli(self, script, *args, error=None):
        result = subprocess.run([sys.executable, SCRIPTS / script, *args], capture_output=True,
                                text=True, timeout=30)
        if error is None:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertIn(error, result.stderr)


class PrepareVoiceTests(FileCase):
    def prepare(self, songs, held, split='test', error=None):
        archive, ids, out = self.root / 'fixture.zip', self.root / 'held.txt', self.root / 'data'
        write_archive(archive, songs)
        ids.write_text(''.join(s + '\n' for s in held))
        self.cli('prepare_voice.py', '--zip', archive, '--guitar-test', ids, '--out', out,
                 '--set', split, error=error)
        return out

    def window(self, out, song, frames):
        meta = json.loads((out / 'meta' / f'{song}.json').read_text())
        self.assertEqual((meta['song'], meta['start'], meta['frames'], meta['rate']),
                         (song, 0, frames, RATE))
        audio = {}
        for role in ('mix', 'lead', 'backing', 'vocals'):
            path = out / 'audio' / f'{song}__{role}.flac'
            info = sf.info(path)
            self.assertEqual((info.format, info.subtype), ('FLAC', 'PCM_24'))
            audio[role], sr = sf.read(path, dtype='float32', always_2d=True)
            self.assertEqual((sr, audio[role].shape), (RATE, (frames, 2)))
        return meta, audio

    def test_frozen_split_is_disjoint_stratified_and_order_independent(self):
        songs, held, guitarless = {}, {'instrumental'}, set()
        strata = [set(), set()]
        for backing, stratum in enumerate(strata):
            for i in range(30):
                song = f'song-{backing}-{i:02}'
                vocal = [('lead_male_singer', None)]
                if backing:
                    vocal.append(('background_vocals', None))
                songs[song] = {'vocals': vocal}
                if i < 22:
                    songs[song]['guitar'] = [('acoustic_guitar', None)]
                else:
                    guitarless.add(song)
                if i < 12:
                    held.add(song)
                stratum.add(song)
        songs['instrumental'] = {'guitar': [('acoustic_guitar', None)]}
        out = self.prepare(songs, sorted(held), 'plan')
        names = ('dev', 'test', 'reserve', 'test24')
        plan = {k: (out / f'{k}.txt').read_text().splitlines() for k in names}

        def key(s):
            return hashlib.sha256(('voice-v1:' + s).encode()).digest()

        test = (held - {'instrumental'}) | {s for s in guitarless if key(s)[-1] % 2 == 0}
        self.assertEqual(set(plan['test']), test)
        self.assertCountEqual(plan['dev'] + plan['test'] + plan['reserve'], set.union(*strata))
        for stratum in strata:
            rest = sorted(stratum - test, key=key)
            for split, want in [('dev', rest[:8]), ('reserve', rest[8:]),
                                ('test', sorted(stratum & test, key=key))]:
                self.assertEqual([s for s in plan[split] if s in stratum], want)
        self.assertEqual(plan['test24'], plan['test'][:24])
        self.assertEqual([s in strata[1] for s in plan['test24']], [False, True] * 12)

        # Reordering the archive/holdout is harmless; changing membership must not overwrite it.
        self.prepare(dict(reversed(songs.items())), sorted(held, reverse=True), 'plan')
        self.prepare(songs, sorted(held | {'song-0-12'}), 'plan', error='disagrees with this split')
        self.assertEqual({k: (out / f'{k}.txt').read_text().splitlines() for k in names}, plan)

    def test_shared_gain_survives_cancellation_mono_and_uneven_lengths(self):
        backing = np.array([[-.875, -.625], [.75, .625], [-.5, .25], [0, -.375], [.375, -.25]])
        song = {'vocals': [('lead_female_singer', [[.75, .5], [-.5, -.375]]),
                           ('lead_male_singer', [.75, -.75, .25, .5]),
                           ('background_vocals', backing)],
                'guitar': [('acoustic_guitar', [-.5, .25, .125])],
                'piano': [('piano', [[0, 0], [0, 0], [0, 0], [.125, -.25], [0, .125], [.75, -.75]])]}
        out = self.prepare({'cancel': song}, ['cancel'])
        meta, audio = self.window(out, 'cancel', 5)
        # The loudest sample is in lead, not in vocals or mix. The sixth piano frame is outside the window.
        lead = np.array([[1.5, 1.25], [-1.25, -1.125], [.25, .25], [.5, .5], [0, 0]])
        inst = np.array([[-.5, -.5], [.25, .25], [.125, .125], [.125, -.25], [0, .125]])
        gain = .99 / 1.5
        self.assertAlmostEqual(meta['gain'], gain)
        self.assertTrue(meta['split_eligible'])
        for role, raw in [('lead', lead), ('backing', backing), ('vocals', lead + backing),
                          ('mix', lead + backing + inst)]:
            np.testing.assert_allclose(audio[role], raw * gain, rtol=0, atol=PCM24_TOL)
        np.testing.assert_allclose(audio['vocals'], audio['lead'] + audio['backing'], rtol=0, atol=PCM24_TOL)
        np.testing.assert_allclose(audio['mix'] - audio['vocals'], inst * gain, rtol=0, atol=PCM24_TOL)

    def test_unassigned_vocal_counts_in_total_but_not_lead_or_backing(self):
        lead = np.array([[.25, -.25], [.125, .25]])
        back = np.array([[-.125, .125], [.25, -.125]])
        other = np.array([[.125, .5], [-.5, .25]])
        tracks = [('lead_female_singer', lead), ('background_vocals', back), ('vocoder', other)]
        out = self.prepare({'unassigned': {'vocals': tracks, 'guitar': [('acoustic_guitar', [0])]}},
                           ['unassigned'])
        meta, audio = self.window(out, 'unassigned', 2)
        self.assertFalse(meta['split_eligible'])
        self.assertCountEqual(meta['vocal_types'], [label for label, _ in tracks])
        for role, want in [('lead', lead), ('backing', back), ('vocals', lead + back + other),
                           ('mix', lead + back + other)]:
            np.testing.assert_array_equal(audio[role], want)

    def test_silent_and_absent_backing_have_zero_full_length_reference(self):
        lead = [[.25, -.5], [.5, .25], [-.125, .125]]
        songs = {s: {'vocals': [('lead_male_singer', lead)], 'guitar': [('acoustic_guitar', [0])]}
                 for s in ('absent', 'silent')}
        songs['silent']['vocals'].append(('background_vocals', [0]))
        out = self.prepare(songs, songs)
        for song in songs:
            with self.subTest(song=song):
                meta, audio = self.window(out, song, len(lead))
                self.assertEqual('background_vocals' in meta['vocal_types'], song == 'silent')
                self.assertTrue(meta['split_eligible'])
                self.assertEqual(meta['gain'], 1.)
                np.testing.assert_array_equal(audio['backing'], np.zeros_like(lead))
                np.testing.assert_array_equal(audio['vocals'], lead)
                np.testing.assert_array_equal(audio['lead'], lead)


class BenchVoiceTests(FileCase):
    def setUp(self):
        super().setUp()
        data, self.runs = self.root / 'data', self.root / 'runs'
        (data / 'audio').mkdir(parents=True)
        self.mix_path = data / 'audio' / 'song__mix.flac'
        t = np.arange(17, dtype='float32')
        self.mix = np.column_stack((.5 + t / 64, -.25 - t / 64))
        sf.write(self.mix_path, self.mix, RATE, subtype='PCM_24')
        songs = data / 'dev.txt'
        songs.write_text('song\n')
        self.common = ('--data', data, '--runs', self.runs, '--songs', songs, '--device', 'cpu')
        self.one = np.column_stack((1.5 + t / 128, -1.875 + t / 64))
        self.two = np.column_stack((1.25 - t / 32, -1.125 - t / 128))

    def complete(self, name, samples):
        row = self.runs / name
        (row / 'items').mkdir(parents=True)
        (row / 'settings.json').write_text(json.dumps({'version': 1, 'target': 'vocals', 'input': 'mix',
            'total': None, 'ensemble': None, 'upstream': {}, 'config': name + '.yaml', 'stem': 'vocals'}))
        path = row / 'song__vocals.wav'
        sf.write(path, samples, RATE, subtype='FLOAT')
        (row / 'items' / 'song.json').write_text(json.dumps({'song': 'song', 'inputs': [sha256(self.mix_path)],
            'audio_s': len(self.mix) / RATE, 'wall_s': 0., 'peak_mib': None, 'reserved_mib': None}))
        return path

    def average(self, error=None):
        self.cli('bench_voice.py', *self.common, '--name', 'avg', '--target', 'vocals',
                 '--ensemble', 'one', 'two', error=error)

    def direct_args(self):
        # Parsed as model arguments, never opened: preflight rejects them or the test supplies a stub.
        return (*self.common, '--name', 'direct', '--target', 'lead', '--input', 'mix',
                '--msst', 'unused', '--config', 'unused.yaml', '--ckpt', 'unused.ckpt', '--stem', 'lead')

    def test_ensemble_cli_writes_exact_float_average_and_fingerprints(self):
        paths = [self.complete('one', self.one), self.complete('two', self.two)]
        self.average()
        avg = self.runs / 'avg'
        path = avg / 'song__vocals.wav'
        y, sr = sf.read(path, dtype='float32', always_2d=True)
        self.assertEqual((sr, sf.info(path).subtype, y.shape), (RATE, 'FLOAT', self.mix.shape))
        np.testing.assert_array_equal(y, (self.one + self.two) * .5)  # includes samples above +1 and below -1
        settings = json.loads((avg / 'settings.json').read_text())
        self.assertEqual(settings['upstream'], {p.parent.name: sha256(p.parent / 'settings.json') for p in paths})
        receipt = json.loads((avg / 'items' / 'song.json').read_text())
        self.assertEqual(receipt['inputs'], [sha256(p) for p in paths])
        self.assertEqual(receipt['audio_s'], len(y) / RATE)
        self.average()  # unchanged settings and inputs can resume

    def test_ensemble_refuses_reuse_after_settings_or_input_change(self):
        first = self.complete('one', self.one)
        self.complete('two', self.two)
        self.average()
        avg = self.runs / 'avg'
        saved = {p: p.read_bytes() for p in (avg / 'song__vocals.wav', avg / 'items' / 'song.json')}
        settings = first.parent / 'settings.json'
        original = settings.read_text()
        settings.write_text(json.dumps({**json.loads(original), 'stem': 'different'}))
        self.average(error='other settings')
        settings.write_text(original)
        sf.write(first, self.one[::-1], RATE, subtype='FLOAT')  # same path, format, shape and size
        self.average(error='input changed')
        for path, old in saved.items():
            self.assertEqual(path.read_bytes(), old)

    def test_ensemble_rejects_mismatched_frame_count_and_mono(self):
        self.complete('one', self.one)
        second = self.complete('two', self.two)
        for malformed, error in [(self.two[:-1], 'output shape'), (self.two[:, 0], 'stereo')]:
            with self.subTest(shape=malformed.shape):
                sf.write(second, malformed, RATE, subtype='FLOAT')
                self.average(error=error)
                self.assertFalse((self.runs / 'avg' / 'items' / 'song.json').exists())
                self.assertFalse((self.runs / 'avg' / 'song__vocals.wav').exists())

    def test_direct_single_head_requires_an_estimated_total_or_native_backing(self):
        for extra, error in [((), 'direct karaoke requires'), (('--total', 'mix'), 'estimated-vocals'),
                             (('--total', 'oracle'), 'estimated-vocals')]:
            with self.subTest(extra=extra):
                self.cli('bench_voice.py', *self.direct_args(), *extra, error=error)
                self.assertFalse((self.runs / 'direct' / 'song__backing.wav').exists())

    def test_direct_residual_subtracts_lead_from_estimated_vocals_not_mix(self):
        total, lead = self.mix / 2, self.mix / 8
        self.complete('total', total)
        args = [str(x) for x in ('bench_voice.py', *self.direct_args(), '--total', 'total')]
        with patch.object(bench_voice, 'Model') as model, patch.object(sys, 'argv', args), redirect_stdout(io.StringIO()):
            model.return_value.settings = {'model_type': 'fixture'}
            model.return_value.run.return_value = ({'lead': lead.T}, {'wall_s': 0., 'peak_mib': None, 'reserved_mib': None})
            bench_voice.main()
        np.testing.assert_array_equal(model.return_value.run.call_args.args[0], self.mix.T)
        for role, expected in [('lead', lead), ('backing', total - lead)]:
            y, _ = sf.read(self.runs / 'direct' / f'song__{role}.wav', dtype='float32')
            np.testing.assert_array_equal(y, expected)


    def test_rebase_reuses_exact_direct_lead_and_a_new_estimated_total(self):
        lead = self.mix / 4
        self.complete('old', self.mix)
        self.complete('new', self.mix / 2)
        args = [str(x) for x in ('bench_voice.py', *self.direct_args(), '--total', 'old')]
        with patch.object(bench_voice, 'Model') as model, patch.object(sys, 'argv', args), redirect_stdout(io.StringIO()):
            model.return_value.settings = {'ckpt_sha256': 'fixture'}
            model.return_value.run.return_value = ({'lead': lead.T}, {'wall_s': 1., 'peak_mib': None})
            bench_voice.main()
        args = (*self.common, '--name', 'reused', '--target', 'lead', '--reuse-direct-lead', 'direct', '--total', 'new')
        self.cli('bench_voice.py', *args)
        for role, expected in [('lead', lead), ('backing', self.mix / 2 - lead)]:
            got, _ = sf.read(self.runs / 'reused' / f'song__{role}.wav', dtype='float32')
            np.testing.assert_array_equal(got, expected)
        settings = json.loads((self.runs / 'reused/settings.json').read_text())
        self.assertEqual(set(settings['upstream']), {'direct', 'new'})
        self.assertEqual(settings['reuse_direct_lead'], 'direct')
        receipt = json.loads((self.runs / 'reused/items/song.json').read_text())
        self.assertIsNone(receipt['wall_s'])
        self.cli('bench_voice.py', *args, '--total', 'mix', error='estimated --total')
        self.cli('bench_voice.py', *args, '--reuse-direct-lead', 'old', error='original model run')
        sf.write(self.mix_path, self.mix[::-1], RATE, subtype='PCM_24')
        self.cli('bench_voice.py', *args, error='not inferred on this mix')


class VerifyAssetTests(FileCase):
    def test_git_blob_and_lfs_use_their_own_digest_and_size(self):
        path = self.root / 'asset'
        payload = b'hello\n'
        git = {'size': len(payload), 'oid': 'ce013625030ba8dba906f756967f9e9ca394464a'}  # git blob of hello LF
        lfs = {**git, 'oid': '0' * 40, 'lfs': {'oid': hashlib.sha256(payload).hexdigest()}}
        for entry in (git, lfs):
            with self.subTest(kind='lfs' if 'lfs' in entry else 'git'):
                self.assertFalse(fetch_voice_models.verified(path, entry))
                path.write_bytes(payload)
                self.assertTrue(fetch_voice_models.verified(path, entry))
                self.assertFalse(fetch_voice_models.verified(path, {**entry, 'size': len(payload) + 1}))
                path.write_bytes(b'jello\n')  # same size, wrong content
                self.assertFalse(fetch_voice_models.verified(path, entry))
                path.unlink()


if __name__ == '__main__':
    unittest.main()
