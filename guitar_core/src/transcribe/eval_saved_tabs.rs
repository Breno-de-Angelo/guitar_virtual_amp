//! Ignored, CPU-only replay of archived *predictions*, not a reference scorer.
//! Under `~/gva_agents/tab-out/saved-tabs/`, `<list>.tsv` is `audio_id<TAB>archive stem`
//! (no header); only IDs in the frozen `../dev.tsv` are eligible. `<setting>.json` is e.g.
//! `{"model":"gaps","policy":"baseline","onset":0.3,"frame":0.1,"legacy_tuning":true}`.
//! Use `SAVED_TABS_LIST=dev SAVED_TABS_SETTING=baseline cargo test --release --workspace
//! --exclude guitar_android replay_saved_tabs -- --ignored --nocapture`. Use a new setting
//! name per experiment. `production` is the default policy. `keep_rhythm_attacks`
//! optionally overrides repeat merging on the base part for single-stage ablations.
//! `baseline` uses stock note thresholds but the current tree's techniques/assembly;
//! the archived 7734deb GP5, not this replay, is the end-to-end baseline.
//!
//! Shared cache: verified mix beat grid and lossless BP time/contour rows per stem hash.
//! Each setting gets a flat `repo/` for score_real_tabs.py plus `notes/<id>/trackN.*.tsv`.
//! Snapped TSVs use the beat clock; the GP5 scorer interpolates linearly *within bars*.
//! No CRNN inference, stem selection, separator, reference notes or reference GP involved.

