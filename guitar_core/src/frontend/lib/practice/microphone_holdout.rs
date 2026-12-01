//! Optional, small check on real mic playing. Do not fit on GuitarSet 03–05.
//! No audio or annotations are written. Labels are not sample-accurate pick times.

use std::path::Path;

use super::{NoteKey, PracticeSession, RATE, offline, timing_observation};
use crate::backend::audio_file;
use serde_json::Value;

#[derive(Default)]
struct Scorecard {
    tp: usize,
    fp: usize,
    missed: usize,
    tn: usize,
    errors: Vec<f64>,
}

fn one_clip(root: &Path, player: &str, total: &mut Scorecard) {
    let mut files: Vec<_> = std::fs::read_dir(root.join("annotation"))
        .unwrap()
        .flatten()
        .map(|d| d.path())
        .filter(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.starts_with(player) && s.ends_with("_solo.jams"))
        })
        .collect();
    files.sort();
    let path = files.first().expect("held-out GuitarSet solo in annotation/");
    let id = path.file_stem().unwrap().to_str().unwrap();
    let jams: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mut notes = Vec::new();
    for ann in jams["annotations"].as_array().unwrap() {
        if ann["namespace"] != "note_midi" {
            continue;
        }
        for n in ann["data"].as_array().unwrap() {
            notes.push((
                n["time"].as_f64().unwrap(),
                n["duration"].as_f64().unwrap(),
                n["value"].as_f64().unwrap().round() as u8,
            ));
        }
    }
    notes.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Natural attacks in the fixed window, plus repeat prompts for long
    // uninterrupted holds (there is deliberately no new attack there).
    let mut slots = Vec::new();
    for &(start, len, pitch) in &notes {
        if !(2.0..12.0).contains(&start) {
            continue;
        }
        slots.push((start, pitch, true));
        let mid = start + len / 2.0;
        if len >= 0.45 && mid < 12.0 && notes.iter().all(|(on, _, _)| (on - mid).abs() > 0.12) {
            slots.push((mid, pitch, false));
        }
    }
    slots.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Strum neighbors within 25 ms are one chord. Compare each measured
    // offset with its own annotated onset, not with the chord's first note.
    let mut beats = Vec::<super::super::ExpectedBeat>::new();
    let mut truth = Vec::new();
    for (secs, pitch, played) in slots {
        if beats.last().is_none_or(|b| secs - b.secs > 0.025) {
            beats.push(super::super::ExpectedBeat {
                secs,
                notes: Vec::new(),
            });
        }
        let idx = beats.len() - 1;
        let beat = &mut beats[idx];
        let key = NoteKey {
            bar: 0,
            voice: 0,
            beat: idx as u16,
            note: beat.notes.len() as u8,
        };
        beat.notes.push((key, pitch));
        truth.push((key, played, (secs - beat.secs) * 1000.0));
    }
    let mut session = PracticeSession::new(beats, f64::from(RATE), Default::default());
    let mic = audio_file::decode_file(&root.join("audio").join(format!("{id}_mic.wav"))).expect("GuitarSet mic WAV");
    let raw: Vec<_> = (0..RATE * 25 / 2)
        .map(|i| mic.sample_at(f64::from(i) / f64::from(RATE)))
        .collect();
    let audio = offline::render(vec![], &raw);
    let mut fed = 0;
    for chunk in audio.chunks(800) {
        fed += chunk.len();
        session.feed(chunk, fed as f64 / f64::from(RATE), true);
    }
    let observed = timing_observation(&session);
    let mut clip = Scorecard::default();
    for (key, played, wanted_ms) in truth {
        let hit = session.marks()[&key];
        match (played, hit) {
            (true, true) => {
                clip.tp += 1;
                if let Some(map) = observed {
                    total.errors.push(f64::from(map[&key]) - wanted_ms);
                }
            }
            (true, false) => clip.missed += 1,
            (false, true) => clip.fp += 1,
            (false, false) => clip.tn += 1,
        }
    }
    println!(
        "  {id}: TP={} FP={} FN={} TN={}",
        clip.tp, clip.fp, clip.missed, clip.tn
    );
    total.tp += clip.tp;
    total.fp += clip.fp;
    total.missed += clip.missed;
    total.tn += clip.tn;
}

#[test]
#[ignore = "read-only GuitarSet mic/annotation sanity check; set GVA_PRACTICE_GUITARSET"]
fn practice_timing_holdout_microphone() {
    let Some(root) = std::env::var_os("GVA_PRACTICE_GUITARSET") else {
        println!("No GVA_PRACTICE_GUITARSET; microphone check not measured.");
        return;
    };
    let mut s = Scorecard::default();
    for player in ["03_", "04_", "05_"] {
        one_clip(Path::new(&root), player, &mut s);
    }
    let precision = s.tp as f64 / (s.tp + s.fp).max(1) as f64;
    let recall = s.tp as f64 / (s.tp + s.missed).max(1) as f64;
    println!(
        "microphone holdout: TP={} FP={} FN={} TN={} precision={precision:.3} recall={recall:.3}",
        s.tp, s.fp, s.missed, s.tn
    );
    if !s.errors.is_empty() {
        let n = s.errors.len() as f64;
        println!(
            "  vs annotations: MAE={:.2} ms, bias={:+.2} ms ({} matched)",
            s.errors.iter().map(|e| e.abs()).sum::<f64>() / n,
            s.errors.iter().sum::<f64>() / n,
            s.errors.len()
        );
    }
}
