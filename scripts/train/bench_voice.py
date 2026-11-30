"""Run vocal separation on a frozen list of MoisesDB windows (prepare_voice.py).

  python bench_voice.py --data DATA --runs RUNS --songs DATA/dev.txt --name sw \
      --target vocals --msst MSST --config SW.yaml --ckpt SW.ckpt --stem vocals
  python bench_voice.py ... --name aufr_sw --target lead --input sw \
      --model-type mel_band_roformer --config karaoke.yaml --ckpt karaoke.ckpt --stem karaoke
  python bench_voice.py ... --name aufr_direct --target lead --input mix --total sw ...
  python bench_voice.py ... --name avg --target vocals --ensemble first second

INPUT is mix, oracle (isolated vocals; diagnostic only), or an all-vocal
estimate row. For a one-target karaoke model on the mix specify --total:
backing is estimated *vocals* minus lead, never mix minus lead (which also
contains instruments). --backing-stem instead uses a native backing head.
--invert is for a model whose selected head is the complement of the desired
target; choose its orientation before test. No gain fitting, trimming or
resampling. Output FLOAT WAV, one settings.json per row, one receipt per song.
"""
import argparse
import hashlib
import json
import re
import subprocess
import sys
import time
from pathlib import Path

import numpy as np
import soundfile as sf

RATE = 44100


def token(s):
    if not re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9._+-]*', s):
        raise ValueError(f'not a row or song name: {s!r}')
    return s


def sha(p):
    with p.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def load(p):
    x, sr = sf.read(p, dtype='float32', always_2d=True)
    if sr != RATE or x.shape[1] != 2 or not np.isfinite(x).all():
        raise ValueError(f'{p}: not finite 44.1 kHz stereo')
    return x.T


def output(row, song, target):
    return row / f'{song}__{target}.wav'


def compatible(x, like):
    x = np.asarray(x, dtype=np.float32)
    if x.shape != like.shape or not np.isfinite(x).all():
        raise ValueError(f'output shape {x.shape} != {like.shape}, or non-finite samples')
    return x


def write_json(p, obj):
    tmp = p.with_suffix('.json.part')
    tmp.write_text(json.dumps(obj, indent=1, sort_keys=True, allow_nan=False) + '\n')
    tmp.replace(p)


def upstream(data, runs, name, song):
    if name in ('mix', 'oracle'):
        role = 'mix' if name == 'mix' else 'vocals'
        return data / 'audio' / f'{song}__{role}.flac'
    return output(runs / token(name), song, 'vocals')