use super::*;
use crate::shared::tab::{export::score_to_gp5, import::load_score_file};
use serde::{Deserialize, Serialize};
use std::{fs, io::Write};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Setting {
    model: String,
    #[serde(default)]
    policy: Policy,
    onset: Option<f32>,
    frame: Option<f32>,
    #[serde(default)]
    legacy_tuning: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keep_rhythm_attacks: Option<bool>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Policy {
    Baseline,
    #[default]
    Production,
}

impl Setting {
    fn keeps_rhythm_attacks(&self) -> bool {
        self.keep_rhythm_attacks
            .unwrap_or(matches!(self.policy, Policy::Production))
    }
}

fn decoder(s: &Setting, split_stem: bool) -> Result<guitar_crnn::Decoder> {
    // This is the identity of the saved posterior file, not the installed model.
    let engine = match s.model.as_str() {
        "gaps" => guitar_crnn::ENGINE_NAME,
        "electric" => guitar_crnn::ELECTRIC_ENGINE_NAME,
        _ => return Err("expected gaps/electric".into()),
    };
    let mut decoder = guitar_crnn::Decoder::for_guitar(
        engine,
        split_stem && matches!(s.policy, Policy::Production),
    );
    let p = &mut decoder.params;
    p.onset_threshold = s.onset.unwrap_or(p.onset_threshold);
    p.frame_threshold = s.frame.unwrap_or(p.frame_threshold);
    if [p.onset_threshold, p.frame_threshold]
        .iter()
        .any(|x| !(0.0..=1.0).contains(x))
    {
        return Err("expected thresholds in [0,1]".into());
    }
    Ok(decoder)
}

fn spec(notes: &[NoteEstimate], legacy: bool) -> arrange::InstrumentSpec {
    if legacy && !notes.is_empty() {
        // 7734deb chose tuning from this single pitch, without the later E2 veto.
        let mut sorted = notes.to_vec();
        let n = sorted.len() / 50;
        let (_, low, _) = sorted.select_nth_unstable_by_key(n, |n| n.pitch);
        arrange::guitar_spec(std::slice::from_ref(low))
    } else {
        arrange::guitar_spec(notes)
    }
}

fn label(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

/// All paths are absolute. Reject symlinks (including parents), not just `..`.
fn file(p: &Path) -> Result<&Path> {
    if p.canonicalize().ok().as_deref() == Some(p) && p.is_file() {
        Ok(p)
    } else {
        Err(format!("missing/unsafe file: {}", p.display()).into())
    }
}

fn dir(parent: &Path, leaf: &str) -> Result<PathBuf> {
    let p = parent.join(leaf);
    if parent.canonicalize()? != parent || !label(leaf) {
        return Err("unsafe scratch directory".into());
    }
    if !p.exists() {
        fs::create_dir(&p)?;
    }
    if p.canonicalize()? != p || !p.is_dir() {
        return Err(format!("unsafe directory: {}", p.display()).into());
    }
    Ok(p)
}

/// Publish complete files only. Never truncate through a symlink/hard link.
fn put(p: &Path, data: &[u8]) -> Result<()> {
    if fs::symlink_metadata(p).is_ok() {
        file(p)?;
    }
    let tmp = p.with_extension(format!("part-{}", std::process::id()));
    let mut f = fs::File::create_new(&tmp)?;
    let result = f.write_all(data).and_then(|_| fs::rename(&tmp, p));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    Ok(result?)
}

fn row<const N: usize>(b: &[u8]) -> [f32; N] {
    std::array::from_fn(|i| f32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap()))
}

fn posteriors(path: &Path, samples: usize) -> Result<guitar_crnn::Posteriors> {
    const ROW: usize = 88 * 4;
    let bytes = fs::read(file(path)?)?;
    let t = bytes.len() / (4 * ROW);
    // The cache writer discards the extra centered frame at full segment boundaries.
    let segments_after_first = samples.saturating_sub(160_000).div_ceil(128_000);
    let expected = (samples.div_ceil(160) + 1).min(1000 + 800 * segments_after_first);
    if t == 0 || bytes.len() != 4 * ROW * t || t.abs_diff(expected) > 1 {
        return Err(format!(
            "wrong CRNN shape: {} bytes, expected 4 x {expected} x 88 f32",
            bytes.len()
        )
        .into());
    }
    Ok(decode_posteriors(&bytes, t))
}

/// Decode a shape-checked buffer: four contiguous planes of little-endian f32.
pub(super) fn decode_posteriors(bytes: &[u8], t: usize) -> guitar_crnn::Posteriors {
    const ROW: usize = 88 * 4;
    let plane = |i: usize| {
        bytes[i * t * ROW..(i + 1) * t * ROW]
            .chunks_exact(ROW)
            .map(row)
            .collect()
    };
    guitar_crnn::Posteriors {
        onset: plane(0),
        offset: plane(1),
        frame: plane(2),
        velocity: plane(3),
    }
}

fn contours(cache: &Path, audio: &Mono) -> Result<basic_pitch::Posteriors> {
    const STRIDE: usize = 8 + basic_pitch::CONTOUR_BINS * 4;
    if cache.try_exists()? {
        let bytes = fs::read(file(cache)?)?;
        if bytes.is_empty() || bytes.len() % STRIDE != 0 {
            return Err("truncated BP cache".into());
        }
        let mut post = basic_pitch::Posteriors::default();
        for b in bytes.chunks_exact(STRIDE) {
            post.times.push(f64::from_le_bytes(b[..8].try_into()?));
            post.contours.push(row(&b[8..]));
        }
        return Ok(post);
    }
    eprintln!("  BP cache miss {}", cache.display());
    let post = basic_pitch::posteriors(
        &audio.at(basic_pitch::SAMPLE_RATE),
        &mut |_| {},
        &AtomicBool::new(false),
    )?;
    let mut bytes = Vec::with_capacity(post.times.len() * STRIDE);
    for (t, r) in post.times.iter().zip(&post.contours) {
        bytes.extend(t.to_le_bytes());
        for &x in r {
            bytes.extend(x.to_le_bytes());
        }
    }
    put(cache, &bytes)?;
    Ok(post)
}

#[derive(Serialize, Deserialize)]
struct CachedGrid {
    times: Vec<f64>,
    bar_beats: Vec<usize>,
    bpm: f64,
    engine: String,
}

fn verified_grid(
    cache: &Path,
    mix: &Path,
    meta: &TabMetadata,
) -> Result<(arrange::BeatGrid, f64, String)> {
    let bars = &meta.bar_audio_secs;
    if bars.len() < 2 || !bars.windows(2).all(|w| w[0] < w[1]) {
        return Err("invalid archive anchors".into());
    }
    let hit = cache.try_exists()?;
    let c: CachedGrid = if hit {
        serde_json::from_slice(&fs::read(file(cache)?)?)?
    } else {
        let r = track_rhythm(&Mono::load(mix)?, None, &AtomicBool::new(false))?;
        // The original first/last notes (including bass) selected whole bars. An
        // interior point at each archived edge selects the same bars without labels.
        let (times, bar_beats) = beats::bar_grid(
            &r.beats,
            &r.downbeats,
            bars[0] + 0.001,
            bars[bars.len() - 1] - 0.001,
            r.bpm,
        );
        CachedGrid {
            times,
            bar_beats,
            bpm: r.bpm,
            engine: r.engine.into(),
        }
    };
    let grid = arrange::BeatGrid {
        times: c.times,
        bar_beats: c.bar_beats,
    };
    let actual = grid.bar_starts();
    let error = actual
        .iter()
        .zip(bars)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max);
    eprintln!(
        "  grid: {} anchors (archive {}), max drift {:.6} ms, cache {}",
        actual.len(),
        bars.len(),
        error * 1000.,
        hit
    );
    if actual.len() != bars.len()
        || error > 0.001
        || !grid.times.windows(2).all(|w| w[0] < w[1])
        || !meta.transcription.contains(&format!("beats: {}", c.engine))
    {
        return Err("archived beat grid did not reproduce".into());
    }
    if !hit {
        put(
            cache,
            &serde_json::to_vec(&CachedGrid {
                times: grid.times.clone(),
                bar_beats: grid.bar_beats.clone(),
                bpm: c.bpm,
                engine: c.engine.clone(),
            })?,
        )?;
    }
    Ok((grid, c.bpm, c.engine))
}

