//! Replay verified inference only. Decoding, arrangement and export still run in `super::run`.
//!
//! `GVA_EVAL_EXPORT_LIST` is one absolute `app_in/Artist - Title.wav` path per line,
//! with no labels. `GVA_EVAL_EXPORT_REPO` must be a scratch directory. Set
//! `GVA_EVAL_GUITAR_MODEL=gaps|electric|both` (`both` publishes one repo per model),
//! unset `GVA_EVAL_CACHE`, and run `eval_cached_real_exports -- --ignored --nocapture`.
//! `branch-control` with `GVA_GUITAR_MODEL` set to the installed GAPS file replays
//! the branch-start extraction, repeat and tuning policies without changing weights.
//! Under `GVA_EVAL_CRNN_POSTS`, `<model-sha256>/<mono-16k-f32le-sha256>.crnn` has
//! four contiguous f32le planes (onset, offset, frame, velocity; time × 88). The
//! sibling `.json` binds the dimensions and hashes (see `Manifest`).
//! Optionally supply `GVA_EVAL_BEAT_POSTS`, `GVA_EVAL_BEAT_ARCHIVE` to replay
//! independently verified beat logits; no human reference drives inference. See
//! `docs/agents/tab.md` for the paired protocol, cache production and limitations.

use super::{
    Mono, Request, Rhythm, arrange, basic_pitch, beat_net, beats, eval_saved_tabs, fingering_net,
    guitar_crnn, repository, separation,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const MAX_METADATA: u64 = 8192;
const FRAME_BYTES: usize = 4 * 88 * size_of::<f32>();

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    model_sha256: String,
    audio_sha256: String,
    samples: usize,
    frames: usize,
    crnn_sha256: String,
    producer: String,
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn audio_sha256(audio: &[f32]) -> String {
    let mut hash = Sha256::new();
    let mut buf = [0; 8192];
    for block in audio.chunks(buf.len() / 4) {
        for (dst, sample) in buf.as_chunks_mut::<4>().0.iter_mut().zip(block) {
            *dst = sample.to_le_bytes();
        }
        hash.update(&buf[..block.len() * 4]);
    }
    hex(&hash.finalize())
}

fn cache_file(path: &Path) -> Result<File> {
    if path.canonicalize()? != path || !path.is_file() {
        return Err(format!("not a canonical regular file: {}", path.display()).into());
    }
    Ok(File::open(path)?)
}

// The producer publishes the JSON last. Neither filenames nor allocation sizes come from it.
fn verified(
    root: &Path,
    model: &Path,
    audio: &[f32],
    frames: usize,
) -> Result<(guitar_crnn::Posteriors, String)> {
    let model_sha = repository::file_sha256(model)?;
    let audio_sha = audio_sha256(audio);
    let entry = root.join(&model_sha).join(&audio_sha);
    let read = || -> Result<_> {
        let mut json = Vec::new();
        cache_file(&entry.with_extension("json"))?
            .take(MAX_METADATA + 1)
            .read_to_end(&mut json)?;
        if json.len() as u64 > MAX_METADATA {
            return Err("oversized CRNN manifest".into());
        }
        let m: Manifest = serde_json::from_slice(&json)?;
        if m.model_sha256 != model_sha
            || m.audio_sha256 != audio_sha
            || m.producer.trim().is_empty()
        {
            return Err("CRNN manifest model/audio SHA-256 mismatch or missing producer".into());
        }
        if (m.samples, m.frames) != (audio.len(), frames) {
            return Err(format!(
                "wrong CRNN shape: expected {} samples, {frames} frames; got {}, {}",
                audio.len(),
                m.samples,
                m.frames
            )
            .into());
        }
        let len = frames
            .checked_mul(FRAME_BYTES)
            .ok_or("CRNN length overflow")?;
        let mut file = cache_file(&entry.with_extension("crnn"))?;
        if file.metadata()?.len() != u64::try_from(len)? {
            return Err(format!("wrong CRNN length: expected {len} bytes").into());
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len)?;
        bytes.resize(len, 0);
        file.read_exact(&mut bytes)?;
        if file.read(&mut [0])? != 0 || hex(&Sha256::digest(&bytes)) != m.crnn_sha256 {
            return Err("CRNN payload SHA-256 or length mismatch".into());
        }
        Ok(eval_saved_tabs::decode_posteriors(&bytes, frames))
    };
    let post = read().map_err(|e| format!("cache entry {}: {e}", entry.display()))?;
    Ok((post, model_sha))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BeatPosts {
    source_sha256: String,
    audio_sha256: String,
    front_sha256: String,
    net_sha256: String,
    beat: Vec<f32>,
    downbeat: Vec<f32>,
}

// Only absence is a miss. A symlink (even dangling), malformed file or read error is not.
fn optional_bytes(path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(m) if !m.is_file() || m.len() > limit => {
            return Err(format!("non-regular or oversized file: {}", path.display()).into());
        }
        Ok(_) => (),
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(format!("oversized file: {}", path.display()).into());
    }
    Ok(Some(bytes))
}

// Select the same whole bars as the app, not bars derived from either guitar decoder's notes.
fn anchor_check(r: &Rhythm, bars: &[f64]) -> (bool, String) {
    let (times, bar_beats) = beats::bar_grid(
        &r.beats,
        &r.downbeats,
        bars[0] + 0.001,
        bars[bars.len() - 1] - 0.001,
        r.bpm,
    );
    let actual = arrange::BeatGrid { times, bar_beats }.bar_starts();
    let error = actual
        .iter()
        .zip(bars)
        .map(|(a, b)| (a - b).abs())
        .fold(0., f64::max);
    (
        actual.len() == bars.len() && error <= 0.001,
        format!(
            "anchors={}/{}; anchor_max_error_ms={:.6}",
            actual.len(),
            bars.len(),
            error * 1000.
        ),
    )
}

fn cached_beat(
    posts: &Path,
    sha: &str,
    mix: &Mono,
    alias: &Path,
) -> Result<(Option<Rhythm>, String)> {
    let archive = env_path("GVA_EVAL_BEAT_ARCHIVE")?;
    if archive.file_name() != Some("app_head".as_ref()) {
        return Err("GVA_EVAL_BEAT_ARCHIVE must name the app_head directory".into());
    }
    let entry = posts.join(format!("{sha}.json"));
    let Some(bytes) = optional_bytes(&entry, 16 << 20)? else {
        return Ok((None, format!("missing {}", entry.display())));
    };
    let p: BeatPosts = serde_json::from_slice(&bytes)?;
    let audio = mix.at(beat_net::SAMPLE_RATE);
    let models = beat_net::find_models().ok_or("missing installed Beat This! models")?;
    if p.source_sha256 != sha
        || p.audio_sha256 != audio_sha256(&audio)
        || p.front_sha256 != repository::file_sha256(&models.front)?
        || p.net_sha256 != repository::file_sha256(&models.net)?
    {
        return Err(format!(
            "{}: beat source/audio/front/net SHA-256 mismatch",
            entry.display()
        )
        .into());
    }
    // Centered STFT, hop 441 at 22,050 Hz; beat_net::logmel pads short clips to 2048 samples.
    let frames = audio.len().max(2048) / 441 + 1;
    if audio.is_empty()
        || !audio.iter().all(|v| v.is_finite())
        || p.beat.len() != frames
        || p.downbeat.len() != frames
        || !p.beat.iter().chain(&p.downbeat).all(|v| v.is_finite())
    {
        return Err(format!(
            "{}: invalid beat values or shape (expected {frames} per head)",
            entry.display()
        )
        .into());
    }
    let sidecar =
        repository::sidecar_path(&archive.join(alias.file_name().ok_or("missing WAV alias")?));
    let Some(meta) = optional_bytes(&sidecar, 1 << 20)? else {
        return Ok((None, format!("missing {}", sidecar.display())));
    };
    let meta: repository::TabMetadata = serde_json::from_slice(&meta)?;
    if meta.origin != "transcription"
        || meta.source.sha256 != sha
        || !meta
            .transcription
            .split("; ")
            .any(|s| s.strip_prefix("beats: ") == Some(models.name))
    {
        return Err(format!(
            "{}: archive origin/source/beat engine mismatch",
            sidecar.display()
        )
        .into());
    }
    let bars = &meta.bar_audio_secs;
    // The edge bars may extend outside the WAV; don't feed unbounded times to bar_grid.
    if bars.len() < 2
        || !bars.windows(2).all(|w| w[0] < w[1])
        || !bars
            .iter()
            .all(|b| (-60.0..=mix.duration() + 60.0).contains(b))
    {
        return Err(format!("{}: invalid archive anchors", sidecar.display()).into());
    }
    let track = beat_net::track_from_activations(&beat_net::Activations {
        beat: p.beat,
        downbeat: p.downbeat,
    });
    if track.beats.len() < 8 {
        // Same neural-track acceptance gate as native track_rhythm.
        return Ok((None, format!("only {} decoded beats", track.beats.len())));
    }
    let rhythm = Rhythm {
        bpm: track.bpm().unwrap_or(120.0),
        beats: track.beats,
        downbeats: track.downbeats,
        engine: models
            .name
            .strip_suffix(" (tract)")
            .ok_or("unexpected beat model name")?,
    };
    let (matches, anchors) = anchor_check(&rhythm, bars);
    let evidence = format!(
        "archive={}; {anchors}; audio_sha256={}; front_sha256={}; net_sha256={}; posts_sha256={}",
        sidecar.display(),
        p.audio_sha256,
        p.front_sha256,
        p.net_sha256,
        hex(&Sha256::digest(&bytes))
    );
    if matches {
        Ok((Some(rhythm), evidence))
    } else {
        Ok((None, format!("archived anchor mismatch: {evidence}")))
    }
}

// A paired run gets the same WAV and separator on both requests. Cache only
// model-independent data from the first, consume it on the second, then drop it.
// This avoids a second Beat This! and Basic Pitch run without caching a guitar
// note, lead decision, tuning, quantization or fret across different decoders.
#[derive(Default)]
struct Pair {
    beat: Option<(String, Rhythm, Option<String>)>,
    bp: HashMap<String, basic_pitch::Posteriors>,
    second: bool,
}
thread_local! { static PAIR: RefCell<Option<Pair>> = const { RefCell::new(None) }; }

pub(super) fn rhythm(
    source_sha: &str,
    mix: &Mono,
    alias: &Path,
    run: impl FnOnce() -> std::result::Result<Rhythm, String>,
) -> std::result::Result<Rhythm, String> {
    let hit = PAIR.with_borrow_mut(|p| p.as_mut().and_then(|p| p.beat.take()));
    let (result, note) = if let Some((sha, r, note)) = hit {
        if sha != source_sha {
            return Err("paired rhythm requested for a different recording".into());
        }
        (r, note)
    } else {
        // READS is set only around this evaluator's request; no other benchmark sees the switch.
        let (r, note) = if READS.with_borrow(|r| r.is_some())
            && env::var_os("GVA_EVAL_BEAT_POSTS").is_some()
        {
            let posts = env_path("GVA_EVAL_BEAT_POSTS").map_err(|e| e.to_string())?;
            match cached_beat(&posts, source_sha, mix, alias)
                .map_err(|e| format!("GVA_EVAL_BEAT_POSTS: {e}"))?
            {
                (Some(r), proof) => (
                    r,
                    Some(format!("beat logits: verified ONNX CPU cache; {proof}")),
                ),
                (None, why) => {
                    eprintln!("  {}: using NATIVE track_rhythm: {why}", alias.display());
                    let r = run()?;
                    let note = format!("beat source: native {}; cache skipped: {why}", r.engine);
                    (r, Some(note))
                }
            }
        } else {
            (run()?, None)
        };
        PAIR.with_borrow_mut(|p| {
            if let Some(p) = p.as_mut().filter(|p| !p.second) {
                p.beat = Some((source_sha.to_string(), r.clone(), note.clone()));
            }
        });
        (r, note)
    };
    if let Some(note) = note {
        eprintln!("  {}: {note}", alias.display());
        READS.with_borrow_mut(|reads| reads.as_mut().unwrap().beat = Some(note));
    }
    Ok(result)
}

pub(super) fn basic_pitch(
    audio: &[f32],
    run: impl FnOnce() -> std::result::Result<basic_pitch::Posteriors, String>,
) -> std::result::Result<basic_pitch::Posteriors, String> {
    if !PAIR.with_borrow(|p| p.is_some()) {
        return run();
    }
    let key = audio_sha256(audio);
    if let Some(hit) = PAIR.with_borrow_mut(|p| p.as_mut()?.bp.remove(&key)) {
        return Ok(hit);
    }
    let result = run()?;
    PAIR.with_borrow_mut(|p| {
        if let Some(p) = p.as_mut().filter(|p| !p.second) {
            p.bp.insert(key, result.clone());
        }
    });
    Ok(result)
}

// `run` requests posteriors on its calling thread. Keep evidence only for an active export.
#[derive(Default)]
struct Reads {
    crnn: Vec<String>,
    beat: Option<String>,
    stock: bool,
}
thread_local! { static READS: RefCell<Option<Reads>> = const { RefCell::new(None) }; }

/// Only an active, hash-checked branch-start control uses the old tuning rule.
/// A normal test or a user-selected custom model does not change the tuning rule.
pub(super) fn stock_control() -> bool {
    READS.with_borrow(|reads| reads.as_ref().is_some_and(|r| r.stock))
}

pub(super) fn load(
    root: &Path,
    model: &Path,
    audio: &[f32],
    frames: usize,
) -> std::result::Result<guitar_crnn::Posteriors, String> {
    let (post, model_sha) = verified(root, model, audio, frames)
        .map_err(|e| format!("GVA_EVAL_CRNN_POSTS ({}): {e}", model.display()))?;
    READS.with_borrow_mut(|reads| {
        if let Some(reads) = reads {
            reads.crnn.push(model_sha);
        }
    });
    Ok(post)
}

fn env_path(key: &str) -> Result<PathBuf> {
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| format!("set {key}").into())
}

