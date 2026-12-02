//! Downstream companion to `scripts/train/score_voice.py`. Uses the app's
//! actual vocal note extractor and pre-arrangement gates, not a Python
//! approximation. Reference notes are *also* Basic Pitch: F50 measures the
//! cost of separation, not accuracy against a human vocal transcription.
//!
//! GVA_VOICE_DATA=prepared GVA_VOICE_RUNS=runs GVA_VOICE_SONGS=prepared/dev.txt
//! GVA_VOICE_ROWS=aufr_sw,anv_sw GVA_VOICE_REPORT=dev-tracks.json
//! cargo test --release --workspace --exclude guitar_android eval_voice_tracks -- --ignored
//! Optional GVA_EVAL_CACHE as in `transcribe/eval.rs`. Model estimates may
//! be their lossless float32 mids: no stereo scores are computed on them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde::Deserialize;
use serde_json::json;

use super::{MIN_NOTES, OtherStem, energy_share, monophonic};
use crate::backend::audio_file::{DecodedStereo, decode_file_stereo};
use crate::transcribe::{
    Engine, MIN_BACKING_SHARE, Mono, NoteEstimate, SAME_PART_F1, Stage, agreement, agreement_at,
    mid, transcribe_stem,
};

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|&x| f64::from(x).powi(2)).sum()
}

fn stereo_energy(s: &DecodedStereo) -> f64 {
    energy(&s.left) + energy(&s.right)
}

