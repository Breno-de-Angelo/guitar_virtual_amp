"""Scores the app's tabs (GP5 + `.gvtab.json` from the `transcribe` CLI) against
aligned reference tabs (`align_tabs.py` notes files: onset offset pitch velocity
technique string fret, string 1 = highest). Replaces the Tab F1 path that
needed the removed `fingering` example.

The app's notes are put in recording time with the sidecar's `bar_audio_secs`
(each bar's start in the recording; inside a bar, linear in score time). All
guitar tracks of the app ("Guitarra ...") are pooled and compared with all
guitar tracks of the reference (`all_guitars.txt`), so the scores do not
depend on how parts were split into tracks.

Per song: note F50 (onset within 50 ms + pitch), Tab F1 (same + string), and
string accuracy on the matched notes; then means per group.

Usage:
  python score_real_tabs.py --repo ~/gva_real/app_head --manifest ~/gva_real/eval_real_auto.tsv \
      --names ~/gva_real/app_in [--out report.json]
`--names` is the folder of "Artist - Title" links given to the CLI: each link's
target audio file ties the app's tab to the manifest row.
"""
import argparse
import json
from collections import defaultdict
from pathlib import Path

import mir_eval
import numpy as np

import gp_tabs

TOL = 0.05


def app_notes(gp5, sidecar):
    tab = gp_tabs.load(gp5)
    meta = json.loads(Path(sidecar).read_text())
    bars = meta.get("bar_audio_secs") or []
    occ = tab.occurrences()
    out = []
    for k, track in enumerate(tab.tracks):
        if track.kind != "guitar" or not track.name.lower().startswith("guitarra"):
            continue
        for n in tab.notes(k):
            o = n["occurrence"]
            if o + 1 >= len(bars) or o >= len(occ):
                continue
            _, s0, s1, _ = occ[o]
            a0, a1 = bars[o], bars[o + 1]
            scale = (a1 - a0) / max(s1 - s0, 1e-6)
            on = a0 + (n["start"] - s0) * scale
            off = a0 + (n["end"] - s0) * scale
            out.append((on, max(off, on + 0.01), n["pitch"], n["string"]))
    return np.array(out).reshape(-1, 4)


def ref_notes(path):
    rows = []
    for line in Path(path).read_text().splitlines():
        f = line.split()
        if len(f) >= 7:
            rows.append((float(f[0]), max(float(f[1]), float(f[0]) + 0.01), int(f[2]), int(f[5])))
    return np.array(rows).reshape(-1, 4)


def match(ref, est, with_string):
    """Number of matched notes (onset within TOL, same pitch, and same string
    when asked) and the matched pairs."""
    if not len(ref) or not len(est):
        return 0, []
    # Look up one reference row's time window at a time, even if every note
    # has the same pitch. Widen the lookup by one rounding unit; eligibility
    # below uses mir_eval's inclusive test on the rounded *difference*.
    decimals = mir_eval.transcription.N_DECIMALS
    window = TOL + 10.0 ** -decimals
    order = np.argsort(est[:, 0])
    times = est[order, 0]
    onsets = ref[:, 0]
    centers = onsets.astype(np.result_type(onsets, times, np.float64), copy=False)
    left = np.searchsorted(times, centers - window)
    right = np.searchsorted(times, centers + window, side="right")

    def log_pitch(notes):
        code = notes[:, 2] + (128 * notes[:, 3] if with_string else 0)
        return np.log2(mir_eval.util.midi_to_hz(code))

    ref_pitch, est_pitch = log_pitch(ref), log_pitch(est)
    graph = {}
    for i in np.flatnonzero(left < right):
        span = slice(left[i], right[i])
        js = order[span]
        onset_hit = np.around(np.abs(onsets[i] - times[span]), decimals) <= TOL
        pitch_hit = np.abs(1200 * (ref_pitch[i] - est_pitch[js])) <= 50.0
        # match_notes builds est -> refs from np.where in row-major order.
        # Both dict insertion order and neighbor order break matching ties.
        for j in sorted(js[onset_hit & pitch_hit]):
            graph.setdefault(j, []).append(i)
    pairs = sorted(mir_eval.util._bipartite_match(graph).items())
    return len(pairs), pairs


def f1(m, n_ref, n_est):
    return 2 * m / max(n_ref + n_est, 1)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo", type=Path, required=True)
    ap.add_argument("--manifest", type=Path, required=True)
    ap.add_argument("--names", type=Path, required=True)
    ap.add_argument("--out", type=Path, default=None)
    args = ap.parse_args()
    by_audio = {}
    for link in args.names.iterdir():
        by_audio[Path(link.resolve()).stem] = link.stem
    tabs = {}
    for side in args.repo.glob("*.gvtab.json"):
        meta = json.loads(side.read_text())
        tabs[f"{meta.get('artist', '')} - {meta.get('title', '')}"] = (side.with_name(side.name.replace(".gvtab.json", ".gp5")), side)
    rows = []
    for line in args.manifest.read_text().splitlines():
        audio, notes, group = line.split("\t")[:3]
        name = by_audio.get(Path(audio).stem)
        hit = next((v for k, v in tabs.items() if name and k.lower() == name.lower()), None)
        if hit is None or not hit[0].exists():
            print(f"{name or audio}: no tab from the app", flush=True)
            continue
        ref, est = ref_notes(notes), app_notes(*hit)
        m_note, pairs = match(ref, est, False)
        m_tab, _ = match(ref, est, True)
        string_acc = np.mean([ref[i, 3] == est[j, 3] for i, j in pairs]) if pairs else 0.0
        r = dict(song=name, group=group, n_ref=len(ref), n_est=len(est), note_f=f1(m_note, len(ref), len(est)),
                 tab_f=f1(m_tab, len(ref), len(est)), string_acc=float(string_acc),
                 recall=m_note / max(len(ref), 1), precision=m_note / max(len(est), 1))
        rows.append(r)
        print(f"{name:55s} note F {r['note_f']:.2f}  tab F {r['tab_f']:.2f}  string {r['string_acc']:.2f}  "
              f"P {r['precision']:.2f} R {r['recall']:.2f}  ({len(est)} / {len(ref)} notes)", flush=True)
    groups = defaultdict(list)
    for r in rows:
        groups[r["group"]].append(r)
        groups["all"].append(r)
    print()
    for g, rs in sorted(groups.items()):
        print(f"{g:16s} n={len(rs):2d}  " + "  ".join(
            f"{k} {np.mean([r[k] for r in rs]):.3f}" for k in ("note_f", "tab_f", "string_acc", "precision", "recall")))
    if args.out:
        args.out.write_text(json.dumps(rows, indent=1))


if __name__ == "__main__":
    main()
