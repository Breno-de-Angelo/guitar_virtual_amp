# Separation listening page

A local page for judging separators by ear. `build.py` cuts a short clip of each song, runs it
through every separator the transcription pipeline uses, and writes a page that switches between
the stems without losing the playback position (Web Audio buffers, so the switch is
sample-exact).

Groups per song, in the order the pipeline runs them:

- the original clip;
- `htdemucs_6s` (the fallback separator) and BS-RoFormer SW (the default), six stems each;
- listra92's lead/rhythm model on SW's guitar stem: lead = the model's output, rhythm = guitar
  minus lead (as `transcribe_guitars`);
- the pan split of SW's guitar stem (left/centre/right soft masks, as `transcribe/stereo.rs`);
- the karaoke model on SW's vocal stem: lead vocal = its output, backing = vocals minus it.

Each row shows a log-frequency spectrogram on the mix's dB scale (bleed is visible) and the stem's
power relative to the mix. Rows take "Limpeza" (no bleed) and "Integridade" (nothing cut) ratings
from 1 to 5 and a note, kept in the browser's `localStorage` and exported as CSV. "Adicionar
arquivo" adds any audio file (e.g. SAM Audio's output for the same clip) as another row; it is
decoded in the browser and never uploaded.

```bash
# songs: the app's YouTube cache IDs (<data dir>/youtube_audio/ID.m4a) or audio file paths,
# optionally :START (seconds; default the middle of the song) and :TITLE (default from the
# tab sidecar or the file name)
~/.local/share/guitar_virtual_amp/tools/align-venv/bin/python build.py \
    A7ry4cx6HfY:149.42 YqGXXRtlPcs:0 UKCTm7TkI88 bNGswYGuqkg
python3 -m http.server 8765 --directory ~/.cache/gva_test/listen   # http://localhost:8765
```

- Output goes to `--out` (default `~/.cache/gva_test/listen`): the clips are commercial music,
  so keep them out of the repository and don't publish the page. Separations whose outputs
  exist are reused; delete `clips/<song>/` to redo one.
- Needs numpy, scipy, soundfile and matplotlib (the align-venv has them), `ffmpeg`, and the
  separators from `scripts/install_demucs.sh`, `install_bs_roformer.sh`,
  `install_lead_rhythm.sh` and `install_lead_backing_vocals.sh`. `GVA_DATA_DIR` overrides the
  app data folder (default `~/.local/share/guitar_virtual_amp`).
- The page must be served over HTTP (it fetches the FLACs); opening `index.html` as a file
  doesn't play.
- Context: `docs/separation_next_steps.md`.
