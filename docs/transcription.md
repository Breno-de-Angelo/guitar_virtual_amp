# Automatic tablature

How the app turns a recording into a Guitar Pro tab, what to install for it, the batch mode and
the measured quality. The research behind it is in `docs/papers/tablature-transcription/` and
the plan in [transcription_roadmap.md](transcription_roadmap.md).

The search bar at the top of the Tabs page finds a song: while you type it lists your own tabs
(recent, transcribed and in your tab folder), and **🔎 Buscar no YouTube** lists recordings to
transcribe. Picking one (or **🤖 Transcrever** next to a Spotify track without a tab, or
**⚡ Transcrever arquivo de áudio...** under the search bar) turns a recording into a tab with a
guitar and a bass track. The audio comes from
a file (mp3, flac, ogg, wav, m4a) or from **YouTube**: search by artist and song (or paste a
link), press ▶ on a result to listen to it right in the app (with a seek bar) before choosing it,
load more results if needed, and the app downloads the audio track with
[yt-dlp](https://github.com/yt-dlp/yt-dlp). Results show the channel (✔ verified), length and
views; the label's official audio is tagged and ranked first, and videos you already made a tab
from are marked with an "Abrir tab" button. From a Spotify track the search starts by itself and
the result whose length matches the Spotify track best is preselected (live, cover, karaoke and
lesson videos rank last). Downloads are kept in
`<data dir>/guitar_virtual_amp/youtube_audio/` for playback in sync with the tab, never in the
repository. YouTube's Terms of Service only allow downloading where YouTube offers it or with
permission from YouTube and the rights holders: use it for content you have the right to
download. Everything else runs on your computer:

1. A separator splits the guitar, bass and drum stems, using the GPU when PyTorch sees one:
   [BS-RoFormer SW](https://huggingface.co/FractalSurfer/BS-RoFormer-SW-6stem), run through
   [MSST](https://github.com/ZFTurbo/Music-Source-Separation-Training), when installed (its
   guitar stem transcribes better: note F1 0.81 against 0.74 on band mixes), else
   [Demucs](https://github.com/facebookresearch/demucs) `htdemucs_6s` (MIT).
   `GVA_SEPARATOR=demucs|bs-roformer` forces one. Optional: without a separator, the
   instruments are transcribed from the full mix.
2. Beats and downbeats come from [Beat This!](https://github.com/CPJKU/beat_this) (MIT) on
   the mix (the `final0` checkpoint, or `small0` when it's missing); bars of 2 to 7 beats are
   decoded from its downbeats, so a song can switch meter or insert a 2/4 bar. Without it, a simpler tracker uses the drum stem (or the mix) and assumes
   4/4.
3. With separation, the stereo guitar stem is split by pan position (left, center, right). Parts
   that play different things (say, rhythm on the left and lead in the middle) become separate
   guitar tracks; parts that play the same notes (one guitar panned halfway, a double-tracked
   part, a stereo delay) stay one. When the lead/rhythm model is installed
   (`scripts/install_lead_rhythm.sh`), it splits the guitar stem first into the lead guitar
   (solos, fills) and the rest, so a solo over a rhythm guitar in the same spot of the mix
   gets its own track ("Guitarra solo"), with its own tone estimate; the rhythm stem is then
   one track. On 111 MoisesDB songs with two or more guitars, the F1 of each guitar with its
   track went from 0.34 to 0.42 and the right number of guitar tracks from 35% to 69% of the
   songs (held-out half). The number of tracks is decided per song, with no option: the
   rhythm stem is not split further by pan (on 222 MoisesDB songs that got the guitar count
   right in 33% of them, against 57% without), and with `scripts/install_lead_backing_vocals.sh`
   the vocals become Voz 1 (lead) and Voz 2 (backing) when the backing vocals hold 6% of the
   vocal stem's power (right on 82-83% of 218 songs with vocals, held-out halves).
   There is no option for which instruments to transcribe: each separated stem (guitar,
   bass, drums, vocals, piano, other) becomes tracks when it plays within 15 dB of the mix
   in 2% of the song (piano and other: 18 dB in 15%, since they collect everyone's bleed),
   at least 2 s (`transcribe/presence.rs`; right in 207-222 of 222 MoisesDB windows per
   instrument, against the isolated tracks). Piano, other and vocals then need 20 Basic
   Pitch notes (notes the guitar or bass already has are bleed; the vocal line one note
   at a time). The drum stem becomes "Bateria (IA)": kick, snare and hi-hat by NMF with
   templates learned on isolated drum tracks (`transcribe/drums.rs`; F1 0.80, 0.78 and
   0.59 on 111 held-out MoisesDB songs). Without separation, guitar and bass come from
   the mix. The CLI's `--no-guitar`, `--no-bass`, `--no-drums` and `--no-others` skip
   instruments to save time.
4. Guitar notes come from the guitar transcription model of
   [Riley et al. (GAPS, ISMIR 2024)](https://arxiv.org/abs/2408.08653) (MIT), bass notes (and
   guitar notes when that model isn't installed) from
   [Basic Pitch](https://github.com/spotify/basic-pitch) (Apache-2.0, bundled in
   `guitar_core/assets/models/`). All models run in pure Rust with
   [tract](https://github.com/sonos/tract). Basic Pitch's pitch contour (a third of a semitone
   resolution) then marks bends (height snapped to ¼, ½, full, 1½ or 2 steps), releases and
   released pre-bends, vibrato, slides (into the next note, picked or legato; into a note from
   below or above; down off a note), hammer-ons/pull-offs and tapped notes (legato runs that
   jump past the hand's reach at least twice) on single-note lines, and merges bends the note
   model split in two. The spectrum just after each attack marks palm mutes (also on chords)
   and natural harmonics, written at the fret where they are touched; pinch harmonics are a
   rough rule (a squeal an octave or more above the line, over a fretted note).
5. Notes struck together become chords; every beat is written as 16ths or 8th-note triplets,
   whichever fits the timing; strings and frets come from a cost on stretch, hand moves and
   muted strings plus how often guitarists use each string for a pitch (learned from
   GuitarSet), or from the learned fingering model when it's installed (6-string guitars,
   see below); slides and hammer-ons stay on one string and bent notes off open strings; a
   tuning is picked from the lowest notes (standard, Eb, drop D, drop C, 7 and 8 strings).
6. The result goes to the tab repository, `<data dir>/guitar_virtual_amp/tab_repository/`:
   `Artist - Title.gp5` (opens in Guitar Pro, TuxGuitar, MuseScore) plus `Artist - Title.gvtab.json`
   with the source audio's SHA-256, the engines used and the time of every bar, which the tab
   player uses to play the original recording in sync. Audio is never copied into the repository.

Install a separator and yt-dlp once (need [uv](https://docs.astral.sh/uv/); BS-RoFormer also
needs git, yt-dlp needs ffmpeg). Demucs is about 5 GB with the CUDA build of PyTorch;
BS-RoFormer adds a ~700 MB checkpoint and needs about 4 GB of free GPU memory. Both take
`--cpu` for a smaller CPU-only build. Rerun `install_ytdlp.sh` when YouTube downloads start
failing (YouTube changes often):

```bash
scripts/install_bs_roformer.sh            # preferred separator (local use only, see the README's License)
scripts/install_lead_rhythm.sh            # lead/rhythm guitar split, after BS-RoFormer (local use only)
scripts/install_lead_backing_vocals.sh    # lead/backing vocals split (local use only)
scripts/install_demucs.sh                 # and/or Demucs (the fallback)
scripts/install_ytdlp.sh
scripts/install_transcription_models.sh   # guitar model + Beat This! (~200 MB)
```
The last one downloads the Beat This! ONNX files (final0 and small0) and the guitar model
checkpoint, which it exports to ONNX with PyTorch (reusing the Demucs environment when there
is one).

**Tone estimate (experimental).** With **Estimar o timbre** ticked in the Transcribe form (or
`--tone` in batch mode; needs a separator), after the tab the app searches its own pedals for a
chain that makes each guitar track sound like the recording: compressor, distortion, amp gain and
voicing, delay (its time measured from the echoes), reverb, and a final matching filter loaded in a
Cabinet pedal. For each track it saves two user presets named after the song and track, which
show up under 💡 Timbre on the Tabs page: the search result, and the nearest factory preset plus
the matching filter. It takes 15-30 s per guitar track, depending on the machine (about 8 s on 28 threads). It's a starting point to adjust by ear: on
EGDB recordings through amp simulations the search is closer to the target than the nearest
factory preset, but on separated stems the factory preset plus the matching filter is about as
close, and no listening test has been done. Details in
`docs/papers/tone-estimation/` and `ROADMAP.md`.

Batch mode, to fill the repository offline (skips files already transcribed):

```bash
cargo run --release -p guitar_desktop --bin transcribe -- ~/Music/
cargo run --release -p guitar_desktop --bin transcribe -- --youtube "Legião Urbana Tempo Perdido" --youtube https://youtu.be/<id>
cargo run --release -p guitar_desktop --bin transcribe -- --help
```

Measured quality (note onset within 80 ms and exact pitch, F1, on the final tab), with the
optional models installed:

| Benchmark | F1 |
|---|---|
| [GuitarSet](https://zenodo.org/records/3371780), 60 real solo acoustic recordings (tempo right in 59, bar lines on the beat in 57) | 0.83 |
| Same recordings through the "Blues Crunch" preset | 0.76 |
| Same recordings through the "Metal High Gain" preset (8% octave errors, mostly an octave low; a later run on players 03-05 only: 0.43, and 0.69 with the electric model below) | 0.24 |
| Isolated guitar tracks rendered from Guitar Pro files | 0.85 |
| SoundFont-rendered full mixes without separation | 0.68 |
| Two GuitarSet guitars in one stereo mix (rhythm + lead), lead part | 0.85-0.88 (0.40-0.43 as one track) |

Given the right notes, 75% land on the same string as the GuitarSet player (held-out
players) with the default fingering; the learned fingering model below raises the final tab's
string/fret agreement on those players from 68% to 78%. Expect to fix the tab by hand: palm mutes are found on 74-85% of the muted notes of clean
recordings but about half through an amp, natural harmonics on about half, pinch harmonics
hardly ever (Section 10 of the paper has the numbers), two rhythm guitars playing
different parts from the same spot of the mix stay one track, and heavy distortion breaks the default
guitar model (see the metal row). The benchmarks are ignored tests in
`guitar_core/src/transcribe/eval.rs` (`eval_guitarset`, `eval_transcription`,
`eval_fingering`, `eval_real`, `eval_guitar_pairs`, `eval_guitar_split`, `eval_manifest`).

**Electric guitar model (optional, local).** `scripts/train/` fine-tunes the guitar model on
electric guitar (EGDB, Guitar-TECHS, GuitarSet players 00-02, rendered through the app's amp
presets). Copy the exported `.onnx` to `<data dir>/guitar_virtual_amp/tools/models/guitar_electric_crnn.onnx`
and the Transcribe form offers GAPS or electric (batch CLI: `--guitar-model electric`);
`GVA_GUITAR_MODEL` overrides both. On GuitarSet players 03-05 through the "Metal High Gain"
preset, the final tab's F1 goes from 0.43 to 0.69. Raw note F1 of an earlier run (4000 steps),
original model -> fine-tuned, on recordings it never saw:

| Test set | Original | Fine-tuned |
|---|---|---|
| GuitarSet players 03-05, clean / "Blues Crunch" / "Metal High Gain" | 0.87 / 0.80 / 0.29 | 0.88 / 0.84 / 0.63 |
| EGDB, Plexi amp (unseen tone) | 0.67 | 0.81 |
| GOAT test split (ISMIR 2025), DI / 5 amp tones | 0.76 / 0.48-0.63 | 0.81 / 0.68-0.75 |
| IDMT-SMT-Guitar licks (bends, slides, vibrato, harmonics) | 0.86 | 0.88 |
| Guitar-TECHS musical excerpts, DI / miked amp | 0.83 / 0.80 | 0.81 / 0.78 |
| Band mixes (labelled guitar over MUSDB18 drums, bass, vocals), EGDB Marshall | 0.75 | 0.81 |
| Band mixes, Guitar-TECHS excerpts | 0.71 / 0.64 | 0.63 / 0.62 |

It isn't the default yet: EGDB states no license, so ask its authors before distributing a
model trained on it. See `scripts/train/README.md`.

**Learned fingering (optional, local).** `scripts/train/fingering/` trains a small Transformer
(0.57M parameters) that picks each note's string from the notes around it. Copy its
`model.onnx` to `<data dir>/guitar_virtual_amp/tools/models/fingering_tagger.onnx` (or set
`GVA_FINGERING_MODEL`) and it becomes the default for 6-string guitars, with the Viterbi as a
choice in the Transcribe form (batch CLI: `--fingering learned|viterbi`). On true notes it puts
0.62 of GuitarSet solo notes on the player's string (Viterbi 0.55) and 0.81 on EGDB (0.68). It
is trained on EGDB too, so the same license caveat applies.
