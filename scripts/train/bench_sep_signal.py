"""Signal-level scores of guitar separators on MoisesDB (`prepare_moisesdb.py`
windows): every separator's guitar stem (`bench_separation.py --manifest
moises_mix.tsv`, manifests `moises_mix_<separator>.tsv`) against the sum of
the song's isolated guitar tracks, which the mix contains exactly.
Metrics, per song (60 s window, stereo), with MSST's implementations
(`utils/metrics.py`, the code behind the MVSep leaderboards):
- `sdr`: 10 log10(sum s^2 / sum (s - s_hat)^2) over the whole window, the
  "utterance" SDR of the Sound Demixing Challenge 2023 and MVSep (not
  museval's framewise BSSEval v4 cSDR, which papers on MUSDB18 report);
- `sdri`: `sdr` minus the SDR of the mix itself as the estimate;
- `si_sdr`: scale-invariant SDR (Le Roux et al. 2019);
- `bleedless`, `fullness`: MVSep's mel-spectrogram scores (higher is
  better): how much the stem has that the reference lacks (bleed), and how
  much of the reference it keeps.
Comparison: only songs every listed separator has are scored, so all rows
cover the same songs. For each separator against `--baseline`, the mean
per-song difference with a paired bootstrap 95% interval (10,000 resamples
over songs) and a Wilcoxon signed-rank p-value.
Caveat: MoisesDB may be in the training data of community checkpoints
(unknown for most); see the separation section of
docs/transcription_roadmap.md.
Usage:
  python bench_sep_signal.py --data PREPARED_MOISES --msst ~/gva/MSST --out SIGNAL \\
      [--separators htdemucs_6s,bsrofo_sw] [--baseline bsrofo_sw] [--songs test_songs.txt]
Per-song scores are cached in SIGNAL/<separator>.jsonl; the report goes to
SIGNAL/report.md and SIGNAL/report.json.
"""
import argparse
import json
import sys
from pathlib import Path
import numpy as np
import soundfile as sf
METRICS = ["sdr", "sdri", "si_sdr", "bleedless", "fullness"]
KINDS = ["distorted", "clean", "acoustic"]
def song_of(path):
    """MoisesDB song id from `<song>__mix.flac`, `<song>__guitar.flac` or a
    separator's `<group>__<song>__mix.wav`."""
    return Path(path).stem.split("__")[-2]
def manifest(path):
    out = {}
    for line in open(path):
        audio, _, group, *_ = line.rstrip("\n").split("\t")
        out[song_of(audio)] = (audio, group.rsplit("/", 1)[1])
    return out
def read(path):
    x, sr = sf.read(path, dtype="float32", always_2d=True)
    assert sr == 44100, (path, sr)
    return x.T[:2]
def score(ref, est, mix, m):
    n = min(ref.shape[1], est.shape[1], mix.shape[1])
    ref, est, mix = (a[:, :n].astype(np.float64) for a in (ref, est, mix))
    sdr = float(m.sdr(ref[None], est[None])[0])
    bleedless, fullness = m.bleed_full(ref, est)
    return {"sdr": sdr, "sdri": sdr - float(m.sdr(ref[None], mix[None])[0]),
            "si_sdr": float(m.si_sdr(ref, est)), "bleedless": float(bleedless), "fullness": float(fullness)}
def bootstrap(d, rng, n=10000):
    idx = rng.integers(0, len(d), size=(n, len(d)))
    means = d[idx].mean(1)
    return float(np.percentile(means, 2.5)), float(np.percentile(means, 97.5))