/// Mean L²+R² if L=R=the saved mid. The ratio is not the stereo ratio when
/// a part had side-channel energy. Doubling also preserves the silence floor.
fn powers(audio: &Mono) -> Vec<f64> {
    audio
        .samples
        .chunks(((audio.rate as f64 * LEAD_WINDOW_SECS) as usize).max(1))
        .map(|w| 2.0 * w.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / w.len() as f64)
        .collect()
}

fn mono_activity(lead: &[f64], rhythm: &[f64]) -> Vec<bool> {
    let floor = 10f64.powf(-LEAD_GATE_DB / 10.0);
    lead.iter()
        .zip(rhythm)
        .map(|(&l, &r)| l > 1e-9 && l >= floor * r)
        .collect()
}

fn dump(base: &Path, stage: &str, notes: &[NoteEstimate]) -> Result<()> {
    let mut b = b"# onset_s\tend_s\tpitch\tamplitude\n".to_vec();
    for n in notes {
        writeln!(
            b,
            "{:.9}\t{:.9}\t{}\t{:.7}",
            n.start, n.end, n.pitch, n.amplitude
        )?;
    }
    put(&base.with_extension(format!("{stage}.tsv")), &b)
}

struct Run {
    real: PathBuf,
    posts: PathBuf,
    cache: PathBuf,
    notes: PathBuf,
    repo: PathBuf,
    fingering: PathBuf,
}