struct Engines {
    choice: guitar_crnn::GuitarModel,
    label: String,
    engine: &'static str,
    sha: String,
    separation: String,
}

impl Engines {
    fn required(label: &str) -> Result<Self> {
        use guitar_crnn::GuitarModel;
        let (choice, engine) = match label {
            "gaps" => (GuitarModel::Gaps, guitar_crnn::ENGINE_NAME),
            "electric" => (GuitarModel::Electric, guitar_crnn::ELECTRIC_ENGINE_NAME),
            // A custom path is decoded using the original thresholds and repeat merger.
            // Bind it to the actual installed GAPS bytes before allowing the control.
            "branch-control" => (GuitarModel::Gaps, guitar_crnn::CUSTOM_ENGINE_NAME),
            _ => return Err("expected gaps, electric, both, or branch-control".into()),
        };
        let sha = match super::guitar_engine(choice, true) {
            super::Engine::GuitarCrnn(path, _, actual) if actual == engine => {
                repository::file_sha256(&path)?
            }
            other => {
                return Err(format!(
                    "required {engine}, resolved {} (missing model or override)",
                    other.name()
                )
                .into());
            }
        };
        if label == "branch-control" {
            let installed = guitar_crnn::models_dir()
                .ok_or("no models directory")?
                .join(guitar_crnn::MODEL_FILE);
            if repository::file_sha256(&installed)? != sha {
                return Err(
                    "branch control requires GVA_GUITAR_MODEL to be the installed GAPS weights"
                        .into(),
                );
            }
        }
        let separator = separation::find_separator().ok_or("missing source separator")?;
        let lead = separation::find_lead_rhythm().ok_or("missing or disabled lead/rhythm model")?;
        fingering_net::find_model().ok_or("missing learned fingering model")?;
        super::beat_net::find_models().ok_or("missing Beat This! model")?;
        if !super::split_enabled() || !super::techniques_enabled() {
            return Err("guitar splitting and techniques must be enabled".into());
        }
        Ok(Self {
            choice,
            label: label.into(),
            engine,
            sha,
            separation: format!("{} + {}", separator.name(), lead.name()),
        })
    }
}

