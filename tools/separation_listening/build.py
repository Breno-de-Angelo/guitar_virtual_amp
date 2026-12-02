#!/usr/bin/env python3
"""Listening page: short clips of songs through every installed separator.

Each clip goes through htdemucs_6s, BS-RoFormer SW, the lead/rhythm model on
SW's guitar stem, the pan split of that stem (as transcribe/stereo.rs) and the
karaoke model on SW's vocal stem, the way the transcription pipeline runs them.
OUT gets index.html, manifest.js and clips/<song>/<group>_<stem>.{flac,png};
steps whose outputs exist are skipped. See README.md.

    python build.py [--out DIR] [--secs 30] YOUTUBE_ID[:START[:TITLE]] ...

A song is the app's YouTube audio cache (<data dir>/youtube_audio/ID.m4a) or
any audio file path. START (seconds) defaults to the middle of the song.
Needs numpy, scipy, soundfile and matplotlib (the align-venv has them) and
the separators installed by scripts/install_demucs.sh,
install_bs_roformer.sh, install_lead_rhythm.sh and
install_lead_backing_vocals.sh.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import numpy as np
import soundfile as sf
from scipy.signal import stft, istft

HERE = Path(__file__).resolve().parent
DATA = Path(os.environ.get("GVA_DATA_DIR", Path.home() / ".local/share/guitar_virtual_amp"))
TOOLS = DATA / "tools"
MODELS = TOOLS / "models"
AUDIO = DATA / "youtube_audio"
MSST_PY = TOOLS / "msst-venv/bin/python"
MSST_RUN = TOOLS / "msst-venv/separate_msst.py"
MSST_SRC = TOOLS / "msst-venv/src/msst"
DEMUCS = TOOLS / "demucs-venv/bin/demucs"
RATE = 44100

SIX = ["guitar", "bass", "drums", "vocals", "piano", "other"]


def run(cmd):
    print("+", " ".join(str(c) for c in cmd), flush=True)
    subprocess.run([str(c) for c in cmd], check=True)


def msst(model_type, config, ckpt, inp, out):
    if out.exists() and any(out.glob("*.wav")):
        return
    out.mkdir(parents=True, exist_ok=True)
    run([MSST_PY, MSST_RUN, "--msst", MSST_SRC, "--model-type", model_type,
         "--config", config, "--checkpoint", ckpt, inp, out])


def read(path):
    x, sr = sf.read(path, dtype="float32", always_2d=True)
    assert sr == RATE, (path, sr)
    if x.shape[1] == 1:
        x = np.repeat(x, 2, 1)
    return x[:, :2]


def pan_split(x):
    """Left/center/right soft masks on a 2048/512 STFT, as stereo.rs."""
    l, r = x[:, 0], x[:, 1]
    _, _, L = stft(l, nperseg=2048, noverlap=1536)
    _, _, R = stft(r, nperseg=2048, noverlap=1536)
    tot = np.abs(L) + np.abs(R)
    p = np.where(tot > 1e-12, (np.abs(R) - np.abs(L)) / np.maximum(tot, 1e-12), 0.0)
    side = np.clip((np.abs(p) - 0.2) / 0.3, 0, 1)
    w = {"left": np.where(p < 0, side, 0), "center": 1 - side, "right": np.where(p >= 0, side, 0)}
    out = {}
    for k, m in w.items():
        _, y = istft(0.5 * (L + R) * m, nperseg=2048, noverlap=1536)
        out[k] = y[: len(l)].astype(np.float32)
    return out


def spectrogram_png(x, path, ref_db):
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt

    mono = x.mean(1) if x.ndim == 2 else x
    f, _, S = stft(mono, fs=RATE, nperseg=2048, noverlap=1536)
    db = 20 * np.log10(np.abs(S) + 1e-9)
    # Log-frequency rows from 40 Hz to 16 kHz.
    rows = np.geomspace(40, 16000, 160)
    idx = np.clip(np.searchsorted(f, rows), 0, len(f) - 1)
    img = db[idx]
    fig = plt.figure(figsize=(12, 1.6), dpi=100)
    ax = fig.add_axes([0, 0, 1, 1])
    ax.imshow(img, origin="lower", aspect="auto", cmap="magma", vmin=ref_db - 80, vmax=ref_db)
    ax.set_axis_off()
    fig.savefig(path)
    plt.close(fig)


def duration(path):
    out = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=duration",
                          "-of", "csv=p=0", str(path)], check=True, capture_output=True, text=True)
    return float(out.stdout)


def parse_song(spec, secs):
    """ID[:START[:TITLE]] -> (key, title, source path, start)."""
    name, _, rest = spec.partition(":")
    start, _, title = rest.partition(":")
    source = Path(name).expanduser()
    if not source.is_file():
        source = AUDIO / f"{name}.m4a"
    if not source.is_file():
        sys.exit(f"{name}: not a file nor in {AUDIO}")
    meta = DATA / "tab_repository"
    if not title and meta.is_dir():
        for sidecar in meta.glob("*.gvtab.json"):
            m = json.loads(sidecar.read_text())
            if (m.get("source") or {}).get("youtube_id") == name:
                title = f"{m.get('artist', '')} – {m.get('title', '')}".strip(" –")
                break
    title = title or source.stem
    start = float(start) if start else max(0.0, (duration(source) - secs) / 2)
    key = "".join(c if c.isalnum() else "_" for c in source.stem)
    return key, title, source, round(start, 2)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--out", type=Path, default=Path.home() / ".cache/gva_test/listen",
                    help="output folder (default ~/.cache/gva_test/listen); keep it out of the repo")
    ap.add_argument("--secs", type=float, default=30.0, help="clip length")
    ap.add_argument("songs", nargs="+", help="YOUTUBE_ID[:START[:TITLE]] or audio file path")
    args = ap.parse_args()
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=True)
    SECS = args.secs
    manifest = []
    for spec in args.songs:
        key, title, source, start = parse_song(spec, SECS)
        d = out / "clips" / key
        work = d / "work"
        work.mkdir(parents=True, exist_ok=True)
        mix = work / "mix.wav"
        if not mix.exists():
            run(["ffmpeg", "-v", "error", "-y", "-ss", f"{start}", "-i", source,
                 "-t", f"{SECS}", "-ar", str(RATE), "-ac", "2", "-c:a", "pcm_f32le", mix])

        dem = work / "htdemucs_6s"
        if not (dem / "guitar.wav").exists():
            run([DEMUCS, "-n", "htdemucs_6s", "-o", work, "--filename", "{stem}.{ext}", mix])
        sw = work / "sw"
        msst("bs_roformer", MODELS / "bs_roformer_sw/BS-Rofo-SW-Fixed.yaml",
             MODELS / "bs_roformer_sw/BS-Rofo-SW-Fixed.ckpt", mix, sw)
        lr = work / "lead_rhythm"
        msst("mel_band_roformer", MODELS / "lead_rhythm/mbr_lead_rhythm_guitar_listra92_config.yaml",
             MODELS / "lead_rhythm/mbr_lead_rhythm_guitar_listra92.ckpt", sw / "guitar.wav", lr)
        kar = work / "karaoke"
        msst("mel_band_roformer", MODELS / "lead_backing_vocals/mbr_karaoke_aufr33_viperx_config.yaml",
             MODELS / "lead_backing_vocals/mbr_karaoke_aufr33_viperx.ckpt", sw / "vocals.wav", kar)

        m = read(mix)
        n = len(m)
        fit = lambda x: x[:n] if len(x) >= n else np.pad(x, ((0, n - len(x)),) + ((0, 0),) * (x.ndim - 1))
        sw_guitar, sw_vocals = fit(read(sw / "guitar.wav")), fit(read(sw / "vocals.wav"))
        lead = fit(read(lr / "Lead.wav"))
        lead_voc = fit(read(kar / "karaoke.wav"))
        pans = pan_split(sw_guitar)

        groups = [
            ("mix", "Original", "O trecho da música, sem processar.",
             [("mix", "Mistura", m)]),
            ("htdemucs", "Demucs htdemucs_6s", "Fallback do app quando o BS-RoFormer não está instalado.",
             [(s, s, fit(read(dem / f"{s}.wav"))) for s in SIX]),
            ("sw", "BS-RoFormer SW", "Separador padrão do app (6 stems).",
             [(s, s, fit(read(sw / f"{s}.wav"))) for s in SIX]),
            ("lead_rhythm", "Lead/rhythm (listra92) sobre a guitarra do SW",
             "Como o app divide guitarras hoje: solo = saída do modelo; base = guitarra − solo.",
             [("lead", "solo (Lead)", lead), ("rhythm", "base (guitarra − solo)", sw_guitar - lead)]),
            ("pan", "Pan split da guitarra do SW",
             "Fallback antigo (stereo.rs): máscaras suaves por posição no estéreo. Mono.",
             [(k, {"left": "esquerda", "center": "centro", "right": "direita"}[k], v) for k, v in pans.items()]),
            ("karaoke", "Karaokê (aufr33/viperx) sobre a voz do SW",
             "Voz 1 = saída do modelo; Voz 2 (backing) = voz − Voz 1.",
             [("lead", "Voz 1 (principal)", lead_voc), ("backing", "Voz 2 (backing)", sw_vocals - lead_voc)]),
        ]

        ref = 20 * np.log10(np.abs(stft(m.mean(1), nperseg=2048, noverlap=1536)[2]).max() + 1e-9)
        song = {"key": key, "title": title, "source": source.name, "start": start, "secs": SECS, "groups": []}
        for gkey, glabel, gdesc, stems in groups:
            g = {"key": gkey, "label": glabel, "desc": gdesc, "stems": []}
            for skey, slabel, x in stems:
                stem = f"{gkey}_{skey}"
                flac, png = d / f"{stem}.flac", d / f"{stem}.png"
                x = np.clip(x, -1, 1)
                if not flac.exists():
                    sf.write(flac, x, RATE, subtype="PCM_16")
                if not png.exists():
                    spectrogram_png(x, png, ref)
                power = float(np.mean(np.square(x)))
                share = power / max(float(np.mean(np.square(m))), 1e-12)
                g["stems"].append({"key": stem, "label": slabel,
                                   "audio": f"clips/{key}/{stem}.flac", "png": f"clips/{key}/{stem}.png",
                                   "db": round(10 * np.log10(max(share, 1e-12)), 1)})
            song["groups"].append(g)
        manifest.append(song)
        print(f"{key}: ok", flush=True)

    (out / "manifest.js").write_text("window.MANIFEST = " + json.dumps(manifest, ensure_ascii=False, indent=1) + ";\n")
    shutil.copy(HERE / "index.html", out / "index.html")
    print(f"open: python3 -m http.server 8765 --directory {out}  ->  http://localhost:8765", flush=True)


if __name__ == "__main__":
    sys.exit(main())