fn song(run: &Run, s: &Setting, id: &str, name: &str) -> Result<()> {
    // Bind the archive display name to the dev audio ID *before* opening a file.
    let slug = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("_")
        .to_ascii_lowercase();
    if !label(id)
        || slug != id
        || Path::new(name).file_name() != Some(name.as_ref())
        || name.contains('\\')
    {
        return Err("unsafe/mismatched archive name".into());
    }
    let archive = run.real.join("app_head");
    let old_gp = archive.join(format!("{name}.gp5"));
    let mut meta: TabMetadata =
        serde_json::from_slice(&fs::read(file(&repository::sidecar_path(&old_gp))?)?)?;
    let mix = run.real.join("wav").join(format!("{id}.wav"));
    if meta.source.path.as_deref() != Some(&mix)
        || repository::file_sha256(file(&mix)?)? != meta.source.sha256
    {
        return Err("archive mix path/hash mismatch".into());
    }
    let cache = dir(&run.cache, id)?;
    let notes_dir = dir(&run.notes, id)?;
    let (grid, bpm, beat_engine) = verified_grid(
        &cache.join(format!("{}.grid1.json", meta.source.sha256)),
        &mix,
        &meta,
    )?;
    // Only to carry untouched non-guitars (bass) through the export. This is the
    // archived *app output*, not a human tab. No archived guitar notes drive replay.
    let mut tracks = load_score_file(file(&old_gp)?)?.tracks;
    if tracks.len() != meta.tracks.len()
        || tracks
            .iter()
            .zip(&meta.tracks)
            .any(|(t, i)| t.name != i.name || t.bars.len() != grid.bars())
    {
        return Err("archive GP5/sidecar track layout mismatch".into());
    }
    let mut rhythm_power = None;
    let mut engines = Vec::new();
    for (k, (track, info)) in tracks.iter_mut().zip(&mut meta.tracks).enumerate() {
        let stem_audio = info.audio.take(); // no stems are written beside these GP5s
        if !info.stem.starts_with("guitar") {
            continue;
        }
        let key = format!("track{}", k + 1);
        let flac = format!("{key}.flac");
        if stem_audio.as_deref() != Some(&flac) {
            return Err(format!("missing/unsafe saved audio for {key}").into());
        }
        let path = repository::track_audio_dir(&old_gp).join(&flac);
        let audio = Mono::load(file(&path)?)?;
        let post_path = run
            .posts
            .join(&s.model)
            .join(id)
            .join(format!("{key}.crnn"));
        let diag = notes_dir.join(&key);
        let pruned = {
            let samples = audio.at(guitar_crnn::SAMPLE_RATE);
            let split_stem = info.stem == "guitar (solo)" || info.stem.starts_with("guitar (base");
            let mut decoder = decoder(s, split_stem)?;
            if s.keeps_rhythm_attacks() && info.stem == "guitar (base)" {
                let engine = if s.model == "electric" {
                    guitar_crnn::ELECTRIC_ENGINE_NAME
                } else {
                    guitar_crnn::ENGINE_NAME
                };
                decoder = decoder.on_rhythm_stem(engine);
            }
            let post = posteriors(&post_path, samples.len())?;
            let raw = match s.policy {
                Policy::Baseline => guitar_crnn::extract_notes(&post, &decoder.params),
                Policy::Production => decoder.extract(&post),
            };
            dump(&diag, "raw", &raw)?;
            let merged = decoder.finish_repeats(raw, &post, &samples);
            dump(&diag, "merged", &merged)?;
            let (ratio, overtone) = Engine::GuitarCrnn(post_path, decoder, "cached CRNN").pruning();
            prune_weak(merged, ratio, overtone)
        };
        dump(&diag, "pruned", &pruned)?;
        let bp = contours(
            &cache.join(format!("{key}-{}.bp1", repository::file_sha256(&path)?)),
            &audio,
        )?;
        let (notes, tech) = detect_techniques(
            &audio,
            pruned,
            Some(bp),
            true,
            &mut |_| {},
            &AtomicBool::new(false),
        )?;
        dump(&diag, "techniques", &notes)?;
        let (notes, tech) = match info.stem.as_str() {
            "guitar (base)" => {
                rhythm_power = Some(powers(&audio));
                (notes, tech)
            }
            "guitar (solo)" => {
                let rhythm = rhythm_power
                    .as_deref()
                    .ok_or("no saved rhythm for mono lead gate")?;
                let active = mono_activity(&powers(&audio), rhythm);
                eprintln!(
                    "  {key}: mono lead gate {}/{} windows (stereo power unavailable)",
                    active.iter().filter(|a| **a).count(),
                    active.len()
                );
                gate_lead_notes(notes, tech, &active)
            }
            _ => (notes, tech),
        };
        dump(&diag, "gated", &notes)?;
        let mut spec = spec(&notes, s.legacy_tuning);
        spec.name = info.name.clone();
        let q = arrange::quantize(&notes, &tech, &grid, spec.max_notes, &Default::default());
        let (frets, engine) = fret_guitar(Some(&run.fingering), &q.events, &spec, &grid);
        if fingering_net::supports(&spec) && engine != fingering_net::ENGINE_NAME {
            return Err("learned fingering failed".into());
        }
        engines.push(format!("{key}: {engine}"));
        let mut quantized = Vec::new();
        let mut fretted = Vec::new();
        for (e, f) in q.events.iter().zip(&frets) {
            let note = |pitch, amplitude| NoteEstimate {
                start: grid.tick_secs(e.tick),
                end: grid.tick_secs(e.end_tick),
                pitch,
                amplitude,
            };
            quantized.extend(e.pitches.iter().map(|&(p, a)| note(p, a)));
            fretted.extend(f.iter().map(|&(p, _, _, a)| note(p, a)));
        }
        dump(&diag, "quantized", &quantized)?;
        dump(&diag, "fretted", &fretted)?;
        *track = arrange::build_track(&spec, &q, &frets, &grid);
        info.tuning_name = spec.tuning_name;
        info.notes = fretted.len();
        eprintln!(
            "  {key}: {} gated -> {} placed; {}; {engine}",
            notes.len(),
            info.notes,
            info.tuning_name
        );
    }
    if engines.is_empty() {
        return Err("no archived guitar parts".into());
    }
    let score = arrange::build_score(&meta.title, &meta.artist, &grid, tracks);
    meta.origin = "research-replay".into();
    meta.app_version = env!("CARGO_PKG_VERSION").into();
    meta.created_unix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    meta.version = METADATA_VERSION;
    meta.tempo_bpm = bpm;
    meta.bar_audio_secs = grid.bar_starts();
    meta.separation = format!("saved mono parts from {}", meta.separation);
    meta.transcription = format!(
        "cached CRNN {}; beats: {beat_engine}; techniques: Basic Pitch contour rules; mono lead gate; fingering: {}; non-guitars retained from archived GP5",
        serde_json::to_string(s)?,
        engines.join(", ")
    );
    put(&run.repo.join(format!("{id}.gp5")), &score_to_gp5(&score)?)?;
    put(
        &run.repo.join(format!("{id}.gvtab.json")),
        &serde_json::to_vec_pretty(&meta)?,
    )?;
    Ok(())
}

