"""Relabel frozen align_tabs.py pairs; no recording, prediction or score is opened.

Inputs: dev/test/suspect.tsv (absolute audio and reference paths), original
pairs.tsv/reports, and the aligner's trusted local audio-feature pickle cache.
Old manifests are byte copies. Corrected manifests change only the reference
column, only when inclusion changed. All indices in reviews/audit are zero-based.
A review TSV has pair_id, source_sha256, index, name, program, reason columns.
Keep reviews and all corpus-derived outputs outside Git.

There is no full warp in report.json: bar_audio_secs is NOT a note-level warp.
For a changed pair only, replay the original DTW on the original pitched parts
with the *saved* transpose (no shift search). Refuse to publish it unless all
archived track files, the union, and the sidecar bar anchors reproduce exactly.
The verified path is saved in out/warps for subsequent runs; no realignment is
performed for unchanged pairs. See --help for inputs.
"""
import argparse
from collections import Counter, defaultdict
import csv
import hashlib
import json
from pathlib import Path
import pickle

import numpy as np

import align_tabs as align
import gp_tabs


def read_reviews(path):
    reviews = defaultdict(dict)
    if path:
        with path.open(encoding="utf-8", newline="") as f:
            reader = csv.DictReader(f, delimiter="\t")
            required = {'pair_id', 'source_sha256', 'index', 'name', 'program', 'reason'}
            if not required.issubset(reader.fieldnames or []):
                raise ValueError(f'{path}: expected review columns {sorted(required)}')
            for row in reader:
                parts = reviews[row['pair_id']]
                i = int(row['index'])
                if i in parts or not row['reason'].strip():
                    raise ValueError(f"{path}: duplicate index or missing review reason: {row}")
                parts[i] = row
    return reviews


def apply_reviews(tab, digest, reviews, indices):
    for i, r in reviews.items():
        if digest != r['source_sha256'] or not 0 <= i < len(tab.tracks):
            raise ValueError(f"review does not match source: {tab.path} track {i}")
        t = tab.tracks[i]
        if (t.name, t.program) != (r['name'], int(r['program'])) or t.kind in ('bass', 'drums'):
            raise ValueError(f"review does not match instrument: {tab.path} track {i}")
    return sorted(set(indices) | reviews.keys())


def union(tracks):
    # align_tabs.process_pair: stable source-track order breaks coincident
    # ties; dedup on unrounded times against only the last 12 retained notes.
    kept = []
    for n in sorted((n for t in tracks for n in t), key=lambda n: (n['start'], n['pitch'])):
        if not any(m['pitch'] == n['pitch'] and abs(m['start'] - n['start']) < 0.03 for m in kept[-12:]):
            kept.append(n)
    return kept


def note_bytes(notes):
    # Same seven columns and precision as align.write_notes.
    return ''.join(f"{n['start']:.4f} {n['end']:.4f} {n['pitch']} {n['velocity']} "
                   f"{n['technique']} {n['string']} {n['fret']}\n" for n in notes).encode('ascii')


class _FeatureArrays(pickle.Unpickler):
    """The frozen numpy cache needs only ndarray/dtype reconstruction."""

    def find_class(self, module, name):
        if ((module == 'numpy' and name in ('ndarray', 'dtype')) or
                (module in ('numpy.core.multiarray', 'numpy._core.multiarray') and name == '_reconstruct')):
            return super().find_class(module, name)
        raise pickle.UnpicklingError(f'unexpected feature cache global: {module}.{name}')