def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--data", type=Path, required=True)
    ap.add_argument("--msst", type=Path, required=True, help="MSST clone (utils/metrics.py)")
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("--separators", default=None, help="comma-separated (default: every moises_mix_<name>.tsv)")
    ap.add_argument("--baseline", default="bsrofo_sw")
    ap.add_argument("--songs", type=Path, default=None, help="only the song ids listed in this file")
    args = ap.parse_args()
    data, out = args.data.expanduser(), args.out.expanduser()
    out.mkdir(parents=True, exist_ok=True)
    sys.path.insert(0, str(args.msst.expanduser()))
    from utils import metrics as m
    seps = (args.separators.split(",") if args.separators else
            sorted(p.stem.removeprefix("moises_mix_") for p in data.glob("moises_mix_*.tsv")))
    refs, mixes = manifest(data / "moises_iso.tsv"), manifest(data / "moises_mix.tsv")
    stems = {s: manifest(data / f"moises_mix_{s}.tsv") for s in seps}
    songs = set(refs)
    for s in seps:
        songs &= set(stems[s])
    if args.songs:
        songs &= set(args.songs.expanduser().read_text().split())
    songs = sorted(songs)
    print(f"{len(songs)} songs common to {', '.join(seps)}", flush=True)
    scores = {}
    for s in seps:
        cache = out / f"{s}.jsonl"
        have = {}
        if cache.exists():
            for line in open(cache):
                r = json.loads(line)
                have[r["song"]] = r
        f = open(cache, "a")
        for k, song in enumerate(songs):
            if song not in have:
                ref, mix, est = read(refs[song][0]), read(mixes[song][0]), read(stems[s][song][0])
                r = {"song": song, "kind": refs[song][1], **score(ref, est, mix, m)}
                f.write(json.dumps(r) + "\n")
                f.flush()
                have[song] = r
                print(f"[{s} {k + 1}/{len(songs)}] {song}: SDR {r['sdr']:.2f} dB", flush=True)
        scores[s] = [have[song] for song in songs]
    rng = np.random.default_rng(0)
    from scipy.stats import wilcoxon
    report = {"songs": len(songs), "baseline": args.baseline, "rows": {}}
    lines = [f"# Guitar stem vs isolated guitars, MoisesDB ({len(songs)} songs, 60 s windows)", "",
             "Mean over songs (median in brackets). SDR as in SDX23/MVSep (whole window), dB.", "",
             "| separator | " + " | ".join(METRICS) + " | " + " | ".join(f"SDR {k}" for k in KINDS) + " |",
             "|---|" + "---|" * (len(METRICS) + len(KINDS))]
    for s in seps:
        rows = scores[s]
        row = {mt: {"mean": float(np.mean([r[mt] for r in rows])),
                    "median": float(np.median([r[mt] for r in rows]))} for mt in METRICS}
        for kind in KINDS:
            v = [r["sdr"] for r in rows if r["kind"] == kind]
            row[f"sdr_{kind}"] = {"mean": float(np.mean(v)) if v else None, "n": len(v)}
        report["rows"][s] = row
        cells = [f"{row[mt]['mean']:.2f} ({row[mt]['median']:.2f})" for mt in METRICS]
        cells += [f"{row[f'sdr_{k}']['mean']:.2f} ({row[f'sdr_{k}']['n']})" if row[f"sdr_{k}"]["n"] else "" for k in KINDS]
        lines.append(f"| {s} | " + " | ".join(cells) + " |")
    if args.baseline in scores:
        lines += ["", f"Paired difference against {args.baseline}: mean per song, bootstrap 95% interval, "
                  "Wilcoxon p.", "", "| separator | SDR | SI-SDR | bleedless | fullness |", "|---|---|---|---|---|"]
        base = scores[args.baseline]
        for s in seps:
            if s == args.baseline:
                continue
            cells = []
            for mt in ("sdr", "si_sdr", "bleedless", "fullness"):
                d = np.array([a[mt] - b[mt] for a, b in zip(scores[s], base)])
                lo, hi = bootstrap(d, rng)
                p = float(wilcoxon(d).pvalue) if np.any(d != 0) else 1.0
                report["rows"][s][f"diff_{mt}"] = {"mean": float(d.mean()), "ci95": [lo, hi], "p": p}
                cells.append(f"{d.mean():+.2f} [{lo:+.2f}, {hi:+.2f}] p={p:.1g}")
            lines.append(f"| {s} | " + " | ".join(cells) + " |")
    text = "\n".join(lines) + "\n"
    (out / "report.md").write_text(text)
    (out / "report.json").write_text(json.dumps(report, indent=1) + "\n")
    print(text)
if __name__ == "__main__":
    main()