#[test]
#[ignore = "local saved real-tab dev parts and posterior caches"]
fn replay_saved_tabs() -> Result<()> {
    let home = dirs::home_dir()
        .ok_or("no home directory")?
        .canonicalize()?;
    let out = home.join("gva_agents/tab-out");
    let root = dir(&out, "saved-tabs")?;
    let list = std::env::var("SAVED_TABS_LIST").unwrap_or_else(|_| "dev".into());
    let setting = std::env::var("SAVED_TABS_SETTING").unwrap_or_else(|_| "baseline".into());
    if !label(&setting) || !label(&list) || !techniques_enabled() {
        return Err("invalid selector or techniques disabled".into());
    }
    let s: Setting =
        serde_json::from_slice(&fs::read(file(&root.join(format!("{setting}.json")))?)?)?;
    decoder(&s, true)?;
    let dev = fs::read_to_string(file(&out.join("dev.tsv"))?)?;
    let allowed: Vec<_> = dev
        .lines()
        .filter_map(|l| Path::new(l.split('\t').next()?).file_stem()?.to_str())
        .collect();
    if allowed.len() != 16 {
        return Err("expected the frozen 16-song dev split".into());
    }
    let rows = fs::read_to_string(file(&root.join(format!("{list}.tsv")))?)?;
    let run_dir = dir(&dir(&root, "runs")?, &setting)?;
    let config = run_dir.join("setting.json");
    let resolved = serde_json::to_vec_pretty(&s)?;
    if config.try_exists()? && fs::read(file(&config)?)? != resolved {
        return Err("use a fresh name for changed settings".into());
    }
    put(&config, &resolved)?;
    let run = Run {
        real: home.join("gva_real"),
        posts: out.join("posts"),
        cache: dir(&root, "cache-v1")?,
        notes: dir(&run_dir, "notes")?,
        repo: dir(&run_dir, "repo")?,
        fingering: fingering_net::find_model().ok_or("missing learned fingering model")?,
    };
    let mut done = 0;
    for l in rows.lines() {
        let Some((id, name)) = l.split_once('\t').filter(|(id, _)| allowed.contains(id)) else {
            eprintln!("SKIP invalid/non-dev manifest row");
            continue;
        };
        eprintln!("BEGIN {id} {s:?}");
        match song(&run, &s, id, name) {
            Ok(()) => {
                done += 1;
                eprintln!("OK {id}");
            }
            Err(e) => eprintln!("SKIP {id}: {e}"),
        }
    }
    eprintln!("completed {done}/{} dev songs", rows.lines().count());
    if done == 0 || done != rows.lines().count() {
        return Err("incomplete replay (see SKIP lines)".into());
    }
    Ok(())
}