def replay(tab, side, transpose, audio, cache):
    from synctoolbox.dtw.mrmsdtw import sync_via_mrmsdtw
    from synctoolbox.dtw.utils import make_path_strictly_monotonic

    # The frozen sidecar stored note counts for *all* originally pitched
    # tracks, zero for drums/empty parts. Don't use corrected kinds for DTW.
    notes = []
    for i, info in enumerate(side['tracks']):
        if info['notes']:
            track = tab.notes(i)
            if len(track) != info['notes']:
                raise ValueError(f"{tab.path}: source note count changed for track {i}")
            notes.extend((n['start'], n['end'], n['pitch'], n['velocity']) for n in track)
    frames = int(np.ceil(tab.occurrences()[-1][2] * align.RATE)) + 1
    chroma, dlnco = align.symbolic_features(notes, frames)
    st = audio.stat()
    key = f'{audio.resolve()}|{st.st_size}|{st.st_mtime_ns}|{align.FS}|{align.RATE}|{align.ONSET_OFFSET_MS}'
    name = hashlib.sha1(key.encode()).hexdigest()[:16] + '.pkl'
    # Only use the existing cache from this trusted local align_tabs run. A
    # missing file is an error, never a reason to decode audio/write the cache.
    with (cache / name).open('rb') as f:
        features = _FeatureArrays(f).load()
    wp = sync_via_mrmsdtw(f_chroma1=np.roll(chroma, transpose, axis=0),
                          f_onset1=np.roll(dlnco, transpose, axis=0), f_chroma2=features['chroma'],
                          f_onset2=features['dlnco'], input_feature_rate=align.RATE,
                          step_weights=align.STEP_WEIGHTS, threshold_rec=10**6, verbose=False)
    return make_path_strictly_monotonic(wp).astype(np.float64)


def changed_labels(tab, report, old_data, indices, digest, cache, out):
    side = json.loads(Path(report['sidecar']).read_bytes())  # reference, not prediction
    if len(side['tracks']) != len(tab.tracks):
        raise ValueError(f"{tab.path}: reference sidecar track count mismatch")
    warp = out / 'warps' / (report['id'] + '.npz')
    transpose = report['transpose']
    if warp.exists():
        with np.load(warp, allow_pickle=False) as saved:
            if str(saved['source_sha256']) != digest or int(saved['transpose']) != transpose:
                raise ValueError(f'{warp}: saved source or transpose mismatch')
            wp = saved['wp']
    else:
        wp = replay(tab, side, transpose, Path(report['audio']), cache)

    occ = tab.occurrences()
    bars = side['bar_audio_secs']
    if len(bars) == len(occ) + 1:
        starts = [o[1] for o in occ] + [occ[-1][2]]
    else:  # align.write_check_copy fallback when writing an unrolled copy failed
        first = {}
        for b, start, _, _ in occ:
            first.setdefault(b, start)
        starts = [first.get(b, 0.0) for b in range(len(tab.bars))]
    anchors = align.score_to_audio(wp, starts).tolist()
    for i in range(1, len(anchors)):
        anchors[i] = max(anchors[i], anchors[i - 1] + 0.001)
    if [round(t, 4) for t in anchors] != bars:
        raise ValueError(f'{tab.path}: replay does not reproduce frozen bar anchors')

    al = {'wp': wp, 'transpose': transpose}
    old_indices = [tr['index'] for tr in report['tracks']]
    mapped = {i: align.aligned_track_notes(tab, i, al) for i in set(old_indices + indices)}
    for tr in report['tracks']:
        if note_bytes(mapped[tr['index']]) != Path(tr['file']).read_bytes():
            raise ValueError(f"{tab.path}: replay differs from frozen track {tr['index']}")
    if note_bytes(union(mapped[i] for i in old_indices)) != old_data:
        raise ValueError(f'{tab.path}: replay differs from frozen union')
    if not warp.exists():
        warp.parent.mkdir(parents=True, exist_ok=True)
        np.savez_compressed(warp, wp=wp, transpose=transpose, source_sha256=digest)
    path = out / 'corrected' / 'pairs' / report['id'] / 'notes' / 'all_guitars.txt'
    path.parent.mkdir(parents=True, exist_ok=True)
    data = note_bytes(union(mapped[i] for i in indices))
    path.write_bytes(data)
    for i in indices:
        (path.parent / f'track{i}.txt').write_bytes(note_bytes(mapped[i]))
    return path, data