fn vocal_notes(s: &Mono) -> Vec<NoteEstimate> {
    // An exactly silent reference has no sung notes.
    if s.samples.iter().all(|&x| x == 0.0) {
        return Vec::new();
    }
    let engine = Engine::BasicPitch(OtherStem::Vocals.note_params());
    let (notes, _) = transcribe_stem(
        s,
        &engine,
        Stage::Others,
        true,
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("vocal transcription failed");
    monophonic(notes)
}

fn note_f50(reference: &[NoteEstimate], estimate: &[NoteEstimate]) -> Option<f64> {
    (!reference.is_empty()).then(|| agreement_at(reference, estimate, 0.0))
}

/// The app's decision: the vocal stem is an instrument of the song
/// (`presence`), the backing half holds `MIN_BACKING_SHARE`, both have
/// notes and they don't sing the same line.
fn keep_two(present: bool, back_share: f64, lead_n: usize, back_n: usize, same: f64) -> bool {
    present
        && back_share >= MIN_BACKING_SHARE
        && lead_n >= MIN_NOTES
        && back_n >= MIN_NOTES
        && same < SAME_PART_F1
}

fn checked_audio(path: &Path, frames: usize) -> Mono {
    let a = Mono::load(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert_eq!(
        (a.rate, a.samples.len()),
        (44_100, frames),
        "{}",
        path.display()
    );
    assert!(
        a.samples.iter().all(|v| v.is_finite()),
        "{}",
        path.display()
    );
    a
}

fn read_ids(text: &str, separator: impl FnMut(char) -> bool) -> Vec<&str> {
    let ids: Vec<_> = text.split(separator).filter(|s| !s.is_empty()).collect();
    assert!(!ids.is_empty() && ids.iter().copied().collect::<HashSet<_>>().len() == ids.len());
    assert!(ids.iter().all(|s| {
        s.starts_with(|c: char| c.is_ascii_alphanumeric())
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
    }));
    ids
}

#[derive(Deserialize)]
struct Window {
    split_eligible: bool,
    frames: usize,
}

#[derive(Deserialize)]
struct Settings {
    target: String,
}

#[test]
#[ignore = "requires prepare_voice.py windows and bench_voice.py estimates"]
fn eval_voice_tracks() {
    let var = |k| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
    let data = PathBuf::from(var("GVA_VOICE_DATA"));
    let runs = PathBuf::from(var("GVA_VOICE_RUNS"));
    let report = PathBuf::from(var("GVA_VOICE_REPORT"));
    let list = std::fs::read_to_string(var("GVA_VOICE_SONGS")).unwrap();
    let songs = read_ids(&list, char::is_whitespace);
    let names = var("GVA_VOICE_ROWS");
    let mut rows = Vec::new();
    for name in read_ids(&names, |c| c == ',') {
        let info: Settings =
            serde_json::from_slice(&std::fs::read(runs.join(name).join("settings.json")).unwrap())
                .unwrap();
        assert!(matches!(info.target.as_str(), "lead" | "vocals"));
        rows.push((name, info.target));
    }
    let mut scores = Vec::new();
    for song in &songs {
        let meta = data.join("meta").join(format!("{song}.json"));
        let w: Window = serde_json::from_slice(&std::fs::read(meta).unwrap()).unwrap();
        assert!(w.frames > 0);
        let reference = |role| data.join("audio").join(format!("{song}__{role}.flac"));
        let mix = checked_audio(&reference("mix"), w.frames);
        // Stereo energies define the label. A centre cancellation must not
        // turn actual annotated backing singers into a negative example.
        let reference_role = |role| {
            let s = decode_file_stereo(&reference(role)).unwrap();
            assert!(
                !s.mono_source
                    && s.left.len() == w.frames
                    && s.right.len() == w.frames
                    && s.sample_rate == 44_100
            );
            (stereo_energy(&s), mid(&s))
        };
        let need_split = w.split_eligible && rows.iter().any(|(_, target)| target == "lead");
        let truth = need_split
            .then(|| {
                let (el, lead) = reference_role("lead");
                let (eb, back) = reference_role("backing");
                (el + eb > 0.0).then(|| {
                    let has_back = eb / (el + eb) >= 0.10;
                    (
                        has_back,
                        vocal_notes(&lead),
                        if has_back {
                            vocal_notes(&back)
                        } else {
                            Vec::new()
                        },
                    )
                })
            })
            .flatten();
        let all = rows
            .iter()
            .any(|(_, target)| target == "vocals")
            .then(|| vocal_notes(&checked_audio(&reference("vocals"), w.frames)));
        for (row, target) in &rows {
            let estimate = |role| {
                checked_audio(
                    &runs.join(row).join(format!("{song}__{role}.wav")),
                    w.frames,
                )
            };
            let item = if target == "vocals" {
                let v = estimate("vocals");
                let notes = vocal_notes(&v);
                json!({"song": song, "row": row, "vocals_f50": note_f50(all.as_ref().unwrap(), &notes)})
            } else {
                let lead = estimate("lead");
                let back = estimate("backing");
                if let Some((has_back, rl, rb)) = &truth {
                    let (el, eb) = (energy(&lead.samples), energy(&back.samples));
                    let share = eb / (el + eb).max(1e-12);
                    // Residual rows reconstruct their total up to float32
                    // addition; for native heads this is their estimated sum.
                    let total: Vec<_> = lead
                        .samples
                        .iter()
                        .zip(&back.samples)
                        .map(|(l, b)| l + b)
                        .collect();
                    let mix_share = energy_share(&total, &mix.samples);
                    let total = crate::transcribe::Mono { samples: total, rate: lead.rate };
                    let present = crate::transcribe::stem_present("vocals", &total, &mix);
                    let (nl, nb) = (vocal_notes(&lead), vocal_notes(&back));
                    let same = agreement(&nl, &nb).max(agreement(&nb, &nl));
                    json!({"song":song, "row":row, "has_backing":has_back,
                        "gate":share >= MIN_BACKING_SHARE, "two_tracks":keep_two(present, share, nl.len(), nb.len(), same),
                        "mix_share":mix_share, "backing_share":share, "agreement":same,
                        "lead_notes":nl.len(), "backing_notes":nb.len(), "lead_f50":note_f50(rl, &nl),
                        "backing_f50":note_f50(rb, &nb)})
                } else {
                    json!({"song":song, "row":row, "excluded":"ambiguous or silent role reference"})
                }
            };
            scores.push(item);
        }
        println!("voice tracks: {song} done");
    }
    let result = json!({"songs":songs, "rows":rows, "scores":scores});
    let part = report.with_extension("json.part");
    std::fs::write(&part, serde_json::to_vec_pretty(&result).unwrap()).unwrap();
    std::fs::rename(part, report).unwrap();
}

#[test]
fn track_check_requires_two_distinct_singable_parts() {
    assert!(keep_two(true, 0.06, 20, 20, 0.49));
    assert!(!keep_two(false, 0.3, 80, 80, 0.0));
    assert!(!keep_two(true, 0.059, 80, 80, 0.0));
    assert!(!keep_two(true, 0.4, 19, 20, 0.0));
    assert!(!keep_two(true, 0.4, 20, 19, 0.0));
    assert!(!keep_two(true, 0.4, 20, 20, 0.5));
}