#[test]
fn isolated_rhythm_ablation_keeps_the_chosen_extractor() {
    let s: Setting = serde_json::from_value(serde_json::json!({
        "model": "gaps", "policy": "baseline", "keep_rhythm_attacks": true
    }))
    .unwrap();
    assert!(s.keeps_rhythm_attacks());
    assert_eq!(
        decoder(&s, true).unwrap(),
        guitar_crnn::Decoder::for_guitar(guitar_crnn::ENGINE_NAME, false)
    );
}

#[test]
fn saved_production_uses_the_decoder_for_the_archived_model() {
    for (model, engine) in [
        ("gaps", guitar_crnn::ENGINE_NAME),
        ("electric", guitar_crnn::ELECTRIC_ENGINE_NAME),
    ] {
        let mut s: Setting = serde_json::from_value(serde_json::json!({"model": model})).unwrap();
        assert_eq!(
            decoder(&s, true).unwrap(),
            guitar_crnn::Decoder::for_guitar(engine, true)
        );
        // The separator can succeed but the second model can be missing or fail.
        // A saved first-stage guitar or pan stem must keep the stock settings.
        assert_eq!(
            decoder(&s, false).unwrap(),
            guitar_crnn::Decoder::for_guitar(engine, false)
        );
        s.policy = Policy::Baseline;
        assert_eq!(
            decoder(&s, true).unwrap(),
            guitar_crnn::Decoder::for_guitar(engine, false)
        );
    }
}

#[test]
fn dual_mono_matches_stereo_activity() {
    use crate::backend::audio_file::DecodedStereo;
    let mono = |samples: &[f32]| Mono {
        samples: samples.to_vec(),
        rate: 4,
    };
    let stereo = |m: &Mono| DecodedStereo {
        left: m.samples.clone(),
        right: m.samples.clone(),
        sample_rate: m.rate,
        mono_source: true,
    };
    let l = mono(&[0., 0., 0.1, 0.1, 0.5, 0.5, 0.01]);
    let r = mono(&[0., 0., 1., 1., 1., 1., 0.]);
    let a = mono_activity(&powers(&l), &powers(&r));
    assert_eq!(a, [false, false, true, true]);
    assert_eq!(
        a,
        lead_activity(&LeadSplit {
            lead: stereo(&l),
            rhythm: stereo(&r)
        })
    );
}

#[test]
fn archived_tuning_uses_second_percentile() {
    let mut notes = vec![
        NoteEstimate {
            start: 0.,
            end: 1.,
            pitch: 40,
            amplitude: 1.
        };
        100
    ];
    for n in &mut notes[..3] {
        n.pitch = 38;
    }
    assert_eq!(spec(&notes, true).tuning.last(), Some(&38));
    assert_eq!(spec(&notes, false).tuning.last(), Some(&40));
}
