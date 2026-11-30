//! Optional all-vocal isolation: SW and Leap Xe each see the *same mix*.
//! No alignment, gain fitting, clipping, or change to the other SW stems.
//! `scripts/install_vocal_isolation.sh` supplies Xe. An unset
//! `GVA_VOCAL_ISOLATION` or `sw+xe` uses it if installed; `0` or `sw`
//! keeps SW alone. Unrecognized values leave the extra pass off.

use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use super::{MIX_WAV, ROFORMER_RATE, Separator, Stems, check_cancel, run_with_retry, separator_command};
use crate::shared::tab::repository::TabMetadata;
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};

const CONFIG: &str = "bs_leap_xe_voc_unwa_config.yaml";
const CHECKPOINT: &str = "bs_leap_xe_voc_unwa.ckpt";
const DIR: &str = "vocal_isolation";
// A single, stable component of TabMetadata::separation (not a track label).
const RECIPE: &str = "all-vocals: sw+xe (Leap Xe, 50:50 waveform)";

fn recorded(name: &str) -> bool {
    name.split(" + ").any(|stage| stage == RECIPE)
}

fn has_vocal_track(meta: &TabMetadata) -> bool {
    meta.tracks.iter().any(|t| matches!(t.stem.as_str(), "vocals" | "vocals (lead)" | "vocals (backing)"))
}

pub(in crate::transcribe) fn requested_by(meta: &TabMetadata) -> bool {
    recorded(&meta.separation) && has_vocal_track(meta)
}

// Installing SW later must not change the input of an older Demucs → aufr33 tab.
fn recorded_base(meta: &TabMetadata) -> Option<&'static str> {
    if !has_vocal_track(meta) { return None; }
    match meta.separation.split(" + ").next()? {
        "bs-roformer sw (msst)" => Some(super::FORCE_ROFORMER),
        stage if stage == format!("demucs {}", super::MODEL) => Some(super::FORCE_DEMUCS),
        _ => None,
    }
}

pub(in crate::transcribe) fn separator_for_rebuild(meta: &TabMetadata) -> Option<Separator> {
    match recorded_base(meta) {
        Some(base) => super::choose(Some(base), super::find_bs_roformer(), super::find_demucs()),
        None => super::find_separator(),
    }
}

#[cfg(test)]
#[test]
fn saved_demucs_vocal_source_precedes_new_sw_default() {
    use crate::shared::tab::repository::TrackInfo;
    let sw = super::Roformer { python: "py".into(), runner: "run".into(), msst: "src".into(), config: "cfg".into(), checkpoint: "ckpt".into() };
    let demucs = PathBuf::from("demucs");
    let mut meta = TabMetadata { separation: format!("{} + aufr33", Separator::Demucs(demucs.clone()).name()),
        tracks: vec![TrackInfo { stem: "vocals (lead)".into(), ..Default::default() }], ..Default::default() };
    assert_eq!(super::choose(recorded_base(&meta), Some(sw.clone()), Some(demucs.clone())), Some(Separator::Demucs(demucs)));
    assert_eq!(super::choose(recorded_base(&meta), Some(sw.clone()), None), None);
    meta.tracks[0].stem = "guitar".into();
    assert_eq!(super::choose(recorded_base(&meta), Some(sw.clone()), None), Some(Separator::BsRoformer(sw)));
}

// Only an actual SW request is eligible. Inherit its exact venv, runner and
// MSST checkout; only the two model files differ. Ignore .part / empty files.
fn candidate(separator: &Separator, wanted: bool, mode: Option<&std::ffi::OsStr>) -> Option<Separator> {
    let Separator::BsRoformer(sw) = separator else { return None };
    if !wanted || mode.is_some_and(|m| m != "sw+xe") {
        return None;
    }
    let dir = sw.config.parent()?.parent()?.join(DIR);
    let mut xe = sw.clone();
    xe.config = dir.join(CONFIG);
    xe.checkpoint = dir.join(CHECKPOINT);
    let complete =
        [&xe.config, &xe.checkpoint].iter().all(|p| p.metadata().is_ok_and(|m| m.is_file() && m.len() != 0));
    complete.then_some(Separator::BsRoformer(xe))
}

/// Both transcription and track-audio rebuild use this resolver, including
/// the input to the existing lead/backing split. Keep the SW files untouched.
#[derive(Debug)]
pub(in crate::transcribe) struct TrackStems {
    base: Stems,
    blend: Option<PathBuf>,
}

impl TrackStems {
    pub(super) fn refined(&self) -> bool {
        self.blend.is_some()
    }