class Model:
    def __init__(self, a):
        import torch
        sys.path.insert(0, str(a.msst.resolve()))
        from utils.model_utils import apply_tta, demix
        from utils.settings import get_model_from_config
        self.demix, self.augment = demix, apply_tta
        self.torch, self.a = torch, a
        model, self.cfg = get_model_from_config(a.model_type, str(a.config))
        if int(self.cfg.audio.sample_rate) != RATE:
            raise ValueError('expected 44.1 kHz model')
        if a.overlap is not None:
            self.cfg.inference.num_overlap = a.overlap
        if a.batch_size is not None:
            self.cfg.inference.batch_size = a.batch_size
        state = torch.load(a.ckpt, weights_only=True, map_location='cpu')
        model.load_state_dict(state.get('state_dict', state.get('state', state)))
        self.model = model.to(a.device).eval()
        self.cuda = a.device.startswith('cuda')
        self.settings = {'model_type': a.model_type, 'config': a.config.name, 'config_sha256': sha(a.config),
                         'ckpt': a.ckpt.name, 'ckpt_sha256': sha(a.ckpt), 'stem': a.stem,
                         'backing_stem': a.backing_stem, 'invert': a.invert, 'tta': a.tta,
                         'num_overlap': int(self.cfg.inference.num_overlap),
                         'chunk_size': int(self.cfg.inference.get('chunk_size', self.cfg.audio.chunk_size)),
                         'batch_size': int(self.cfg.inference.batch_size), 'torch': str(torch.__version__),
                         'msst': subprocess.check_output(['git','-C',str(a.msst),'rev-parse','HEAD'], text=True).strip(),
                         'device': torch.cuda.get_device_name(a.device) if self.cuda else a.device}

    def run(self, x):
        t, a = self.torch, self.a
        if self.cuda:
            t.cuda.synchronize(a.device)
            t.cuda.reset_peak_memory_stats(a.device)
        start = time.monotonic()
        with t.inference_mode():
            stems = self.demix(self.cfg, self.model, x, a.device, model_type=a.model_type, pbar=False)
            if a.tta:
                stems = self.augment(self.cfg, self.model, x, stems, a.device, a.model_type)
        if self.cuda:
            t.cuda.synchronize(a.device)
        dt = time.monotonic() - start
        y = compatible(stems[a.stem], x)
        outputs = {a.target: x - y if a.invert else y}
        if a.backing_stem:
            outputs['backing'] = compatible(stems[a.backing_stem], x)
        return outputs, {'wall_s': dt, 'peak_mib': t.cuda.max_memory_allocated(a.device) / 2**20 if self.cuda else None,
                         'reserved_mib': t.cuda.max_memory_reserved(a.device) / 2**20 if self.cuda else None}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for k in ('data','runs','songs'):
        p.add_argument('--'+k, type=Path, required=True)
    p.add_argument('--name', required=True, type=token)
    p.add_argument('--target', choices=('vocals','lead'), required=True)
    p.add_argument('--input', default='mix', type=token)
    p.add_argument('--total', type=token, help='all-vocal estimate for backing residual when running on the mix')
    p.add_argument('--ensemble', nargs='+', type=token, help='waveform-average completed rows')
    for k in ('msst','config','ckpt'):
        p.add_argument('--'+k, type=Path)
    p.add_argument('--model-type', default='bs_roformer')
    p.add_argument('--stem')
    p.add_argument('--backing-stem')
    p.add_argument('--device', default='cuda')
    p.add_argument('--overlap', type=int)
    p.add_argument('--batch-size', type=int)
    p.add_argument('--tta', action='store_true')
    p.add_argument('--invert', action='store_true')
    a = p.parse_args()
    roles = ['vocals'] if a.target == 'vocals' else ['lead','backing']
    if a.ensemble:
        if len(set(a.ensemble)) < 2 or len(set(a.ensemble)) != len(a.ensemble) or a.name in a.ensemble:
            p.error('use at least two distinct ensemble members other than --name')
    else:
        if not all([a.msst, a.config, a.ckpt, a.stem]):
            p.error('an MSST run requires --msst --config --ckpt --stem')
        if a.target == 'vocals' and (a.input != 'mix' or a.total or a.backing_stem):
            p.error('all-vocal extraction runs on the full mix')
        if a.target == 'lead' and a.input == 'mix' and not (a.total or a.backing_stem):
            p.error('direct karaoke requires --total or a native --backing-stem')
        if a.total and (a.backing_stem or a.total in ('mix','oracle') or a.input != 'mix'):
            p.error('--total must be an estimated-vocals row for one-target karaoke on the mix')
    row = a.runs / a.name
    row.mkdir(parents=True, exist_ok=True)
    (row / 'items').mkdir(exist_ok=True)
    model = None if a.ensemble else Model(a)
    upstream_rows = a.ensemble or [n for n in (a.input,a.total) if n and n not in ('mix','oracle')]
    settings = {'version': 1, 'target': a.target, 'input': a.input, 'total': a.total,
                'ensemble': a.ensemble, 'upstream': {r: sha(a.runs/r/'settings.json') for r in upstream_rows},
                **(model.settings if model else {})}
    settings_path = row / 'settings.json'
    if settings_path.exists() and settings != json.loads(settings_path.read_text()):
        p.error(f'{settings_path} already has other settings; use a new row name')
    write_json(settings_path, settings)
    ids = [token(s) for s in a.songs.read_text().split()]
    if not ids or len(set(ids)) != len(ids):
        p.error('empty or repeated song list')
    for i, song in enumerate(ids, 1):
        receipt = row / 'items' / (song + '.json')
        if a.ensemble:
            paths = [output(a.runs/r, song, k) for k in roles for r in a.ensemble]
        else:
            paths = [upstream(a.data, a.runs, a.input, song)]
            if a.total:
                paths.append(upstream(a.data, a.runs, a.total, song))
        sources = [sha(path) for path in paths]
        if receipt.is_file():
            old = json.loads(receipt.read_text())
            if old['inputs'] != sources:
                raise ValueError(f'{receipt}: input changed; use a new row')
            if all(output(row, song, k).exists() for k in roles):
                continue
        if a.ensemble:
            estimates = {}
            for k in roles:
                ys = [load(output(a.runs/r, song, k)) for r in a.ensemble]
                estimates[k] = np.mean([compatible(y, ys[0]) for y in ys], axis=0)
            x = estimates[a.target]
            timing = {'wall_s': None, 'peak_mib': None, 'reserved_mib': None}
        else:
            x = load(paths[0])
            estimates, timing = model.run(x)
            if a.target == 'lead' and 'backing' not in estimates:
                total = compatible(load(paths[1]), x) if a.total else x
                estimates['backing'] = total - estimates['lead']
        for k, y in estimates.items():
            dst = output(row, song, k)
            part = dst.with_suffix('.wav.part')
            sf.write(part, y.T, RATE, format='WAV', subtype='FLOAT')
            part.replace(dst)
        write_json(receipt, {'song': song, 'inputs': sources, 'audio_s': x.shape[1]/RATE, **timing})
        print(f'{a.name} {i}/{len(ids)} {song}: {timing}', flush=True)


if __name__ == '__main__':
    main()