fn export(alias: &Path, stage: &Path, repo: &Path, engines: &Engines) -> Result<()> {
    if !alias.is_absolute()
        || alias.parent().and_then(Path::file_name) != Some("app_in".as_ref())
        || !alias
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
        || !alias.is_file()
    {
        return Err("expected an absolute app_in WAV alias".into());
    }
    // Don't resolve the symlink: the CLI gets the display names from the input alias.
    let (artist, title) = super::guess_artist_title(alias);
    if artist.is_empty() || title.is_empty() {
        return Err("expected Artist - Title.wav".into());
    }
    let request = Request {
        audio_path: alias.into(),
        artist,
        title,
        separate: true,
        guitar_model: engines.choice,
        fingering: fingering_net::Fingering::Learned,
        tone: false,
        guitar_colour: None,
        guitar: true,
        bass: true,
        drums: false,
        others: false,
        output_dir: stage.into(),
        spotify_track_id: None,
        youtube_video_id: None,
    };
    READS.set(Some(Reads {
        stock: engines.label == "branch-control",
        ..Default::default()
    }));
    let mut last_stage = None;
    let started = std::time::Instant::now();
    let result = super::run(
        &request,
        &mut |p| {
            if last_stage != Some(p.stage) {
                eprintln!(
                    "  {} {:?} {:.1}s",
                    engines.label,
                    p.stage,
                    started.elapsed().as_secs_f64()
                );
                last_stage = Some(p.stage);
            }
        },
        &AtomicBool::new(false),
    );
    let Reads {
        crnn: reads, beat, ..
    } = READS.take().unwrap();
    let out = result?;
    if beat.is_none() && env::var_os("GVA_EVAL_BEAT_POSTS").is_some() {
        return Err("missing per-request beat provenance".into());
    }
    let mut meta = out.metadata;
    if reads.is_empty()
        || reads.iter().any(|sha| sha != &engines.sha)
        || meta.separation != engines.separation
    {
        return Err(format!(
            "expected {} and verified {} inference; got {:?}, {} cache reads",
            engines.separation,
            engines.label,
            meta.separation,
            reads.len()
        )
        .into());
    }
    let suffix = meta
        .transcription
        .strip_prefix(engines.engine)
        .ok_or("wrong exported guitar engine")?;
    if meta
        .tracks
        .iter()
        .zip(&out.score.tracks)
        .any(|(info, t)| info.stem.starts_with("guitar") && t.tuning.len() == 6)
        && !suffix.ends_with(&format!("; fingering: {}", fingering_net::ENGINE_NAME))
    {
        return Err("learned fingering fell back on a supported tuning".into());
    }
    meta.transcription = format!(
        "guitar CRNN ({}, cached inference; model_sha256={}; {} verified posterior reads){suffix}",
        engines.label,
        engines.sha,
        reads.len()
    );
    if let Some(beat) = beat {
        meta.transcription.push_str("; ");
        meta.transcription.push_str(&beat);
    }
    meta.origin = "research-replay".into();
    let gp = out.tab_path;
    let tracks = repository::track_audio_dir(&gp);
    // Production logs FLAC write errors instead of propagating them. Don't publish a partial export.
    for (i, info) in meta.tracks.iter().enumerate() {
        let name = format!("track{}.flac", i + 1);
        if info.audio.as_deref() != Some(name.as_str())
            || fs::metadata(tracks.join(name))?.len() == 0
        {
            return Err(format!("missing separated audio for track {}", i + 1).into());
        }
    }
    repository::save_metadata(&gp, &meta)?;
    let sidecar = repository::sidecar_path(&gp);
    let parts = [&tracks, &gp, &sidecar]; // publish the verified sidecar last
    for part in parts {
        let dest = repo.join(part.file_name().ok_or("invalid export filename")?);
        match fs::symlink_metadata(&dest) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
            Ok(_) => {
                return Err(format!(
                    "{} already exists; resume with remaining aliases only",
                    dest.display()
                )
                .into());
            }
        }
    }
    for part in parts {
        fs::rename(part, repo.join(part.file_name().unwrap()))?;
    }
    Ok(())
}