    /// Rebuild audio from the recorded vocal total, never relabel the transcription.
    pub(in crate::transcribe) fn check_vocal_rebuild(&self, meta: &TabMetadata, separator: &Separator) -> Result<(), String> {
        let engine = meta.separation.split(" + ").next().unwrap_or_default();
        if has_vocal_track(meta) && ((!engine.is_empty() && engine != separator.name())
            || recorded(&meta.separation) != self.refined()) {
            return Err(crate::trf!("can't reproduce the vocal source: {}", "não foi possível reproduzir a fonte vocal: {}", meta.separation));
        }
        Ok(())
    }

    pub(in crate::transcribe) fn path(&self, stem: &str) -> PathBuf {
        if stem == "vocals"
            && let Some(path) = &self.blend
        {
            return path.clone();
        }
        self.base.path(stem)
    }

    pub(in crate::transcribe) fn record_recipe(&self, name: &mut String) {
        if self.blend.is_some() && !recorded(name) {
            name.push_str(" + ");
            name.push_str(RECIPE);
        }
    }
}

pub(in crate::transcribe) fn separate_for_tracks(
    separator: &Separator,
    input: &Path,
    work_dir: &Path,
    wanted: bool,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<TrackStems, String> {
    let mode = std::env::var_os("GVA_VOCAL_ISOLATION");
    let xe = candidate(separator, wanted, mode.as_deref());
    separate_selected(separator, input, work_dir, xe.as_ref(), progress, cancel)
}

fn separate_selected(
    separator: &Separator,
    input: &Path,
    work_dir: &Path,
    xe: Option<&Separator>,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<TrackStems, String> {
    check_cancel(cancel)?;
    let Some(model) = xe else {
        return super::separate(separator, input, work_dir, progress, cancel)
            .map(|base| TrackStems { base, blend: None });
    };
    let base = super::separate(separator, input, work_dir, &mut |p| progress(0.5 * p), cancel)?;
    let result = render(model, &base.path("vocals"), work_dir, &mut |p| progress(0.5 + 0.48 * p), cancel);
    check_cancel(cancel)?; // Cancellation isn't a soft model failure.
    let blend = match result {
        Ok(path) => Some(path),
        Err(e) => {
            log::warn!("Leap Xe: keeping the original SW vocals: {e}");
            None
        }
    };
    progress(1.0);
    Ok(TrackStems { base, blend })
}

type BlendResult<T> = Result<T, Box<dyn std::error::Error>>;
type Reader = WavReader<BufReader<fs::File>>;
const SPEC: WavSpec = WavSpec {
    channels: 2,
    sample_rate: ROFORMER_RATE,
    bits_per_sample: 32,
    sample_format: SampleFormat::Float,
};

pub(super) fn float_wav(path: &Path) -> BlendResult<Reader> {
    let r = WavReader::open(path)?;
    if r.spec() != SPEC || r.duration() == 0 {
        return Err(format!("{}: expected nonempty stereo 44.1 kHz float32 WAV", path.display()).into());
    }
    Ok(r)
}

fn render(
    xe: &Separator,
    vocals: &Path,
    work_dir: &Path,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> BlendResult<PathBuf> {
    let mix = work_dir.join(MIX_WAV);
    let sw = float_wav(vocals)?;
    if sw.len() != float_wav(&mix)?.len() {
        return Err("SW vocal length differs from mix".into());
    }
    // A fresh directory per job, and distinct outputs for a CPU retry: a
    // successful process that omitted vocals must never adopt a stale WAV.
    let dir = work_dir.join(DIR);
    fs::create_dir(&dir)?;
    let mut output = PathBuf::new();
    run_with_retry(
        "Leap Xe",
        |device| {
            output = dir.join(device.unwrap_or("auto"));
            separator_command(xe, &mix, work_dir, &output, device)
        },
        progress,
        cancel,
    )?;
    let dst = dir.join("sw_xe.wav");
    average(sw, float_wav(&output.join("vocals.wav"))?, &dst, cancel)?;
    Ok(dst)
}

fn average(sw: Reader, xe: Reader, dst: &Path, cancel: &AtomicBool) -> BlendResult<()> {
    if sw.len() != xe.len() {
        return Err("vocal stem lengths differ".into());
    }
    let part = dst.with_extension("wav.part");
    let result = (|| -> BlendResult<()> {
        let mut out = WavWriter::create(&part, SPEC)?;
        for (i, (a, b)) in sw.into_samples::<f32>().zip(xe.into_samples::<f32>()).enumerate() {
            if i % 16384 == 0 {
                check_cancel(cancel)?;
            }
            // Same f32 addition, then division by two, as the frozen np.mean.
            let sample = (a? + b?) * 0.5_f32;
            if !sample.is_finite() {
                return Err("non-finite vocal sample or sum".into());
            }
            out.write_sample(sample)?;
        }
        out.finalize()?;
        check_cancel(cancel)?;
        fs::rename(&part, dst)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(part);
    }
    result
}

#[cfg(test)]
mod tests;
