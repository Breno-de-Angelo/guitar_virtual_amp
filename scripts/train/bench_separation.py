"""Guitar separation benchmark: runs a separator over the labelled band mixes
(`make_mixes.py`, manifest `eval_mix.tsv`) or the MoisesDB windows
(`--manifest moises_mix.tsv`) and writes the guitar stems plus a manifest
`<manifest stem>_<name>.tsv` (same notes, group `sep-<name>/...`).
`bench_notes.py --manifests` then scores the stems with any transcription
model, and `bench_sep_signal.py` scores them against MoisesDB's isolated
guitars (SDR and friends).
Separators:
- `htdemucs_6s`: Hybrid Transformer Demucs, 6 sources (Rouard et al. 2023;
  MIT), through the `demucs` package.
- any other name: an MSST checkpoint (ZFTurbo's Music-Source-Separation-
  Training code, `--msst` points at a clone) given by `--config`, `--ckpt`,
  `--model-type` (bs_roformer, mel_band_roformer, mdx23c, htdemucs, ...) and
  `--stem` (the output that holds the guitar). `bsrofo_sw` is the app's
  BS-RoFormer SW 6-stem checkpoint (license unknown; local evaluation only).
- `--ensemble A,B[,...]`: the mean waveform of the stems already written by
  separators A, B, ... in `--out` (MVSep's "avg_wave" ensemble); the
  separator name is `ens_A+B`.
Inference settings change scores by ~0.1 dB on public leaderboards, so they
are fixed per run and written to `<out>/<name>/settings.json`: `--overlap`
(MSST `num_overlap`; default: the config's), `--tta` (MSST's test-time
augmentation: channel swap and polarity inversion, averaged; 3x the time).
Usage:
  python bench_separation.py --data PREPARED --out STEMS --separator htdemucs_6s [--limit 12]
      [--manifest moises_mix.tsv] [--songs test_songs.txt]
  python bench_separation.py --data PREPARED --out STEMS --separator bsrofo_sw \\
      --msst ~/gva/MSST --config cfg.yaml --ckpt model.ckpt [--model-type bs_roformer --stem guitar]
"""
import argparse
import json
import sys
import time
from pathlib import Path
import numpy as np
import soundfile as sf
import torch
sys.path.insert(0, str(Path(__file__).resolve().parent))
from bench_notes import spread  # noqa: E402
def load_items(data, limit, manifest="eval_mix.tsv", songs=None):
    groups = {}
    for line in open(data / manifest):
        audio, notes, group, *_ = line.rstrip("\n").split("\t")
        if songs is not None and Path(audio).stem.split("__")[0] not in songs:
            continue
        groups.setdefault(group, []).append((audio, notes, group))
    out = []
    for g in sorted(groups):
        out += spread(groups[g], limit)
    return out
class Demucs:
    rate = 44100
    def __init__(self, device):
        from demucs.pretrained import get_model
        self.model = get_model("htdemucs_6s").to(device).eval()
        self.device = device
        self.index = self.model.sources.index("guitar")
        self.settings = {"package": "demucs", "model": "htdemucs_6s", "shifts": 1, "overlap": 0.25}
    def guitar(self, x):  # x: [2, T] float32 at 44.1 kHz
        from demucs.apply import apply_model
        with torch.no_grad():
            wav = torch.from_numpy(x)[None].to(self.device)
            ref = wav.mean(1, keepdim=True)
            mean, std = ref.mean(), ref.std() + 1e-8
            out = apply_model(self.model, (wav - mean) / std, shifts=1, overlap=0.25, device=self.device)
            return (out[0, self.index] * std + mean).cpu().numpy()
class Msst:
    rate = 44100
    def __init__(self, msst, config, ckpt, device, model_type="bs_roformer", stem="guitar", overlap=None, tta=False):
        sys.path.insert(0, str(msst))
        from utils.model_utils import apply_tta, demix
        from utils.settings import get_model_from_config
        self.demix, self.apply_tta = demix, apply_tta
        self.model_type, self.stem, self.tta = model_type, stem, tta
        self.model, self.config = get_model_from_config(model_type, str(config))
        if overlap:
            self.config.inference.num_overlap = overlap
        state = torch.load(ckpt, map_location="cpu", weights_only=False)
        state = state.get("state_dict", state.get("state", state))
        self.model.load_state_dict(state)
        self.model = self.model.to(device).eval()
        self.device = device
        self.rate = int(getattr(self.config.audio, "sample_rate", 44100))
        if self.rate != 44100:
            sys.exit(f"{config}: {self.rate} Hz, this benchmark feeds 44.1 kHz")
        inf = self.config.inference
        self.settings = {"package": "msst", "model_type": model_type, "config": str(config), "ckpt": str(ckpt),
                         "stem": stem, "tta": tta, "num_overlap": int(inf.get("num_overlap", 0)),
                         "chunk_size": int(inf.get("chunk_size", self.config.audio.get("chunk_size", 0)))}
    def guitar(self, x):
        with torch.no_grad():
            stems = self.demix(self.config, self.model, x, self.device, model_type=self.model_type, pbar=False)
            if self.tta:
                stems = self.apply_tta(self.config, self.model, x, stems, self.device, self.model_type)
        if self.stem not in stems:
            sys.exit(f"no stem {self.stem!r} in the model's output {sorted(stems)}")
        return np.asarray(stems[self.stem], np.float32)
