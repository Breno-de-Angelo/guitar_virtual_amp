"""Gain-consistent MoisesDB vocal windows (local research only).

  python prepare_voice.py --zip ~/Downloads/moisesdb.zip --out DATA \
      --guitar-test guitar_test_songs.txt --set plan
  # Use the same arguments with --set dev, test, or reserve to render.

Freeze the song IDs from metadata, not audio or model output. Test is the
vocal songs in the existing guitar holdout plus a hash-half of the songs
without guitar. The first 8 other songs per annotated-backing stratum are
development. The rest can be rendered with --set reserve. A hash-ordered,
interleaved prefix of test is also fixed in advance for time-limited runs.
"""
import argparse
import hashlib
import io
import json
import zipfile
from itertools import zip_longest
from pathlib import Path

import numpy as np
import soundfile as sf

from prepare_moisesdb import RATE, best_window

ROLES = ('mix', 'vocals', 'lead', 'backing')


def digest(song):
    return hashlib.sha256(('voice-v1:' + song).encode()).hexdigest()


def role(track_type):
    if track_type in ('lead_female_singer', 'lead_male_singer'):
        return 'lead'
    if track_type == 'background_vocals':
        return 'backing'
    return 'unassigned'  # e.g. vocoder: all-vocal truth, not backing by fiat


def partition(metadata, guitar_test):
    missing = guitar_test.difference(metadata)
    if missing:
        raise ValueError(f'guitar test IDs not in this archive: {sorted(missing)}')
    pools = {k: [[], []] for k in ('test', 'other')}
    for song, (_, item) in metadata.items():
        v = [role(t['trackType']) for s in item['stems'] if s['stemName'] == 'vocals' for t in s['tracks']]
        if not v:
            continue
        guitar = any(s['stemName'] == 'guitar' and s['tracks'] for s in item['stems'])
        test = song in guitar_test or (not guitar and int(digest(song), 16) % 2 == 0)
        pools['test' if test else 'other']['backing' in v].append(song)
    for halves in pools.values():
        for songs in halves:
            songs.sort(key=digest)

    def weave(halves):
        return [s for pair in zip_longest(*halves) for s in pair if s is not None]

    return {'dev': weave([x[:8] for x in pools['other']]), 'test': weave(pools['test']),
            'reserve': weave([x[8:] for x in pools['other']])}


def freeze(path, text):
    if path.exists() and path.read_text() != text:
        raise ValueError(f'{path} disagrees with this split; use a fresh output directory')
    if not path.exists():
        path.write_text(text)


def read_track(z, path, start=0, frames=-1):
    # Decompress once; random libsndfile seeks on a ZipExtFile reinflate it.
    with sf.SoundFile(io.BytesIO(z.read(path))) as f:
        if f.samplerate != RATE or f.channels not in (1, 2):
            raise ValueError(f'{path}: expected 44.1 kHz mono/stereo, got {f.samplerate}/{f.channels}')
        f.seek(min(start, len(f)))
        x = f.read(frames=frames, dtype='float32', always_2d=True)
    return np.broadcast_to(x, (len(x), 2))


def add(acc, x):
    if acc is None or len(acc) < len(x):
        a = np.zeros_like(x)
        if acc is not None:
            a[:len(acc)] = acc
        acc = a
    acc[:len(x)] += x
    return acc


def render(z, song, base, item, out):
    tracks = [(s['stemName'], t, f"{base}/{s['stemName']}/{t['id']}.{t.get('extension', 'wav')}")
              for s in item['stems'] for t in s['tracks']]
    groups, labels = {}, []
    for stem, t, path in tracks:
        if stem == 'vocals':
            r = role(t['trackType'])
            groups[r] = add(groups.get(r), read_track(z, path))
            labels.append(t['trackType'])
    vocals = None
    for part in groups.values():
        vocals = add(vocals, part)
    a, b = best_window(vocals)
    if b <= a:
        raise ValueError(f'{song}: empty vocal tracks')
    audio = {'vocals': vocals[a:b].copy()}
    del vocals
    for r in ('lead', 'backing'):
        x = groups.get(r)
        buf = np.zeros_like(audio['vocals'])
        if x is not None:
            seg = x[a:b]
            buf[:len(seg)] = seg
        audio[r] = buf
    mix = audio['vocals'].copy()
    for stem, _, path in tracks:
        if stem != 'vocals':
            seg = read_track(z, path, a, b - a)
            mix[:len(seg)] += seg
    audio['mix'] = mix
    peak = max(float(np.abs(x).max()) for x in audio.values())
    gain = min(1., 0.99 / max(peak, 1e-12))
    for r in ROLES:
        path = out / 'audio' / f'{song}__{r}.flac'
        tmp = path.with_suffix('.flac.part')
        sf.write(tmp, audio[r] * gain, RATE, subtype='PCM_24', format='FLAC')
        tmp.replace(path)
    return {'song': song, 'start': a, 'frames': b-a, 'rate': RATE, 'gain': gain,
            'vocal_types': labels, 'split_eligible': 'unassigned' not in groups}


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--zip', type=Path, required=True)
    ap.add_argument('--guitar-test', type=Path, required=True)
    ap.add_argument('--out', type=Path, required=True)
    ap.add_argument('--set', choices=('plan', 'dev', 'test', 'reserve'), default='plan')
    args = ap.parse_args()
    out = args.out.expanduser()
    (out / 'audio').mkdir(parents=True, exist_ok=True)
    (out / 'meta').mkdir(exist_ok=True)
    with zipfile.ZipFile(args.zip.expanduser()) as z:
        metadata = {p.split('/')[-2]: (p.rsplit('/', 1)[0], json.loads(z.read(p)))
                    for p in sorted(z.namelist()) if p.endswith('/data.json')}
        splits = partition(metadata, set(args.guitar_test.expanduser().read_text().split()))
        for key, songs in splits.items():
            text = ''.join(s + '\n' for s in songs)
            freeze(out / f'{key}.txt', text)
            print(f'{key} {len(songs)}, sha256 {hashlib.sha256(text.encode()).hexdigest()}', flush=True)
        freeze(out / 'test24.txt', ''.join(s+'\n' for s in splits['test'][:24]))
        for i, song in enumerate(splits.get(args.set, []), 1):
            meta = out / 'meta' / f'{song}.json'
            if not (meta.exists() and all((out / 'audio' / f'{song}__{r}.flac').exists() for r in ROLES)):
                base, item = metadata[song]
                record = render(z, song, base, item, out)
                tmp = meta.with_suffix('.json.part')
                tmp.write_text(json.dumps(record, sort_keys=True) + '\n')
                tmp.replace(meta)
            print(f'{args.set} {i}/{len(splits[args.set])} {song}', flush=True)


if __name__ == '__main__':
    main()
