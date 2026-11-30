//! Replay only CRNN inference. Separation, decoding, arrangement and export all run in `super::run`.

use super::{Request, eval_saved_tabs, fingering_net, guitar_crnn, repository, separation};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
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
        for (dst, sample) in buf.chunks_exact_mut(4).zip(block) {
            dst.copy_from_slice(&sample.to_le_bytes());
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

// `run` requests posteriors on its calling thread. Keep evidence only for an active export.
thread_local! { static READS: RefCell<Option<Vec<String>>> = const { RefCell::new(None) }; }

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
            reads.push(model_sha);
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
    fn required() -> Result<Self> {
        use guitar_crnn::GuitarModel;
        let label = env::var("GVA_EVAL_GUITAR_MODEL")?;
        let (choice, engine) = match label.as_str() {
            "gaps" => (GuitarModel::Gaps, guitar_crnn::ENGINE_NAME),
            "electric" => (GuitarModel::Electric, guitar_crnn::ELECTRIC_ENGINE_NAME),
            _ => return Err("GVA_EVAL_GUITAR_MODEL must be gaps or electric".into()),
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
        let separator = separation::find_separator().ok_or("missing source separator")?;
        let lead = separation::find_lead_rhythm().ok_or("missing or disabled lead/rhythm model")?;
        fingering_net::find_model().ok_or("missing learned fingering model")?;
        super::beat_net::find_models().ok_or("missing Beat This! model")?;
        if !super::split_enabled() || !super::techniques_enabled() {
            return Err("guitar splitting and techniques must be enabled".into());
        }
        Ok(Self {
            choice,
            label,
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
        others: false,
        output_dir: stage.into(),
        spotify_track_id: None,
        youtube_video_id: None,
    };
    READS.set(Some(Vec::new()));
    let result = super::run(&request, &mut |_| {}, &AtomicBool::new(false));
    let reads = READS.take().unwrap();
    let out = result?;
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
    let engines = Engines::required()?;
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
            export(Path::new(&row), &stage, &repo, &engines).map_err(|e| format!("{row}: {e}"))?;
            count += 1;
            eprintln!("exported {count}: {row}");
        }
        if count == 0 {
            return Err("empty export list".into());
        }
        Ok(())
    })();
    fs::remove_dir_all(stage)?;
    result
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