class Ensemble:
    """Mean of other separators' stems for the same item (no model runs)."""
    rate = 44100
    def __init__(self, out, members):
        self.dirs = [out / m for m in members]
        self.settings = {"package": "ensemble", "members": members, "mode": "avg_wave"}
        self.name = None
    def guitar(self, x):
        stems = [sf.read(d / self.name, dtype="float32", always_2d=True)[0].T for d in self.dirs]
        n = min(s.shape[1] for s in stems)
        return np.mean([s[:, :n] for s in stems], 0)
def stereo_44k(path):
    from scipy.signal import resample_poly
    x, sr = sf.read(path, dtype="float32", always_2d=True)
    x = x.T
    if x.shape[0] == 1:
        x = np.repeat(x, 2, 0)
    if sr != 44100:
        g = np.gcd(sr, 44100)
        x = resample_poly(x, 44100 // g, sr // g, axis=1).astype(np.float32)
    return x[:2]
def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--data", type=Path, required=True)
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("--separator", default=None, help="htdemucs_6s, or a name for an MSST checkpoint")
    ap.add_argument("--ensemble", default=None, help="comma-separated separators whose stems are averaged")
    ap.add_argument("--limit", type=int, default=12)
    ap.add_argument("--manifest", default="eval_mix.tsv", help="mix manifest in --data (e.g. moises_mix.tsv)")
    ap.add_argument("--songs", type=Path, default=None, help="only these MoisesDB song ids (e.g. test_songs.txt)")
    ap.add_argument("--msst", type=Path)
    ap.add_argument("--config", type=Path)
    ap.add_argument("--ckpt", type=Path)
    ap.add_argument("--model-type", default="bs_roformer")
    ap.add_argument("--stem", default="guitar", help="model output holding the guitar")
    ap.add_argument("--overlap", type=int, default=None, help="MSST num_overlap (default: the config's)")
    ap.add_argument("--tta", action="store_true", help="MSST test-time augmentation (3x the time)")
    ap.add_argument("--device", default="cuda")
    args = ap.parse_args()
    if bool(args.separator) == bool(args.ensemble):
        sys.exit("give --separator or --ensemble")
    if args.ensemble:
        members = args.ensemble.split(",")
        args.separator = "ens_" + "+".join(members)
    data, out = args.data.expanduser(), args.out.expanduser() / args.separator
    out.mkdir(parents=True, exist_ok=True)
    if args.ensemble:
        sep = Ensemble(args.out.expanduser(), members)
    elif args.separator == "htdemucs_6s":
        sep = Demucs(args.device)
    else:
        if not (args.msst and args.config and args.ckpt):
            sys.exit("an MSST separator needs --msst, --config and --ckpt")
        sep = Msst(args.msst.expanduser(), args.config.expanduser(), args.ckpt.expanduser(), args.device,
                   args.model_type, args.stem, args.overlap, args.tta)
    settings = out / "settings.json"
    if settings.exists() and json.loads(settings.read_text()) != sep.settings:
        sys.exit(f"{settings} has other settings: use another --separator name or --out")
    settings.write_text(json.dumps(sep.settings, indent=1) + "\n")
    songs = set(args.songs.expanduser().read_text().split()) if args.songs else None
    rows, timing = [], open(out / "timing.jsonl", "a")
    items = load_items(data, args.limit, args.manifest, songs)
    for k, (audio, notes, group) in enumerate(items):
        dst = out / (group.replace("/", "_") + "__" + Path(audio).stem + ".wav")
        if not dst.exists():
            if args.ensemble:
                sep.name = dst.name
            x = stereo_44k(audio)
            if args.device.startswith("cuda"):
                torch.cuda.reset_peak_memory_stats()
            t0 = time.time()
            g = sep.guitar(x)
            dt = time.time() - t0
            peak = torch.cuda.max_memory_allocated() / 2**20 if args.device.startswith("cuda") else 0
            sf.write(dst, g.T, 44100, subtype="FLOAT")
            timing.write(json.dumps({"item": dst.name, "audio_s": x.shape[1] / 44100, "wall_s": dt,
                                     "peak_mib": round(peak)}) + "\n")
            timing.flush()
            print(f"[{k + 1}/{len(items)}] {dst.name}: {x.shape[1] / 44100:.0f}s in {dt:.1f}s", flush=True)
        rows.append(f"{dst}\t{notes}\tsep-{args.separator}/{group.removeprefix('mix/')}")
    name = f"{Path(args.manifest).stem}_{args.separator}.tsv"
    (data / name).write_text("\n".join(rows) + "\n")
    print(f"wrote {data / name} ({len(rows)} items)")
if __name__ == "__main__":
    main()