#[test]
#[ignore = "requires app_in WAV aliases, installed models, and verified CRNN posteriors"]
fn eval_cached_real_exports() -> Result<()> {
    if env::var_os("GVA_EVAL_CACHE").is_some() {
        return Err("unset GVA_EVAL_CACHE: cached notes bypass inference".into());
    }
    let root = env_path("GVA_EVAL_CRNN_POSTS")?;
    if !root.is_dir() || root.canonicalize()? != root {
        return Err("expected a canonical CRNN cache directory".into());
    }
    let list = BufReader::new(File::open(env_path("GVA_EVAL_EXPORT_LIST")?)?);
    let repo = env_path("GVA_EVAL_EXPORT_REPO")?;
    if !repo.is_absolute() {
        return Err("expected an absolute scratch export repository".into());
    }
    fs::create_dir_all(&repo)?;
    let repo = repo.canonicalize()?;
    if repository::default_repository_dir()
        .and_then(|p| p.canonicalize().ok())
        .as_ref()
        == Some(&repo)
    {
        return Err("use a scratch repository, not the app repository".into());
    }
    let models = env::var("GVA_EVAL_GUITAR_MODEL")?;
    let paired = models == "both";
    let mut runs = Vec::new();
    for label in if paired {
        vec!["gaps", "electric"]
    } else {
        vec![models.as_str()]
    } {
        let engines = Engines::required(label)?;
        let dest = if paired {
            repo.join(label)
        } else {
            repo.clone()
        };
        fs::create_dir_all(&dest)?;
        runs.push((dest, engines));
    }
    let stage = repo.join(format!(".cached-export-{}", std::process::id()));
    fs::create_dir(&stage)?;
    let result = (|| -> Result<()> {
        let mut count = 0;
        for row in list.lines() {
            let row = row?;
            if row.is_empty() {
                continue;
            }
            if row.contains('\t') {
                return Err("expected one WAV path per line, not a labelled TSV".into());
            }
            PAIR.set(paired.then(Pair::default));
            for (i, (dest, engines)) in runs.iter().enumerate() {
                if i == 1 {
                    PAIR.with_borrow_mut(|p| p.as_mut().unwrap().second = true);
                }
                export(Path::new(&row), &stage, dest, engines)
                    .map_err(|e| format!("{row}: {e}"))?;
            }
            PAIR.take();
            count += 1;
            eprintln!("exported {count}: {row}");
        }
        if count == 0 {
            return Err("empty export list".into());
        }
        Ok(())
    })();
    PAIR.take();
    fs::remove_dir_all(stage)?;
    result
}

