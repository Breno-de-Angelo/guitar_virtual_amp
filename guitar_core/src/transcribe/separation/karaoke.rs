//! Optional direct-on-mix BS karaoke, with the installed aufr33 cascade as
//! the fresh-transcription fallback. A sidecar rebuild replays just its recipe.
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use super::vocal_isolation::{TrackStems, float_wav};
use super::{
    LeadRhythm, MIX_WAV, ROFORMER_RATE, Roformer, Separator, check_cancel, run_with_retry, separator_command,
};
use crate::transcribe::{Mono, keep_backing, split_vocals};

const DIR: &str = "becruily_karaoke";
const CONFIG: &str = "bs_karaoke_becruily_config.yaml";
const CHECKPOINT: &str = "bs_karaoke_becruily.ckpt";
const HEAD: &str = "Vocals.wav"; // case-sensitive; this is LEAD, not backing
const DIRECT: &str =
    "lead/backing vocals bs-roformer becruily karaoke (msst, direct mix; backing = all-vocals minus lead)";

pub(in crate::transcribe) struct Models {
    direct: Option<Separator>,
    legacy: Option<LeadRhythm>,
}

fn installed(separator: &Separator) -> Option<Separator> {
    let Separator::BsRoformer(sw) = separator else {
        return None;
    };
    let dir = sw.config.parent()?.parent()?.join(DIR);
    let config = dir.join(CONFIG);
    let checkpoint = dir.join(CHECKPOINT);
    [&config, &checkpoint]
        .iter()
        .all(|p| p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))
        .then(|| {
            Separator::BsRoformer(Roformer {
                config,
                checkpoint,
                ..sw.clone()
            })
        })
}

fn select(
    separator: &Separator,
    mode: Option<&str>,
    recorded: Option<&str>,
    legacy: Option<LeadRhythm>,
) -> Option<Models> {
    if mode == Some("0") {
        return None;
    }
    // An unmarked split tab predates direct karaoke. Don't use a newly installed
    // model for it; conversely, don't silently replace a recorded direct split.
    let replay = recorded.map(|s| s.split(" + ").any(|stage| stage == DIRECT));
    let want_direct = replay.unwrap_or(matches!(mode, None | Some("auto" | "becruily")));
    let direct = want_direct.then(|| installed(separator)).flatten();
    let legacy = if replay == Some(true) { None } else { legacy };
    (direct.is_some() || legacy.is_some()).then_some(Models { direct, legacy })
}

fn discover(separator: &Separator, recorded: Option<&str>) -> Option<Models> {
    let mode = std::env::var("GVA_BACKING_VOCALS").ok();
    select(separator, mode.as_deref(), recorded, super::find_backing_vocals())
}

pub(in crate::transcribe) fn for_transcription(separator: &Separator) -> Option<Models> {
    discover(separator, None)
}

pub(in crate::transcribe) fn for_rebuild(separator: &Separator, recorded: &str) -> Result<Models, String> {
    discover(separator, Some(recorded)).ok_or_else(|| {
        crate::trf!(
            "recorded vocal split unavailable or disabled: {}",
            "divisão vocal gravada indisponível ou desativada: {}",
            recorded
        )
    })
}

// Only a split which passes the existing gate has an engine to record.
impl Models {
    pub(in crate::transcribe) fn split(
        &self,
        stems: &TrackStems,
        work: &Path,
        progress: &mut dyn FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<Option<(Mono, Mono, &'static str)>, String> {
        check_cancel(cancel)?;
        let vocals = stems.path("vocals");
        let mut shown = 0.;
        if let Some(model) = &self.direct {
            let result = direct(
                model,
                &vocals,
                work,
                &mut |p| {
                    shown = 0.95 * p;
                    progress(shown);
                },
                cancel,
            );
            check_cancel(cancel)?;
            match result {
                Ok(pair) => {
                    progress(1.0);
                    return Ok(pair.map(|(l, b)| (l, b, DIRECT))); // None is a valid gate decision.
                }
                Err(e) if self.legacy.is_some() => {
                    log::warn!("Becruily failed; trying aufr33 on the vocal estimate: {e}")
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        let legacy = self.legacy.as_ref().ok_or("no eligible vocal split model")?;
        let pair = split_vocals(
            legacy,
            &vocals,
            work,
            &mut |p| progress(shown + (1. - shown) * p),
            cancel,
        )?;
        check_cancel(cancel)?;
        Ok(pair.map(|(l, b)| (l, b, legacy.name())))
    }
}

type AudioResult<T> = Result<T, Box<dyn std::error::Error>>;

fn direct(
    model: &Separator,
    vocals: &Path,
    work: &Path,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> AudioResult<Option<(Mono, Mono)>> {
    let mix = work.join(MIX_WAV); // exactly the WAV already prepared for SW
    let total = float_wav(vocals)?;
    let frames = total.duration();
    if frames != float_wav(&mix)?.duration() {
        return Err("vocal estimate and mix lengths differ".into());
    }
    let dir = work.join(DIR);
    fs::create_dir(&dir)?; // don't adopt files from a stale job or the failed GPU attempt
    let mut output = dir.clone();
    run_with_retry(
        "Becruily karaoke",
        |dev| {
            output = dir.join(dev.unwrap_or("auto"));
            separator_command(model, &mix, work, &output, dev)
        },
        progress,
        cancel,
    )?;
    let head = float_wav(&output.join(HEAD))?;
    if frames != head.duration() {
        return Err("Becruily lead and vocal estimate lengths differ".into());
    }
    let mut channels = total.into_samples::<f32>().zip(head.into_samples::<f32>());
    let mut channel = || -> AudioResult<(f32, f32)> {
        let (v, l) = channels.next().ok_or("truncated vocal WAV")?;
        let l = l?;
        Ok((l, v? - l)) // signed float32, per channel, BEFORE folding to mid
    };
    let mut lead = Vec::with_capacity(frames as usize);
    let mut backing = Vec::with_capacity(frames as usize);
    for frame in 0..frames {
        if frame % 8192 == 0 {
            check_cancel(cancel)?;
        }
        let (ll, bl) = channel()?;
        let (lr, br) = channel()?;
        let (l, b) = ((ll + lr) * 0.5, (bl + br) * 0.5);
        if !l.is_finite() || !b.is_finite() {
            return Err("non-finite vocal split".into());
        }
        lead.push(l);
        backing.push(b);
    }
    check_cancel(cancel)?;
    let mono = |samples| Mono {
        samples,
        rate: ROFORMER_RATE,
    };
    Ok(keep_backing(mono(lead), mono(backing)))
}

#[cfg(test)]
mod tests;