def run(splits, pairs_path, cache, reviews_path, out):
    pairs = {p['id']: p for p in align.read_pairs(pairs_path)}
    reviews = read_reviews(reviews_path)
    seen, manifests, audit = set(), {}, []
    for split in ('dev', 'test', 'suspect'):
        raw = (splits / (split + '.tsv')).read_bytes()
        lines = []
        for row, line in enumerate(raw.decode().splitlines(keepends=True), 1):
            body = line.rstrip('\r\n')
            if not body.strip() or body.lstrip().startswith('#'):
                lines.append(line)
                continue
            cols = body.split('\t')
            audio, ref = map(Path, cols[:2])
            if not (audio.is_absolute() and ref.is_absolute()):
                raise ValueError('frozen manifests must use absolute audio/reference paths')
            report = json.loads((ref.parent.parent / 'report.json').read_bytes())
            pid, src = report['id'], Path(report['tab'])
            pair = pairs[pid]
            if (ref != Path(report['all_guitars']) or audio != Path(report['audio'])
                    or audio.resolve() != pair['audio'].resolve() or src.resolve() != pair['tab'].resolve()):
                raise ValueError(f'{split}:{row}: pair/report/manifest disagree')
            seen.add(pid)
            digest = align.sha256(src)
            tab = gp_tabs.load(src)
            old = [t['index'] for t in report['tracks']]
            auto = [i for i, t in enumerate(tab.tracks) if t.kind == 'guitar']
            if pair['tracks'] is None:
                indices = apply_reviews(tab, digest, reviews.get(pid, {}), auto)
            elif pair['tracks'] == old and pid not in reviews:
                indices = old  # explicit pair selection, including its order, wins
            else:
                raise ValueError(f'{pid}: conflicting explicit track selections')
            old_data = ref.read_bytes()
            data = old_data
            if indices != old:
                path, data = changed_labels(tab, report, old_data, indices, digest, cache, out)
                cols[1] = str(path)
            lines.append('\t'.join(cols) + line[len(body):])
            before, after = Counter(old_data.splitlines()), Counter(data.splitlines())
            audit.append(dict(split=split, row=row, pair_id=pid, source_gp=src, source_sha256=digest,
                              transpose=report['transpose'], old_tracks=old, parser_tracks=auto,
                              reviewed_tracks=sorted(reviews.get(pid, {})), corrected_tracks=indices,
                              old_notes=before.total(), corrected_notes=after.total(),
                              added=(after - before).total(), removed=(before - after).total(),
                              old_sha256=hashlib.sha256(old_data).hexdigest(),
                              corrected_sha256=hashlib.sha256(data).hexdigest()))
        manifests[split] = raw, ''.join(lines).encode()
    if reviews.keys() - seen:
        raise ValueError(f'reviewed references missing from manifests: {reviews.keys() - seen}')
    for split, variants in manifests.items():
        for version, contents in zip(('old', 'corrected'), variants):
            d = out / version
            d.mkdir(parents=True, exist_ok=True)
            (d / (split + '.tsv')).write_bytes(contents)
        group = [r for r in audit if r['split'] == split]
        print(f"{split}: {len(group)} rows; {sum(r['old_tracks'] != r['corrected_tracks'] for r in group)} "
              f"changed; {sum(r['old_notes'] for r in group)} -> {sum(r['corrected_notes'] for r in group)} notes")
    with (out / 'audit.tsv').open('w', encoding='utf-8', newline='') as f:
        writer = csv.DictWriter(f, fieldnames=list(audit[0]), delimiter='\t', lineterminator='\n')
        writer.writeheader()
        writer.writerows(audit)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--splits', required=True, type=Path, help='directory of frozen dev/test/suspect.tsv')
    ap.add_argument('--pairs', required=True, type=Path, help='original align_tabs pairs.tsv')
    ap.add_argument('--trusted-feature-cache', required=True, type=Path, help='local align_tabs pickle cache; never use untrusted files')
    ap.add_argument('--reviewed', type=Path, help='optional hash-bound per-reference inclusion TSV')
    ap.add_argument('--out', required=True, type=Path, help='scratch output directory, outside the source dataset')
    args = ap.parse_args()
    out = args.out.resolve()
    if out.is_relative_to(args.pairs.resolve().parent):
        ap.error('--out must be outside the read-only source dataset')
    run(args.splits, args.pairs, args.trusted_feature_cache, args.reviewed, out)


if __name__ == '__main__':
    main()