#[test]
fn beat_cache_requires_every_archived_anchor() {
    let rhythm = Rhythm {
        beats: (0..=12).map(|i| i as f64 * 0.5).collect(),
        downbeats: vec![0, 4, 8, 12],
        bpm: 120.0,
        engine: "synthetic",
    };
    assert!(anchor_check(&rhythm, &[0., 2.0005, 4., 6.]).0);
    let (ok, detail) = anchor_check(&rhythm, &[0., 2.002, 4., 6.]);
    assert!(!ok && detail.contains("anchor_max_error_ms=2.000000"));
    // An identical prefix is not enough when the archived closing anchor is missing.
    let (ok, detail) = anchor_check(&rhythm, &[0., 2., 4.]);
    assert!(!ok && detail.contains("anchors=4/3; anchor_max_error_ms=0.000000"));
}

#[test]
fn branch_control_is_scoped_to_its_export() {
    assert!(!stock_control());
    READS.set(Some(Reads {
        stock: true,
        ..Default::default()
    }));
    assert!(stock_control());
    READS.take();
    assert!(!stock_control());
}

#[test]
fn paired_replay_reuses_only_identical_waveforms() -> Result<()> {
    PAIR.set(Some(Pair::default()));
    let got = basic_pitch(&[0.3], || {
        Ok(basic_pitch::Posteriors {
            times: vec![0.2],
            ..Default::default()
        })
    })?;
    assert_eq!(got.times, [0.2]);
    PAIR.with_borrow_mut(|p| p.as_mut().unwrap().second = true);
    assert!(basic_pitch(&[0.4], || Err("different samples".into())).is_err());
    assert_eq!(
        basic_pitch(&[0.3], || panic!("recomputed identical input"))?.times,
        [0.2]
    );
    assert!(PAIR.take().unwrap().bp.is_empty());
    Ok(())
}

