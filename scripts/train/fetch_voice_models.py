"""Download known MSST vocal benchmark assets into a local research directory.

The pinned collection states no license: local use only. Do not redistribute
weights or include them in the app. No model code is downloaded. Validate the
checkpoint against its LFS SHA-256 and the YAML against its git blob ID.
"""
import argparse
import hashlib
import json
import shutil
import urllib.request
from pathlib import Path

REPO = 'noblebarkrr/mvsepless_resources'
REV = 'e3963f330c985f30007b896922c11264eb7667e1'
MODELS = {'bs_roformer': ('bs_leap_xe_voc_unwa', 'bs_vocalsft1_anvuew', 'bs_vocals2_aname',
                           'bs_vocals_1297_viperx', 'bs_voc_hyperace2_unwa', 'bs_karaoke_anvuew',
                           'bs_karaoke_becruily', 'bs_karaoke_gabox', 'bs_karaoke_3stem_giantailab',
                           'bs_pope_karaoke2_lambda'),
          'mel_band_roformer': ('mbr_deux_becruily', 'mbr_vocalsfv7_gabox', 'mbr_karaoke_fusion_gonzaluigi',
                                'mbr_karaoke_aufr33_viperx', 'mbr_karaoke_becruily')}


def verified(path, entry):
    if not path.is_file() or path.stat().st_size != entry['size']:
        return False
    with path.open('rb') as f:
        if 'lfs' in entry:
            return hashlib.file_digest(f, 'sha256').hexdigest() == entry['lfs']['oid']
        prefix = f"blob {entry['size']}\0".encode()
        return hashlib.sha1(prefix + f.read()).hexdigest() == entry['oid']


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--out', type=Path, required=True)
    ap.add_argument('models', nargs='+', choices=sorted(sum((list(v) for v in MODELS.values()), [])))
    args = ap.parse_args()
    print('License unknown, local use only. Never bundle or redistribute the checkpoints.', flush=True)
    out = args.out.expanduser()
    out.mkdir(parents=True, exist_ok=True)
    trees = {}
    for model in args.models:
        family = next(k for k, names in MODELS.items() if model in names)
        if family not in trees:
            url = f'https://huggingface.co/api/models/{REPO}/tree/{REV}/{family}?limit=1000'
            with urllib.request.urlopen(url, timeout=30) as f:
                trees[family] = {e['path']: e for e in json.load(f)}
        for file in (model + '_config.yaml', model + '.ckpt'):
            name = f'{family}/{file}'
            entry = trees[family][name]
            dest = out / file
            if verified(dest, entry):
                continue
            tmp = dest.with_suffix(dest.suffix + '.part')
            print(f'fetching {name} ({entry["size"]} bytes)', flush=True)
            with urllib.request.urlopen(f'https://huggingface.co/{REPO}/resolve/{REV}/{name}', timeout=90) as src:
                with tmp.open('wb') as f:
                    shutil.copyfileobj(src, f, length=2**20)
            if not verified(tmp, entry):
                raise ValueError(f'{file}: pinned file digest/size mismatch')
            tmp.replace(dest)
        print(f'ready: {model}', flush=True)


if __name__ == '__main__':
    main()