#[test]
fn rejects_unbound_or_misshapen_posteriors() -> Result<()> {
    let dir = env::temp_dir().canonicalize()?.join(format!(
        "gva_verified_posts_{}_{}",
        std::process::id(),
        super::SystemTime::now()
            .duration_since(super::UNIX_EPOCH)?
            .as_nanos()
    ));
    fs::create_dir(&dir)?;
    let result = (|| -> Result<()> {
        let model = dir.join("test.onnx");
        fs::write(&model, b"abc")?;
        let model_sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let audio = [1.0, -0.0];
        let audio_sha = hex(&Sha256::digest([0, 0, 128, 63, 0, 0, 0, 128]));
        let parent = dir.join(model_sha);
        fs::create_dir(&parent)?;
        let entry = parent.join(&audio_sha);
        let payload: Vec<u8> = (0..4 * 2 * 88)
            .flat_map(|i| (i as f32).to_le_bytes())
            .collect();
        let crnn = entry.with_extension("crnn");
        let json = entry.with_extension("json");
        fs::write(&crnn, &payload)?;
        let read = || verified(&dir, &model, &audio, 2);
        assert!(read().is_err()); // no commit marker
        let good = serde_json::json!({"model_sha256": model_sha, "audio_sha256": audio_sha, "samples": 2, "frames": 2, "crnn_sha256": hex(&Sha256::digest(&payload)), "producer": "synthetic"});
        fs::write(&json, serde_json::to_vec(&good)?)?;
        let (post, _) = read()?;
        assert_eq!(
            [
                post.onset[0][0],
                post.offset[0][0],
                post.frame[0][0],
                post.velocity[1][87]
            ],
            [0., 176., 352., 703.]
        );
        // Well-formed but unrelated SHA-256 values must not pass a syntax-only check.
        let wrong_sha = "0".repeat(64);
        for (field, value) in [
            ("model_sha256", wrong_sha.clone().into()),
            ("audio_sha256", wrong_sha.clone().into()),
            ("crnn_sha256", wrong_sha.into()),
            ("samples", 3.into()),
            ("frames", 1.into()),
        ] {
            let mut bad = good.clone();
            bad[field] = value;
            fs::write(&json, serde_json::to_vec(&bad)?)?;
            assert!(read().is_err(), "accepted bad {field}");
        }
        fs::write(&json, serde_json::to_vec(&good)?)?;
        fs::write(&crnn, &payload[4..])?;
        assert!(read().is_err());
        fs::write(&json, vec![b' '; MAX_METADATA as usize + 1])?;
        assert!(read().unwrap_err().to_string().contains("oversized"));
        Ok(())
    })();
    fs::remove_dir_all(dir)?;
    result
}
